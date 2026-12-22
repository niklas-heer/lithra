//! Write recipes, evaluate them in isolation and edit their pins.
use crate::migrate::{quote, valid_name};
use clap::ValueEnum;
use lithra::Plan;
use serde::Deserialize;
use serde_json::Value;
use std::{
    fmt::Write as _,
    fs,
    io::Write as _,
    path::{Path, PathBuf},
};
use tempfile::TempDir;

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum Kind {
    /// A release with an executable configure script and a Makefile.
    Configure,
    /// Build a Makefile and copy the requested executable.
    Make,
    /// Install a `CMake` project with Ninja.
    #[value(name = "cmake")]
    CMake,
    /// Install a Meson project with Ninja.
    Meson,
    /// Package a JavaScript CLI from package.json with its Node.js runtime.
    #[value(alias = "nodejs")]
    Node,
    /// A Rust project with a Cargo.lock.
    Cargo,
    /// A Go project with a main package in the top directory.
    Go,
}

impl Kind {
    pub const fn marker(self) -> &'static str {
        match self {
            Self::CMake => "CMakeLists.txt",
            Self::Meson => "meson.build",
            Self::Node => "package.json",
            Self::Make => "Makefile",
            Self::Configure => "configure script",
            Self::Cargo => "Cargo.toml",
            Self::Go => "go.mod",
        }
    }

    /// Reject flags that the chosen build system would silently ignore.
    pub fn reject_unused(self, flags: &[(bool, &str, &[Self])]) -> Result<(), String> {
        for (used, flag, kinds) in flags {
            if *used && !kinds.contains(&self) {
                return Err(format!("{flag} does not apply to {self:?} builds"));
            }
        }
        Ok(())
    }
}

/// The settings for a new recipe. No build kind means a toolkit.
#[derive(Default)]
pub struct Spec {
    pub name: String,
    pub version: String,
    pub description: String,
    pub dependencies: Vec<String>,
    pub build: Option<Kind>,
    pub url: String,
    pub sha256: String,
    pub binary: String,
    pub entry: String,
    pub features: Vec<String>,
    pub make_args: Vec<String>,
    pub configure: Vec<String>,
    pub ldflags: String,
    pub fixed_prefix: bool,
}

fn list(items: &[String]) -> String {
    let items: Vec<_> = items.iter().map(|item| quote(item)).collect();
    format!("[{}]", items.join(", "))
}

impl Spec {
    pub fn render(&self) -> String {
        let mut out = String::from("import lithra\n\n");
        if !self.description.is_empty() {
            let _ = writeln!(out, "/// {}", self.description);
        }
        out.push_str("pub pure fn package() -> lithra.Package {\n");
        let _ = writeln!(out, "    let version = {}", quote(&self.version));
        let build = self.build.map_or_else(
            || "lithra.Build::Toolkit".into(),
            |kind| self.source(kind, &mut out),
        );
        let _ = write!(
            out,
            "    lithra.Package(\n        name: {},\n        version,\n",
            quote(&self.name)
        );
        if !self.dependencies.is_empty() {
            let _ = writeln!(out, "        dependencies: {},", list(&self.dependencies));
        }
        let _ = write!(out, "        build: {build},\n    )\n}}\n");
        out
    }

