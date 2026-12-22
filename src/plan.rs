//! Evaluate reachable Morrow modules and emit their packages in dependency order.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
};

use base64::{Engine, engine::general_purpose::STANDARD};
use morrow::{
    CompileOptions, Limits, SourceSet,
    config::{ComposeOptions, ConfigLayer, ConfigProgram},
    eval_pure_value, export_output_type,
};
use serde::{Deserialize, Serialize};

const EXPORT: &str = "package";
const MAX_DEPTH: usize = 64;
const MAX_PACKAGES: usize = 256;

#[derive(Debug, Deserialize, PartialEq, Serialize)]
enum Build {
    Linux(Linux),
    Forge(Forge),
    Cargo(Crate),
    Go(Module),
    Configure(Source),
    Make(Makefile),
    CMake(Project),
    Meson(Project),
    Node(Script),
    Python(Script),
    Toolkit,
}

#[derive(Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
struct Source {
    url: String,
    sha256: String,
    configure: Vec<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    fixed_prefix: bool,
}

#[derive(Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
struct Makefile {
    url: String,
    sha256: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    prepare: Vec<String>,
    configure: Vec<String>,
    args: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    finish: Vec<String>,
    files: BTreeMap<String, String>,
}

#[derive(Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
struct Project {
    url: String,
    sha256: String,
    configure: Vec<String>,
}

#[derive(Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
struct Script {
    url: String,
    sha256: String,
    binary: String,
    entry: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    npm_lock: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    files: Vec<String>,
}

#[derive(Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
struct Crate {
    url: String,
    sha256: String,
    binary: String,
    features: Vec<String>,
}

#[derive(Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
struct Module {
    url: String,
    sha256: String,
    binary: String,
    ldflags: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    directory: String,
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    proxy: std::collections::BTreeMap<String, String>,
}

impl Module {
    fn validate(&self) -> Result<(), String> {
        if !self.directory.is_empty() && !self.directory.split('/').all(valid_name) {
            return Err(format!("invalid Go command directory {:?}", self.directory));
        }
        for (path, hash) in &self.proxy {
            let Some((module, file)) = path.split_once("/@v/") else {
                return Err(format!("invalid Go proxy path {path:?}"));
            };
            let valid = |part: &str| {
                !matches!(part, "" | "." | "..")
                    && part
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || b"-_.!+".contains(&c))
            };
            if !module.split('/').all(valid)
                || !valid(file)
                || !file.starts_with('v')
                || !matches!(file.rsplit_once('.'), Some((_, "zip" | "mod")))
            {
                return Err(format!("invalid Go proxy path {path:?}"));
            }
            validate_pin(&Self::proxy_url(path), hash)?;
        }
        Ok(())
    }

    fn proxy_url(path: &str) -> String {
        format!("https://proxy.golang.org/{path}")
    }
}

impl Build {
    fn archive(&self) -> Option<(&str, &str)> {
        let (url, hash) = match self {
            Self::CMake(s) | Self::Meson(s) => (&s.url, &s.sha256),
            Self::Node(s) | Self::Python(s) => (&s.url, &s.sha256),
            Self::Make(s) => (&s.url, &s.sha256),
            Self::Configure(s) => (&s.url, &s.sha256),
            Self::Cargo(s) => (&s.url, &s.sha256),
            Self::Go(s) => (&s.url, &s.sha256),
            Self::Toolkit | Self::Linux(_) | Self::Forge(_) => return None,
        };
        Some((url, hash))
    }

