//! A project describes its package roots once for development and boot.
use super::{Store, parent};
use crate::plan::{eval_modules, system::validate_hostname, valid_name};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    fs,
    io::{self, Error, Write},
    path::{Path, PathBuf},
    process::Command,
};

mod cache;
mod image;
mod packages;
pub(in crate::plan) use packages::resolve as sources;
pub(in crate::plan) mod payload;
pub use cache::keygen;
pub use image::Project;

/// Morrow's editor and the embedded evaluator use the same schema.
pub const SCHEMA: &str = include_str!("os/schema.mr");

#[derive(Serialize, Deserialize, PartialEq, Eq, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub struct Service {
    pub name: String,
    pub run: String,
    pub user: String,
    pub ready: String,
    #[serde(default)]
    pub retries: u8,
}

/// Evaluated machine settings. Shell commands run only in the build namespace or VM.
#[derive(Serialize, Deserialize, PartialEq, Eq, Debug)]
#[serde(deny_unknown_fields)]
pub struct System {
    pub hostname: String,
    pub packages: Vec<String>,
    pub users: Vec<String>,
    pub services: Vec<Service>,
    pub checks: Vec<String>,
    pub sources: Vec<String>,
    pub build: Vec<String>,
    pub network: bool,
    pub memory: u32,
    pub cpus: u32,
    pub desktop: bool,
}

fn check_names<'a>(items: impl Iterator<Item = &'a str>, kind: &str) -> io::Result<()> {
    let mut seen = BTreeSet::new();
    for item in items {
        if !valid_name(item) || !seen.insert(item) || item.len() > 63 {
            return Err(Error::other(format!(
                "invalid or duplicate {kind} {item:?}"
            )));
        }
    }
    Ok(())
}

impl System {
    /// Evaluate a system without touching its store.
    ///
    /// # Errors
    /// Invalid types, names, references and hardware settings are rejected.
    pub fn read(path: &Path) -> io::Result<Self> {
        let source = fs::read_to_string(path)
            .map_err(|e| Error::other(format!("{}: {e}", path.display())))?;
        let module = source
            .lines()
            .any(|line| line.trim_start().starts_with("import pkgs"))
            .then(|| fs::read_to_string(path.with_file_name("pkgs.mr")))
            .transpose()?;
        let json = eval_modules(SCHEMA, source, "system", None, module).map_err(Error::other)?;
        let system: Self = serde_json::from_str(&json)?;
        system.validate()?;
        Ok(system)
    }

    fn validate(&self) -> io::Result<()> {
        validate_hostname(&self.hostname).map_err(Error::other)?;
        if !(128..=65536).contains(&self.memory) || !(1..=64).contains(&self.cpus) {
            return Err(Error::other(
                "expected memory in 128..65536 MiB and cpus in 1..64",
            ));
        }
        check_names(self.users.iter().map(String::as_str), "user")?;
        if self.users.iter().any(|u| {
            u == "root" || u.len() > 32 || !u.starts_with(|c: char| c.is_ascii_lowercase())
        }) {
            return Err(Error::other(
                "expected a non-root user starting with a lowercase letter",
            ));
        }
        check_names(self.services.iter().map(|s| s.name.as_str()), "service")?;
        for svc in &self.services {
            if svc.retries > 10 {
                return Err(Error::other("expected retries in 0..10"));
            }
            if svc.run.trim().is_empty() || (svc.user != "root" && !self.users.contains(&svc.user))
            {
                return Err(Error::other(format!(
                    "{} needs a command and a declared user",
                    svc.name
                )));
            }
        }
        let mut names = BTreeSet::new();
        if self.packages.is_empty()
            || self
                .packages
                .iter()
                .any(|name| !packages::safe(name) || !names.insert(name))
        {
            return Err(Error::other("expected distinct package names"));
        }
        Ok(())
    }
}

