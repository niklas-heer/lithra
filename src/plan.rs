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

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Package {
    name: String,
    version: String,
    dependencies: Vec<String>,
    flags: BTreeMap<String, bool>,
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
        let mut plan = Self {
            nixpkgs: NIXPKGS,
            root: root.into(),
            packages: Vec::new(),
        };
        plan.visit(root, recipes, options, &mut Vec::new())?;
        Ok(plan)
    }

    fn visit(
        &mut self,
        name: &str,
        recipes: Option<&Path>,
        options: Option<&str>,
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
        let pkg =
            evaluate(name, recipes, options).map_err(|e| format!("{}: {e}", path.join(" -> ")))?;
        let mut seen = BTreeSet::new();
        for dependency in &pkg.dependencies {
            if !seen.insert(dependency) || pkg.flags.contains_key(dependency) {
                return Err(format!("{name}: duplicate argument {dependency:?}"));
            }
            self.visit(dependency, recipes, None, path)?;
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

fn source(name: &str, recipes: Option<&Path>) -> Result<String, String> {
    if let Some(dir) = recipes {
        let file = dir.join(format!("{name}.mr"));
        return fs::read_to_string(&file).map_err(|e| format!("{}: {e}", file.display()));
    }
    match name {
        "ripgrep" => Ok(include_str!("recipes/ripgrep.mr").into()),
        "pcre2" => Ok(include_str!("recipes/pcre2.mr").into()),
        _ => Err(format!("unknown package {name:?}")),
    }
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
    Ok(pkg)
}
