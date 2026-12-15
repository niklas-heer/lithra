//! Offline views over the same resolved plan used for installation.
use std::collections::BTreeSet;

use super::{Build, CATALOG, Package, Plan, evaluate};

impl Package {
    fn label(&self) -> String {
        let kind = match self.build {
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
        let mut lines = Vec::new();
        for old in &self.packages {
            if after.find(&old.name).is_none() {
                lines.push(format!("- {}", old.label()));
            }
        }
        // Dependency order lets us propagate an edit to consumers in a single pass.
        let mut affected = BTreeSet::new();
        for new in &after.packages {
            match self.find(&new.name) {
                None => lines.push(format!("+ {}", new.label())),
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
            return "No recipe changes.".into();
        }
        lines.join("\n")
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
    } else if let (Build::Configure(a), Build::Configure(b)) = (&old.build, &new.build) {
        field(lines, "url", &a.url, &b.url);
        field(lines, "sha256", &a.sha256, &b.sha256);
        field(lines, "configure", &a.configure, &b.configure);
    } else if let (Build::Cargo(a), Build::Cargo(b)) = (&old.build, &new.build) {
        field(lines, "url", &a.url, &b.url);
        field(lines, "sha256", &a.sha256, &b.sha256);
        field(lines, "binary", &a.binary, &b.binary);
        field(lines, "features", &a.features, &b.features);
    } else {
        field(lines, "build", &old.build, &new.build);
    }
}
