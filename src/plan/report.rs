//! Offline views over the same resolved plan used for installation.
use std::collections::BTreeSet;

use super::{Build, CATALOG, Package, Plan, evaluate};

impl Package {
    fn label(&self) -> String {
        let kind = match self.build {
            Build::CMake(_) => "cmake",
            Build::Meson(_) => "meson",
            Build::Node(_) => "node",
            Build::Python(_) => "python",
            Build::Make(_) => "make",
            Build::Configure(_) => "source",
            Build::Cargo(_) => "cargo",
            Build::Go(_) => "go",
            Build::Forge(_) => "linux-source-x86_64",
            Build::Linux(_) => "linux-x86_64",
            Build::Toolkit => "toolkit",
        };
        format!("{} {}  [{kind}]", self.name, self.version)
    }
}

/// List the embedded recipes with their default versions and build methods.
///
/// # Errors
/// Returns an error if a bundled recipe cannot be evaluated.
pub fn catalog() -> Result<String, String> {
    let mut lines = Vec::new();
    for (name, _) in CATALOG {
        lines.push(evaluate(name, None, None)?.label());
    }
    Ok(lines.join("\n"))
}

/// Find native and guest packages by name, alias or description.
///
/// # Errors
/// Returns an error if a matching recipe or the embedded catalog is invalid.
pub fn search(term: &str) -> Result<String, String> {
    let term = term.to_lowercase();
    let guests = super::os::search(&term).map_err(|e| e.to_string())?;
    let mut lines = Vec::new();
    for (name, source) in CATALOG {
        if *name == "forge" || *name == "system" {
            continue;
        }
        let summary = source
            .lines()
            .find_map(|line| line.strip_prefix("/// "))
            .unwrap_or_default();
        if name.contains(&term)
            || guests.iter().any(|p| p.name == *name)
            || summary.to_lowercase().contains(&term)
            || super::NIX_ALIASES
                .iter()
                .any(|(alias, target)| target == name && alias.to_lowercase().contains(&term))
        {
            let recipe = evaluate(name, None, None)?;
            lines.push(
                format!("dev.mr     {}  {summary}", recipe.label())
                    .trim_end()
                    .to_owned(),
            );
        }
    }
    for pkg in guests {
        lines.push(format!(
            "system.mr  {} {}  {}",
            pkg.name, pkg.version, pkg.summary
        ));
    }
    if lines.is_empty() {
        return Ok(format!(
            "No packages match {term:?}. Try lithra list or lithra package init --help."
        ));
    }
    Ok(lines.join("\n"))
}

impl Plan {
    fn find(&self, name: &str) -> Option<&Package> {
        self.packages.iter().find(|p| p.name == name)
    }

    /// Show direct inputs, expanding each shared dependency only once.
    #[must_use]
    pub fn tree(&self) -> String {
        let mut lines = Vec::new();
        let mut seen = BTreeSet::new();
        let mut stack = vec![(&self.root, String::new(), true)];
        while let Some((name, mut prefix, last)) = stack.pop() {
            let Some(pkg) = self.find(name) else { continue };
            let mut line = prefix.clone();
            if name != &self.root {
                line.push_str(if last { "└── " } else { "├── " });
                prefix.push_str(if last { "    " } else { "│   " });
            }
            line.push_str(&pkg.label());
            if seen.insert(name) {
                for (i, dep) in pkg.dependencies.iter().rev().enumerate() {
                    stack.push((dep, prefix.clone(), i == 0));
                }
            } else {
                line.push_str(" (shared)");
            }
            lines.push(line);
            if let Build::Forge(forge) = &pkg.build {
                for input in &forge.sources {
                    lines.push(format!(
                        "{prefix}├── {} {}  [source]",
                        input.name, input.version
                    ));
                }
                lines.push(format!(
                    "{prefix}└── {} pinned bootstrap archives  [build only]",
                    forge.bootstrap.len()
                ));
            }
            if let Build::Linux(system) = &pkg.build {
                if system.source {
                    for name in &system.packages {
                        lines.push(format!("{prefix}├── {name}  [source]"));
                    }
                    lines.push(format!("{prefix}└── forge  [kernel and BusyBox]"));
                }
                for (i, pin) in system.inputs.iter().enumerate() {
                    let mark = if i == system.inputs.len().saturating_sub(1) {
                        "└──"
                    } else {
                        "├──"
                    };
                    lines.push(format!(
                        "{prefix}{mark} {} {}  [pinned]",
                        pin.name, pin.version
                    ));
                }
            }
        }
        lines.join("\n")
    }

    /// Compare recipe outputs by name. A changed input can cause its consumers to rebuild.
    #[must_use]
    pub fn diff(&self, after: &Self) -> String {
        self.compare_plans(after).0
    }