    fn validate(&self) -> Result<(), String> {
        if let Self::Cargo(Crate { binary, .. }) | Self::Go(Module { binary, .. }) = self
            && !valid_name(binary)
        {
            return Err(format!("invalid executable name {binary:?}"));
        }
        if let Self::Node(spec) | Self::Python(spec) = self
            && (!valid_name(&spec.binary)
                || spec.files.iter().any(|name| {
                    matches!(name.as_str(), "" | "." | "..")
                        || name.contains('/')
                        || name.contains(char::is_control)
                })
                || spec
                    .entry
                    .split('/')
                    .any(|part| matches!(part, "" | "." | "..") || part.contains(char::is_control)))
        {
            return Err("invalid script executable or entry path".into());
        }
        if let Self::Go(module) = self {
            module.validate()?;
        }
        if let Self::Make(spec) = self {
            if spec.files.is_empty() {
                return Err("make requires at least one output file".into());
            }
            for (dest, source) in &spec.files {
                for path in [dest, source] {
                    if path.split('/').any(|part| {
                        matches!(part, "" | "." | "..") || part.contains(char::is_control)
                    }) {
                        return Err(format!("invalid make file path {path:?}"));
                    }
                }
                if !["bin/", "lib/", "include/", "share/"]
                    .iter()
                    .any(|prefix| dest.starts_with(prefix))
                    || dest.starts_with("share/lithra/")
                    || dest == "share/lithra"
                {
                    return Err(format!("invalid make destination {dest:?}"));
                }
            }
        }
        if let Self::Forge(forge) = self {
            return forge.validate();
        }
        if let Self::Linux(system) = self {
            return system.validate();
        }
        let Some((url, hash)) = self.archive() else {
            return Ok(());
        };
        validate_pin(url, hash)
    }
}

fn validate_pin(url: &str, hash: &str) -> Result<(), String> {
    let host = url.strip_prefix("https://").and_then(|s| s.split_once('/'));
    if !matches!(host, Some((name, path)) if !name.is_empty() && !name.contains('@') && !path.is_empty())
        || url.contains(char::is_whitespace)
    {
        return Err("expected an HTTPS archive URL without credentials".into());
    }

    if !hash
        .strip_prefix("sha256-")
        .is_some_and(|s| s.len() == 44 && STANDARD.decode(s).is_ok_and(|bytes| bytes.len() == 32))
    {
        return Err("expected a SHA-256 hash in sha256-<base64> format".into());
    }
    Ok(())
}

#[derive(Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
struct Package {
    name: String,
    version: String,
    dependencies: Vec<String>,
    build: Build,
}

/// A closed, dependency-ordered set of recipe outputs for one installation.
#[derive(Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Plan {
    format: u32,
    root: String,
    packages: Vec<Package>,
}

impl Plan {
    /// Whether this plan produces a bootable Linux system with a bundled runtime.
    #[must_use]
    pub fn is_linux_image(&self) -> bool {
        self.packages
            .last()
            .is_some_and(|p| matches!(p.build, Build::Linux(_) | Build::Forge(_)))
    }