    fn source(&self, kind: Kind, out: &mut String) -> String {
        let record = match kind {
            Kind::CMake | Kind::Meson => "Project",
            Kind::Node => "Script",
            Kind::Make => "Makefile",
            Kind::Configure => "Source",
            Kind::Cargo => "Crate",
            Kind::Go => "Module",
        };
        // One version literal lets package update change the address and version together.
        let plain = !self.url.contains(['{', '}', '"', '\\']);
        let url = if plain && self.url.contains(&self.version) {
            format!("f\"{}\"", self.url.replace(&self.version, "{version}"))
        } else {
            quote(&self.url)
        };
        let _ = write!(
            out,
            "    let source = lithra.{record}(\n        url: {url},\n        sha256: {},\n",
            quote(&self.sha256)
        );
        if kind == Kind::Make {
            let _ = writeln!(out, "        args: {},", list(&self.make_args));
            let _ = writeln!(
                out,
                "        files: [{}: {}],",
                quote(&format!("bin/{}", self.binary)),
                quote(&self.binary)
            );
        } else if matches!(kind, Kind::Cargo | Kind::Go | Kind::Node) {
            let _ = writeln!(out, "        binary: {},", quote(&self.binary));
        }
        if kind == Kind::Node {
            let _ = writeln!(out, "        entry: {},", quote(&self.entry));
        }
        if !self.features.is_empty() {
            let _ = writeln!(out, "        features: {},", list(&self.features));
        }
        if !self.configure.is_empty() {
            let _ = writeln!(out, "        configure: {},", list(&self.configure));
        }
        if !self.ldflags.is_empty() {
            let _ = writeln!(out, "        ldflags: {},", quote(&self.ldflags));
        }
        if self.fixed_prefix {
            out.push_str("        fixed_prefix: true,\n");
        }
        out.push_str("    )\n");
        format!("lithra.Build::{kind:?}(source)")
    }
}

/// A private copy of a recipe directory with proposed changes applied.
pub struct Snapshot(TempDir);

impl Snapshot {
    pub fn new(dir: &Path, changes: &[(String, String)]) -> Result<Self, String> {
        let temp = tempfile::tempdir().map_err(|e| e.to_string())?;
        if dir.try_exists().map_err(|e| e.to_string())? {
            for entry in fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))? {
                let path = entry.map_err(|e| e.to_string())?.path();
                if path.extension().is_some_and(|ext| ext == "mr")
                    && path.is_file()
                    && let Some(name) = path.file_name()
                {
                    fs::copy(&path, temp.path().join(name))
                        .map_err(|e| format!("{}: {e}", path.display()))?;
                }
            }
        } else if changes.is_empty() {
            return Err(format!("{}: no such recipe directory", dir.display()));
        }
        let snapshot = Self(temp);
        for (name, text) in changes {
            snapshot.write(name, text)?;
        }
        Ok(snapshot)
    }

    pub fn empty() -> Result<Self, String> {
        tempfile::tempdir().map(Self).map_err(|e| e.to_string())
    }

    pub fn path(&self) -> &Path {
        self.0.path()
    }

    fn file(&self, name: &str) -> Result<PathBuf, String> {
        if !valid_name(name) {
            return Err(format!("invalid package name {name:?}"));
        }
        Ok(self.path().join(format!("{name}.mr")))
    }

    pub fn write(&self, name: &str, text: &str) -> Result<(), String> {
        let file = self.file(name)?;
        // The copy can carry a read-only mode from the original.
        if file.exists() {
            fs::remove_file(&file).map_err(|e| e.to_string())?;
        }
        fs::write(file, text).map_err(|e| e.to_string())
    }

    pub fn read(&self, name: &str) -> Result<String, String> {
        fs::read_to_string(self.file(name)?).map_err(|e| format!("{name}.mr: {e}"))
    }

    pub fn resolve(&self, name: &str) -> Result<Plan, String> {
        let hidden = format!("{}/", self.path().display());
        Plan::resolve(name, Some(self.path()), None).map_err(|e| e.replace(&hidden, ""))
    }
}

/// One evaluated package, read from the public plan format.
#[derive(Clone, Deserialize, PartialEq, Eq)]
pub struct Root {
    pub name: String,
    pub version: String,
    pub dependencies: Vec<String>,
    build: Value,
}

#[derive(Deserialize)]
struct Packages {
    packages: Vec<Root>,
}

/// All packages in a plan, with dependencies first.
pub fn packages(plan: &Plan) -> Result<Vec<Root>, String> {
    let value = serde_json::to_value(plan).map_err(|e| e.to_string())?;
    serde_json::from_value::<Packages>(value)
        .map(|plan| plan.packages)
        .map_err(|e| e.to_string())
}

