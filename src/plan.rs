//! Evaluate reachable Morrow modules and emit their packages in dependency order.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
};

use morrow::{
    CompileOptions, Limits, SourceSet,
    config::{ComposeOptions, ConfigLayer, ConfigProgram},
    eval_pure_value, export_output_type,
};
use serde::{Deserialize, Serialize};

const EXPORT: &str = "package";
const MAX_DEPTH: usize = 64;
const MAX_PACKAGES: usize = 256;

#[derive(Serialize)]
struct Pin {
    rev: &'static str,
    sha256: &'static str,
}

// Hash the unpacked GitHub archive. Nix channel snapshots add release metadata.
const NIXPKGS: Pin = Pin {
    rev: "d5cc6833999746cffdfe0598f7bc801a57b887a9",
    sha256: "sha256-Wpz/7x/YWnDIBu7yj6ixe8j6fIMsidd9Y+o1PqPF3iM=",
};

#[derive(Debug, Default, Deserialize, PartialEq, Serialize)]
enum Build {
    #[default]
    Nixpkgs,
    Configure(Source),
    Toolkit,
}

#[derive(Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
struct Source {
    url: String,
    sha256: String,
    configure: Vec<String>,
}

impl Source {
    fn validate(&self) -> Result<(), String> {
        let host = self
            .url
            .strip_prefix("https://")
            .and_then(|s| s.split_once('/'));
        if !matches!(host, Some((name, path)) if !name.is_empty() && !name.contains('@') && !path.is_empty())
            || self.url.contains(char::is_whitespace)
        {
            return Err("expected an HTTPS archive URL without credentials".into());
        }
        // SHA-256 encodes as 43 base64 digits and one padding character.
        let digest = self
            .sha256
            .strip_prefix("sha256-")
            .and_then(|s| s.strip_suffix('='));
        if !digest.is_some_and(|s| {
            s.len() == 43
                && s.bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'+' | b'/'))
                && s.ends_with(|c| "AEIMQUYcgkosw048".contains(c))
        }) {
            return Err("expected a SHA-256 hash in sha256-<base64> format".into());
        }
        Ok(())
    }
}

#[derive(Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
struct Package {
    name: String,
    version: String,
    dependencies: Vec<String>,
    flags: BTreeMap<String, bool>,
    #[serde(default)]
    build: Build,
}

/// A closed, dependency-ordered set of recipe outputs for one installation.
#[derive(Serialize)]
pub struct Plan {
    nixpkgs: Pin,
    root: String,
    packages: Vec<Package>,
}

impl Plan {
    /// Resolve only the requested package and its transitive recipe dependencies.
    /// A custom directory replaces the bundled catalog. Options apply to the root.
    ///
    /// # Errors
    /// Reports invalid inputs, recipe errors, missing dependencies and cycles.
    pub fn resolve(
        root: &str,
        recipes: Option<&Path>,
        options: Option<&str>,
    ) -> Result<Self, String> {
        let settings = options
            .map(|json| (root, json.to_owned()))
            .into_iter()
            .collect();
        Self::resolve_with(root, recipes, &settings)
    }

    /// Resolve a plan with one strict JSON options object per named package.
    ///
    /// # Errors
    /// As for [`Self::resolve`], plus an error for any unused override.
    pub fn resolve_with(
        root: &str,
        recipes: Option<&Path>,
        settings: &BTreeMap<&str, String>,
    ) -> Result<Self, String> {
        let mut plan = Self {
            nixpkgs: NIXPKGS,
            root: root.into(),
            packages: Vec::new(),
        };
        plan.visit(root, recipes, settings, &mut Vec::new())?;
        for name in settings.keys() {
            if !plan.packages.iter().any(|pkg| pkg.name == *name) {
                return Err(format!(
                    "unused options: {name} is not in the plan for {root}"
                ));
            }
        }
        Ok(plan)
    }