    /// Show changed inputs and the number of consumers that may need rebuilding.
    ///
    /// # Errors
    /// Both plans must be valid and refer to the same root.
    pub fn impact(&self, after: &Self) -> Result<String, String> {
        self.validate()
            .and_then(|()| after.validate())
            .map_err(|e| e.to_string())?;
        if self.root != after.root {
            return Err(format!("cannot compare {} with {}", self.root, after.root));
        }
        let (detail, affected, added, removed) = self.compare_plans(after);
        let unchanged = after.packages.len().saturating_sub(affected);
        let rebuild = affected.saturating_sub(added);
        Ok(format!(
            "{added} added, {removed} removed, {rebuild} may rebuild, {unchanged} unchanged\n{detail}"
        ))
    }

    /// One shortest dependency path, without expanding shared subgraphs repeatedly.
    ///
    /// # Errors
    /// Rejects requests for packages outside the selected graph.
    pub fn why(&self, target: &str) -> Result<String, String> {
        use std::collections::{BTreeMap, VecDeque};
        let root = self.root.as_str();
        let mut parent = BTreeMap::from([(root, None)]);
        let mut queue = VecDeque::from([root]);
        while let Some(name) = queue.pop_front() {
            if name == target {
                let mut path = vec![name];
                let mut current = name;
                while let Some(Some(prev)) = parent.get(current).copied() {
                    path.push(prev);
                    current = prev;
                }
                path.reverse();
                return Ok(path.join(" -> "));
            }
            if let Some(pkg) = self.find(name) {
                for dep in &pkg.dependencies {
                    if !parent.contains_key(dep.as_str()) {
                        parent.insert(dep, Some(name));
                        queue.push_back(dep);
                    }
                }
            }
        }
        Err(format!("{target} is not in the plan for {root}"))
    }

    /// Find a single executable for the shorthand run command.
    ///
    /// # Errors
    /// Multi-program recipes need an explicit command.
    pub fn executable(&self) -> Result<&str, String> {
        match self.find(&self.root).map(|p| &p.build) {
            Some(Build::Cargo(c)) => Ok(&c.binary),
            Some(Build::Go(m)) => Ok(&m.binary),
            Some(Build::Make(spec)) if spec.files.contains_key(&format!("bin/{}", self.root)) => {
                Ok(&self.root)
            }
            Some(Build::Node(s) | Build::Python(s)) => Ok(&s.binary),
            Some(Build::Make(spec)) => {
                let mut commands = spec
                    .files
                    .keys()
                    .filter_map(|path| path.strip_prefix("bin/"));
                match (commands.next(), commands.next()) {
                    (Some(name), None) => Ok(name),
                    _ => Err(format!(
                        "choose a command: lithra run {} -- PROGRAM",
                        self.root
                    )),
                }
            }
            Some(Build::Configure(_) | Build::CMake(_) | Build::Meson(_)) => Ok(&self.root),
            _ => Err(format!(
                "choose a command: lithra run {} -- PROGRAM",
                self.root
            )),
        }
    }

    fn compare_plans(&self, after: &Self) -> (String, usize, usize, usize) {
        let mut lines = Vec::new();
        for old in &self.packages {
            if after.find(&old.name).is_none() {
                lines.push(format!("- {}", old.label()));
            }
        }
        let removed = lines.len();
        let mut added = 0usize;
        // Dependency order lets us propagate an edit to consumers in a single pass.
        let mut affected = BTreeSet::new();
        for new in &after.packages {
            match self.find(&new.name) {
                None => {
                    added = added.saturating_add(1);
                    lines.push(format!("+ {}", new.label()));
                }
                Some(old) if old != new => {
                    lines.push(format!("~ {}", new.name));
                    changes(old, new, &mut lines);
                }
                Some(_) => {
                    let inputs = new
                        .dependencies
                        .iter()
                        .filter(|dep| affected.contains(*dep))
                        .cloned()
                        .collect::<Vec<_>>();
                    if inputs.is_empty() {
                        continue;
                    }
                    lines.push(format!("~ {} (via {})", new.name, inputs.join(", ")));
                }
            }
            affected.insert(new.name.clone());
        }
        if lines.is_empty() {
            lines.push("No recipe changes.".into());
        }
        (lines.join("\n"), affected.len(), added, removed)
    }
}