/// A pinned upstream source and the dependencies chosen by the resolver.
#[derive(Serialize, Deserialize, PartialEq, Eq, Debug)]
#[serde(deny_unknown_fields)]
pub struct Pin {
    pub name: String,
    pub version: String,
    pub bytes: u64,
    pub url: String,
    pub sha256: String,
    pub dependencies: Vec<String>,
}

#[derive(Serialize, Deserialize, Debug)]
#[serde(deny_unknown_fields)]
pub struct Lock {
    format: u32,
    roots: Vec<String>,
    pub packages: Vec<Pin>,
}

impl Lock {
    /// Load the lock beside the Morrow file, refusing stale package roots.
    ///
    /// # Errors
    /// Reports missing, malformed or incompatible package pins.
    pub fn read(path: &Path, sys: &System) -> io::Result<Self> {
        let bytes = fs::read(path.with_extension("lock"))
            .map_err(|e| Error::other(format!("{e}. Run lithra os lock")))?;
        if packages::legacy_lock(&bytes) {
            return Err(Error::other("stale system lock. Run lithra os lock"));
        }
        let lock: Self = serde_json::from_slice(&bytes)?;
        lock.validate(sys)?;
        Ok(lock)
    }

    /// Packages selected by the project, excluding implicit build inputs.
    pub fn requested(&self) -> impl Iterator<Item = &Pin> {
        self.packages
            .iter()
            .filter(|pin| self.roots.contains(&pin.name))
    }

    /// Show a shortest path from each direct root to the selected package.
    ///
    /// # Errors
    /// Reports a missing package.
    pub fn why(&self, name: &str) -> io::Result<String> {
        let by_name: BTreeMap<_, _> = self.packages.iter().map(|p| (p.name.as_str(), p)).collect();
        let mut lines = Vec::new();
        let mut roots = self.roots.clone();
        if !roots.iter().any(|r| r == "bash") {
            roots.push("bash".into());
        }
        for root in &roots {
            let mut queue = VecDeque::from([(root.as_str(), root.clone())]);
            let mut seen = BTreeSet::new();
            while let Some((next, path)) = queue.pop_front() {
                if !seen.insert(next) {
                    continue;
                }
                if next == name {
                    lines.push(path);
                    break;
                }
                if let Some(pkg) = by_name.get(next) {
                    for dep in &pkg.dependencies {
                        queue.push_back((dep, format!("{path} -> {dep}")));
                    }
                }
            }
        }
        if lines.is_empty() && by_name.contains_key(name) {
            lines.push(format!("forge -> {name}"));
        }
        if lines.is_empty() {
            return Err(Error::other(format!("no dependency path to {name}")));
        }
        Ok(lines.join("\n"))
    }
}

fn atomic(path: &Path, data: &[u8]) -> io::Result<()> {
    let mut tmp = tempfile::NamedTempFile::new_in(parent(path))?;
    tmp.write_all(data)?;
    tmp.persist(path)?;
    Ok(())
}

fn checked(cmd: &mut Command) -> io::Result<()> {
    let status = cmd.status()?;
    if !status.success() {
        return Err(Error::other(format!(
            "{}: {status}",
            cmd.get_program().display()
        )));
    }
    Ok(())
}

fn sandbox(root: &Path, writable: bool) -> Command {
    let mut c = crate::isolate_command();
    c.args([
        "--die-with-parent",
        "--new-session",
        "--unshare-all",
        "--uid",
        "1000",
        "--gid",
        "1000",
        "--clearenv",
        "--setenv",
        "PATH",
        "/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin",
        "--setenv",
        "HOME",
        "/tmp",
        "--setenv",
        "LC_ALL",
        "C",
        "--setenv",
        "SOURCE_DATE_EPOCH",
        "1",
        "--hostname",
        "lithra",
        if writable { "--bind" } else { "--ro-bind" },
    ])
    .arg(root)
    .args(["/", "--dev", "/dev", "--proc", "/proc", "--tmpfs", "/tmp"]);
    c
}