    fn visit(
        &mut self,
        name: &str,
        recipes: Option<&Path>,
        settings: &BTreeMap<&str, String>,
        path: &mut Vec<String>,
    ) -> Result<(), String> {
        if !valid_name(name) {
            return Err(format!("invalid package name {name:?}"));
        }
        if self.packages.iter().any(|pkg| pkg.name == name) {
            return Ok(());
        }
        if path.iter().any(|parent| parent == name) {
            return Err(format!("dependency cycle: {} -> {name}", path.join(" -> ")));
        }
        if path.len() >= MAX_DEPTH || self.packages.len().saturating_add(path.len()) >= MAX_PACKAGES
        {
            return Err(format!(
                "recipe graph exceeds {MAX_DEPTH} levels or {MAX_PACKAGES} packages"
            ));
        }
        path.push(name.into());
        let pkg = evaluate(name, recipes, settings.get(name).map(String::as_str))
            .map_err(|e| format!("{}: {e}", path.join(" -> ")))?;
        let mut seen = BTreeSet::new();
        for dependency in &pkg.dependencies {
            if !seen.insert(dependency) || pkg.flags.contains_key(dependency) {
                return Err(format!("{name}: duplicate argument {dependency:?}"));
            }
            self.visit(dependency, recipes, settings, path)?;
        }
        path.pop();
        self.packages.push(pkg);
        Ok(())
    }
}

fn valid_name(name: &str) -> bool {
    name.starts_with(|c: char| c.is_ascii_alphanumeric())
        && name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
}

const CATALOG: &[(&str, &str)] = &[
    ("bat", include_str!("recipes/bat.mr")),
    ("fd", include_str!("recipes/fd.mr")),
    ("fzf", include_str!("recipes/fzf.mr")),
    ("jq", include_str!("recipes/jq.mr")),
    ("oniguruma", include_str!("recipes/oniguruma.mr")),
    ("pcre2", include_str!("recipes/pcre2.mr")),
    ("ripgrep", include_str!("recipes/ripgrep.mr")),
    ("toolbox", include_str!("recipes/toolbox.mr")),
];

fn source(name: &str, recipes: Option<&Path>) -> Result<String, String> {
    if let Some(dir) = recipes {
        let file = dir.join(format!("{name}.mr"));
        return fs::read_to_string(&file).map_err(|e| format!("{}: {e}", file.display()));
    }
    CATALOG
        .iter()
        .find(|(key, _)| *key == name)
        .map(|(_, text)| (*text).to_owned())
        .ok_or_else(|| format!("unknown package {name:?} (try lithra list)"))
}

fn evaluate(name: &str, recipes: Option<&Path>, options: Option<&str>) -> Result<Package, String> {
    let mut sources = SourceSet::new();
    sources
        .add("lithra", include_str!("lithra.mr"))
        .map_err(|e| e.to_string())?;
    sources
        .add("recipe", source(name, recipes)?)
        .map_err(|e| e.to_string())?;
    let config = ConfigProgram::compile(&sources, "recipe", &CompileOptions::default())
        .map_err(|e| e.to_string())?;
    let program = config.program();
    let ty = export_output_type(program, EXPORT).ok_or("missing pub fn package")?;
    let no_args = program
        .find_export(EXPORT)
        .is_some_and(|(_, f)| f.sig.params.is_empty());
    let json = match options {
        None if no_args => "{}".to_owned(),
        _ => format!(r#"{{"options":{}}}"#, options.unwrap_or("{}")),
    };
    let layer = ConfigLayer {
        name: "options",
        json: &json,
    };
    let input = config
        .compose(EXPORT, &[layer], ComposeOptions::default())
        .map_err(|e| e.to_string())?;
    let result = eval_pure_value(program, EXPORT, &input.args, Limits::default())
        .map_err(|e| e.to_string())?;
    let output = config
        .value_json(&ty, &result.value)
        .map_err(|e| e.to_string())?;
    let pkg: Package =
        serde_json::from_str(&output).map_err(|e| format!("invalid package: {e}"))?;
    if pkg.name != name || pkg.version.is_empty() {
        return Err(format!(
            "expected {name} with a version, got {:?} {:?}",
            pkg.name, pkg.version
        ));
    }
    if pkg.build != Build::Nixpkgs && !pkg.flags.is_empty() {
        return Err("only nixpkgs recipes accept override flags".into());
    }
    match &pkg.build {
        Build::Configure(archive) => archive.validate()?,
        Build::Toolkit if pkg.dependencies.is_empty() => return Err("empty toolkit".into()),
        _ => {}
    }
    Ok(pkg)
}

mod report;
pub use report::catalog;