fn changes(old: &Package, new: &Package, lines: &mut Vec<String>) {
    fn field<T: std::fmt::Debug + PartialEq>(lines: &mut Vec<String>, name: &str, a: &T, b: &T) {
        if a != b {
            lines.push(format!("  {name}: {a:?} -> {b:?}"));
        }
    }

    field(lines, "version", &old.version, &new.version);
    field(lines, "dependencies", &old.dependencies, &new.dependencies);

    if let (Build::Forge(a), Build::Forge(b)) = (&old.build, &new.build) {
        field(lines, "hostname", &a.hostname, &b.hostname);
        for (role, before, after) in [
            ("source", &a.sources, &b.sources),
            ("bootstrap", &a.bootstrap, &b.bootstrap),
        ] {
            for pin in before {
                match after.iter().find(|p| p.name == pin.name) {
                    None => lines.push(format!("  - {role} {}", pin.name)),
                    Some(new) if new != pin => field(lines, role, pin, new),
                    Some(_) => {}
                }
            }
            for pin in after {
                if !before.iter().any(|p| p.name == pin.name) {
                    lines.push(format!("  + {role} {}", pin.name));
                }
            }
        }
    } else if let (Build::Linux(a), Build::Linux(b)) = (&old.build, &new.build) {
        field(lines, "hostname", &a.hostname, &b.hostname);
        field(lines, "packages", &a.packages, &b.packages);
        for input in &a.inputs {
            match b.inputs.iter().find(|p| p.name == input.name) {
                None => lines.push(format!("  - {} {}", input.name, input.version)),
                Some(after) if input != after => field(lines, &input.name, input, after),
                Some(_) => {}
            }
        }
        for input in &b.inputs {
            if !a.inputs.iter().any(|p| p.name == input.name) {
                lines.push(format!("  + {} {}", input.name, input.version));
            }
        }
    } else if let (Build::Node(a), Build::Node(b)) | (Build::Python(a), Build::Python(b)) =
        (&old.build, &new.build)
    {
        field(lines, "url", &a.url, &b.url);
        field(lines, "sha256", &a.sha256, &b.sha256);
        field(lines, "binary", &a.binary, &b.binary);
        field(lines, "entry", &a.entry, &b.entry);
        field(lines, "npm_lock", &a.npm_lock, &b.npm_lock);
        field(lines, "files", &a.files, &b.files);
    } else if let (Build::CMake(a), Build::CMake(b)) | (Build::Meson(a), Build::Meson(b)) =
        (&old.build, &new.build)
    {
        field(lines, "url", &a.url, &b.url);
        field(lines, "sha256", &a.sha256, &b.sha256);
        field(lines, "configure", &a.configure, &b.configure);
    } else if let (Build::Configure(a), Build::Configure(b)) = (&old.build, &new.build) {
        field(lines, "url", &a.url, &b.url);
        field(lines, "sha256", &a.sha256, &b.sha256);
        field(lines, "configure", &a.configure, &b.configure);
    } else if let (Build::Make(a), Build::Make(b)) = (&old.build, &new.build) {
        field(lines, "url", &a.url, &b.url);
        field(lines, "sha256", &a.sha256, &b.sha256);
        field(lines, "configure", &a.configure, &b.configure);
        field(lines, "prepare", &a.prepare, &b.prepare);
        field(lines, "args", &a.args, &b.args);
        field(lines, "finish", &a.finish, &b.finish);
        field(lines, "files", &a.files, &b.files);
    } else if let (Build::Go(a), Build::Go(b)) = (&old.build, &new.build) {
        field(lines, "url", &a.url, &b.url);
        field(lines, "sha256", &a.sha256, &b.sha256);
        field(lines, "binary", &a.binary, &b.binary);
        field(lines, "directory", &a.directory, &b.directory);
        field(lines, "ldflags", &a.ldflags, &b.ldflags);
        field(lines, "proxy", &a.proxy, &b.proxy);
    } else if let (Build::Cargo(a), Build::Cargo(b)) = (&old.build, &new.build) {
        field(lines, "url", &a.url, &b.url);
        field(lines, "sha256", &a.sha256, &b.sha256);
        field(lines, "binary", &a.binary, &b.binary);
        field(lines, "features", &a.features, &b.features);
    } else {
        field(lines, "build", &old.build, &new.build);
    }
}

impl Plan {
    /// Estimate missing native source downloads without modifying the store.
    /// Counts are by digest. Existing paths are hints, never integrity checks.
    ///
    /// # Errors
    /// Reports inaccessible cache entries and malformed bundled size data.
    pub fn source_summary(&self, store: &std::path::Path) -> std::io::Result<String> {
        use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
        use sha2::{Digest, Sha256};
        #[derive(serde::Deserialize)]
        struct Pin<'a> {
            sha256: &'a str,
            bytes: u64,
        }
        let sizes: Vec<Pin<'_>> = serde_json::from_str(include_str!("native/os/catalog.json"))?;
        let mut sources = BTreeSet::new();
        for package in &self.packages {
            if let Some((_, hash)) = package.build.archive() {
                sources.insert(hash.to_owned());
            }
            sources.extend(package.catalog_hashes()?);
            if let Build::Go(module) = &package.build {
                sources.extend(module.proxy.values().cloned());
            }
        }
        let mut bytes = 0u64;
        let mut unknown = 0usize;
        let mut present = 0usize;
        for hash in &sources {
            let key = URL_SAFE_NO_PAD.encode(Sha256::digest(hash));
            if store.join("downloads").join(key).try_exists()? {
                present = present.saturating_add(1);
            } else if let Some(pin) = sizes.iter().find(|p| p.sha256 == *hash) {
                bytes = bytes.saturating_add(pin.bytes);
            } else {
                unknown = unknown.saturating_add(1);
            }
        }
        let mut text = format!(
            "Source archives: {present}/{} present locally. Missing: {bytes} bytes",
            sources.len()
        );
        if unknown != 0 {
            use std::fmt::Write as _;
            let _ = write!(text, " + {unknown} of unknown size");
        }
        Ok(text)
    }
}