impl Root {
    pub fn of(plan: &Plan) -> Result<Self, String> {
        packages(plan)?.pop().ok_or_else(|| "empty plan".into())
    }

    /// The build method, such as Cargo, in the spelling used by plans.
    pub fn method(&self) -> &str {
        match &self.build {
            Value::Object(map) => map.keys().next().map_or("", String::as_str),
            Value::String(name) => name,
            _ => "",
        }
    }

    pub fn kind(&self) -> Option<Kind> {
        match self.method() {
            "CMake" => Some(Kind::CMake),
            "Meson" => Some(Kind::Meson),
            "Node" => Some(Kind::Node),
            "Make" => Some(Kind::Make),
            "Configure" => Some(Kind::Configure),
            "Cargo" => Some(Kind::Cargo),
            "Go" => Some(Kind::Go),
            _ => None,
        }
    }

    pub fn node_command(&self) -> Option<(&str, &str)> {
        let source = self.build.get("Node")?;
        Some((
            source.get("binary")?.as_str()?,
            source.get("entry")?.as_str()?,
        ))
    }

    pub fn pin(&self) -> Result<(&str, &str), String> {
        let source = self.build.get(self.method());
        let field = |key| source.and_then(|s| s.get(key)).and_then(Value::as_str);
        field("url")
            .zip(field("sha256"))
            .filter(|_| self.kind().is_some())
            .ok_or_else(|| format!("{} has no source archive to update", self.name))
    }

    /// Whether a build setting, such as linker flags, contains this text.
    pub fn mentions(&self, text: &str) -> bool {
        self.build.to_string().contains(text)
    }

    /// The same package pointing at another release.
    pub fn moved(&self, version: &str, url: &str, sha256: &str) -> Self {
        let mut moved = self.clone();
        moved.version = version.into();
        let method = self.method().to_owned();
        if let Some(Value::Object(source)) = moved.build.get_mut(&method) {
            source.insert("url".into(), url.into());
            source.insert("sha256".into(), sha256.into());
        }
        moved
    }
}

/// Replace string literals once each. The caller evaluates the result to prove it is right.
pub fn repin(text: &str, changes: &[(&str, &str)]) -> Result<String, String> {
    let mut edited = text.to_owned();
    for (old, new) in changes {
        let literal = quote(old);
        match edited.matches(&literal).count() {
            // An address is often derived from the version.
            0 => {}
            1 => edited = edited.replace(&literal, &quote(new)),
            _ => return Err(format!("{literal} occurs more than once. Edit it by hand")),
        }
    }
    Ok(edited)
}

/// Swap in new text unless someone changed the recipe in the meantime.
pub fn replace(file: &Path, before: &str, after: &str) -> Result<(), String> {
    let context = |e: &dyn std::fmt::Display| format!("{}: {e}", file.display());
    // Write through a link to the file it names, so shared recipes stay linked.
    let target = file.canonicalize().map_err(|e| context(&e))?;
    if fs::read_to_string(&target).map_err(|e| context(&e))? != before {
        return Err(context(&"changed during the update. Try again"));
    }
    let mode = fs::metadata(&target)
        .map_err(|e| context(&e))?
        .permissions();
    let dir = target.parent().unwrap_or_else(|| Path::new("."));
    let mut temp = tempfile::NamedTempFile::new_in(dir).map_err(|e| context(&e))?;
    temp.write_all(after.as_bytes()).map_err(|e| context(&e))?;
    temp.as_file()
        .set_permissions(mode)
        .map_err(|e| context(&e))?;
    temp.persist(&target)
        .map(drop)
        .map_err(|e| context(&e.error))
}

/// The documentation comment directly above the package function.
pub fn description(text: &str) -> String {
    let mut lines = Vec::new();
    for line in text.lines().map(str::trim) {
        if let Some(comment) = line.strip_prefix("///") {
            lines.push(comment.trim());
        } else if line.starts_with("pub ") && line.contains("fn package(") {
            return lines.join(" ");
        } else {
            lines.clear();
        }
    }
    String::new()
}