    /// Whether this plan builds a self-hosting Linux guest from source.
    #[must_use]
    pub fn is_forge(&self) -> bool {
        self.packages
            .last()
            .is_some_and(|p| matches!(p.build, Build::Forge(_)))
    }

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
            format: 1,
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
            if !seen.insert(dependency) {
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
    ("bash", include_str!("recipes/bash.mr")),
    ("bat", include_str!("recipes/bat.mr")),
    ("bc", include_str!("recipes/bc.mr")),
    ("bison", include_str!("recipes/bison.mr")),
    ("cmake", include_str!("recipes/cmake.mr")),
    ("coreutils", include_str!("recipes/coreutils.mr")),
    ("curl", include_str!("recipes/curl.mr")),
    ("diffutils", include_str!("recipes/diffutils.mr")),
    ("eslint", include_str!("recipes/eslint.mr")),
    ("fd", include_str!("recipes/fd.mr")),
    ("findutils", include_str!("recipes/findutils.mr")),
    ("forge", include_str!("recipes/forge.mr")),
    ("fzf", include_str!("recipes/fzf.mr")),
    ("gawk", include_str!("recipes/gawk.mr")),
    ("git", include_str!("recipes/git.mr")),
    ("go-bootstrap", include_str!("recipes/go-bootstrap.mr")),
    ("go-toolchain", include_str!("recipes/go-toolchain.mr")),
    ("gperf", include_str!("recipes/gperf.mr")),
    ("grep", include_str!("recipes/grep.mr")),
    ("gzip", include_str!("recipes/gzip.mr")),
    ("jq", include_str!("recipes/jq.mr")),
    ("lua", include_str!("recipes/lua.mr")),
    ("m4", include_str!("recipes/m4.mr")),
    ("make", include_str!("recipes/make.mr")),
    ("mbedtls", include_str!("recipes/mbedtls.mr")),
    ("meson", include_str!("recipes/meson.mr")),
    ("ninja", include_str!("recipes/ninja.mr")),
    ("nodejs", include_str!("recipes/nodejs.mr")),
    ("npm", include_str!("recipes/npm.mr")),
    ("oniguruma", include_str!("recipes/oniguruma.mr")),
    ("patch", include_str!("recipes/patch.mr")),
    ("pcre2", include_str!("recipes/pcre2.mr")),
    ("pkgconf", include_str!("recipes/pkgconf.mr")),
    ("pman", include_str!("recipes/pman.mr")),
    ("prettier", include_str!("recipes/prettier.mr")),
    ("python3", include_str!("recipes/python3.mr")),
    ("ripgrep", include_str!("recipes/ripgrep.mr")),
    ("rsync", include_str!("recipes/rsync.mr")),
    ("sed", include_str!("recipes/sed.mr")),
    ("sqlite-studio", include_str!("recipes/sqlite-studio.mr")),
    ("sqlite3", include_str!("recipes/sqlite3.mr")),
    ("system", include_str!("recipes/system.mr")),
    ("tar", include_str!("recipes/tar.mr")),
    ("time", include_str!("recipes/time.mr")),
    ("toolbox", include_str!("recipes/toolbox.mr")),
    ("tree", include_str!("recipes/tree.mr")),
    ("typescript", include_str!("recipes/typescript.mr")),
    ("unzip", include_str!("recipes/unzip.mr")),
    ("which", include_str!("recipes/which.mr")),
    ("xz", include_str!("recipes/xz.mr")),
    ("zip", include_str!("recipes/zip.mr")),
    ("zlib", include_str!("recipes/zlib.mr")),
    ("zstd", include_str!("recipes/zstd.mr")),
];

// Only exceptions belong here. A new native recipe with the same nixpkgs
// attribute name is available to migration as soon as it enters the catalog.
const NIX_ALIASES: &[(&str, &str)] = &[
    ("bashInteractive", "bash"),
    ("gnugrep", "grep"),
    ("gnum4", "m4"),
    ("gnumake", "make"),
    ("gnupatch", "patch"),
    ("gnused", "sed"),
    ("gnutar", "tar"),
    ("lua5_4", "lua"),
    ("nodejs_22", "nodejs"),
    ("nodePackages.eslint", "eslint"),
    ("nodePackages.prettier", "prettier"),
    ("nodePackages.typescript", "typescript"),
    ("pkg-config", "pkgconf"),
    ("python313", "python3"),
    ("sqlite", "sqlite3"),
    ("sqlite-interactive", "sqlite3"),
];

/// Match a nixpkgs attribute to a bundled native recipe.
#[must_use]
pub fn nix_package(name: &str) -> Option<&'static str> {
    let candidate = NIX_ALIASES
        .iter()
        .find(|(alias, _)| *alias == name)
        .map_or(name, |(_, package)| *package);
    CATALOG
        .iter()
        .map(|(key, _)| *key)
        .find(|key| *key == candidate && !matches!(*key, "forge" | "system" | "toolbox"))
}

// Package names are ASCII. Recognize insertions, substitutions and adjacent swaps.
fn single_edit(left: &str, right: &str) -> bool {
    if left.len().abs_diff(right.len()) > 1 {
        return false;
    }
    let skip = left
        .bytes()
        .zip(right.bytes())
        .take_while(|(a, b)| a == b)
        .count();
    match (left.as_bytes().get(skip..), right.as_bytes().get(skip..)) {
        (Some([a, b, rest @ ..]), Some([c, d, tail @ ..])) if a == d && b == c && rest == tail => {
            true
        }
        (Some([_, rest @ ..]), Some([_, tail @ ..])) if rest == tail => true,
        (Some([_, rest @ ..]), Some(tail)) if rest == tail => true,
        (Some(rest), Some([_, tail @ ..])) if rest == tail => true,
        _ => false,
    }
}

/// Read one bundled recipe to seed a private recipe directory.
#[must_use]
pub fn bundled_recipe(name: &str) -> Option<&'static str> {
    CATALOG
        .iter()
        .find(|(key, _)| *key == name)
        .map(|(_, text)| *text)
}

fn source(name: &str, recipes: Option<&Path>) -> Result<String, String> {
    if let Some(dir) = recipes {
        let file = dir.join(format!("{name}.mr"));
        return fs::read_to_string(&file).map_err(|e| format!("{}: {e}", file.display()));
    }
    bundled_recipe(name).map(str::to_owned).ok_or_else(|| {
        let hint = if let Some((key, _)) = CATALOG.iter().find(|(key, _)| single_edit(name, key)) {
            format!("did you mean `{key}`?")
        } else if let Some(key) = os::suggest(name) {
            if CATALOG.iter().any(|(native, _)| *native == key) {
                format!("did you mean `{key}`?")
            } else {
                format!("`{key}` is available for system.mr. Try lithra os search {key}")
            }
        } else {
            "try lithra list".into()
        };
        format!("unknown package {name:?} ({hint})")
    })
}

fn evaluate(name: &str, recipes: Option<&Path>, options: Option<&str>) -> Result<Package, String> {
    let output = eval_export(
        include_str!("lithra.mr"),
        source(name, recipes)?,
        EXPORT,
        options,
    )?;
    let mut pkg: Package =
        serde_json::from_str(&output).map_err(|e| format!("invalid package: {e}"))?;
    if pkg.name != name {
        return Err(format!(
            "expected {name} with a version, got {:?} {:?}",
            pkg.name, pkg.version
        ));
    }
    if let Build::Linux(image) = &mut pkg.build
        && image.source
    {
        image.pins = os::sources(&image.packages).map_err(|e| e.to_string())?;
    }
    pkg.validate()?;
    Ok(pkg)
}

fn eval_export(
    schema: &str,
    source: String,
    export: &str,
    options: Option<&str>,
) -> Result<String, String> {
    eval_modules(schema, source, export, options, None)
}

fn eval_modules(
    schema: &str,
    source: String,
    export: &str,
    options: Option<&str>,
    packages: Option<String>,
) -> Result<String, String> {
    let mut sources = SourceSet::new();
    if let Some(module) = packages {
        sources.add("pkgs", module).map_err(|e| e.to_string())?;
    }
    sources.add("lithra", schema).map_err(|e| e.to_string())?;
    sources.add("recipe", source).map_err(|e| e.to_string())?;
    let config = ConfigProgram::compile(&sources, "recipe", &CompileOptions::default())
        .map_err(|e| e.to_string())?;
    let program = config.program();
    let ty =
        export_output_type(program, export).ok_or_else(|| format!("missing pub fn {export}"))?;
    let no_args = program
        .find_export(export)
        .is_some_and(|(_, f)| f.sig.params.is_empty());
    let input = if no_args && options.is_none() {
        Vec::new()
    } else {
        let json = format!(r#"{{"options":{}}}"#, options.unwrap_or("{}"));
        let layer = ConfigLayer {
            name: "options",
            json: &json,
        };
        config
            .compose(export, &[layer], ComposeOptions::default())
            .map_err(|e| e.to_string())?
            .args
    };
    let result =
        eval_pure_value(program, export, &input, Limits::default()).map_err(|e| e.to_string())?;
    config
        .value_json(&ty, &result.value)
        .map_err(|e| e.to_string())
}

pub mod capsule;
mod report;
pub use report::{catalog, search};

impl Package {
    fn validate(&self) -> Result<(), String> {
        if !valid_name(&self.name) || self.version.is_empty() {
            return Err(format!("invalid package name or version: {:?}", self.name));
        }
        if self.build == Build::Toolkit && self.dependencies.is_empty() {
            return Err("empty toolkit".into());
        }
        if matches!(self.build, Build::Linux(_) | Build::Forge(_)) && !self.dependencies.is_empty()
        {
            return Err("Linux images take only pinned file inputs".into());
        }
        let tool = match self.build {
            Build::Node(_) => Some("nodejs"),
            Build::Python(_) => Some("python3"),
            Build::Meson(_) => Some("meson"),
            _ => None,
        };
        if let Some(name) = tool
            && self.dependencies.first().map(String::as_str) != Some(name)
        {
            return Err(format!("expected {name} as the first dependency"));
        }
        if let Build::Node(s) | Build::Python(s) = &self.build
            && !s.npm_lock.is_empty()
        {
            if !self.uses_npm() {
                return Err("a catalog npm lock requires a Node recipe with npm".into());
            }
            self.catalog_lock()?;
        }
        self.build.validate()
    }
}

mod dev;
pub use dev::Dev;
mod native;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
pub use native::BootstrapSource;
pub use native::os;
pub use native::{Receipt, Store};

mod forge;
use forge::Forge;
mod system;
pub use native::cache;
use system::Linux;
