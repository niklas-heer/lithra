//! Fetch, pin and inspect source archives without unpacking or running them.
use super::recipe::Kind;
use crate::Cache;
use base64::{
    Engine as _,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
};
use clap::Args;
use sha2::{Digest as _, Sha256};
use std::{
    collections::BTreeSet,
    fs::File,
    io::{self, Read, Write},
    path::{Component, Path, PathBuf},
};

const MAX_ARCHIVE: u64 = 2 * 1024 * 1024 * 1024;
const MAX_UNPACKED: u64 = 16 * 1024 * 1024 * 1024;
const MAX_MANIFEST: u64 = 1024 * 1024;

#[derive(Args)]
pub struct Origin {
    /// Use this local copy of the archive instead of downloading it.
    #[arg(long)]
    pub archive: Option<PathBuf>,
    /// Published SHA-256 as 64 hexadecimal digits or sha256-BASE64.
    #[arg(long)]
    pub sha256: Option<String>,
}

/// A verified archive in the store's download cache.
pub struct Archive {
    pub sha256: String,
    file: PathBuf,
}

/// Build files found at the top of a source release.
#[derive(Default)]
pub struct Project {
    names: BTreeSet<String>,
    runnable_configure: bool,
    cargo: String,
    module: String,
    go_main: bool,
    package_json: String,
}

struct Hasher<W> {
    hash: Sha256,
    inner: W,
}

impl<W: Write> Write for Hasher<W> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let count = self.inner.write(bytes)?;
        self.hash.update(bytes.get(..count).unwrap_or_default());
        Ok(count)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

fn pin(digest: &[u8]) -> String {
    format!("sha256-{}", STANDARD.encode(digest))
}

/// Accept the hexadecimal form that most projects publish.
fn normalize(text: &str) -> Result<String, String> {
    let invalid = || "expected --sha256 as 64 hexadecimal digits or sha256-BASE64".to_owned();
    if let Some(base) = text.strip_prefix("sha256-") {
        let bytes = STANDARD.decode(base).map_err(|_| invalid())?;
        return (bytes.len() == 32).then(|| pin(&bytes)).ok_or_else(invalid);
    }
    if text.len() != 64 || !text.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(invalid());
    }
    let digits: Vec<char> = text.chars().collect();
    let bytes = digits
        .chunks(2)
        .map(|pair| u8::from_str_radix(&pair.iter().collect::<String>(), 16))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| invalid())?;
    Ok(pin(&bytes))
}

fn check_url(url: &str) -> Result<(), String> {
    let valid = url
        .strip_prefix("https://")
        .and_then(|rest| rest.split_once('/'))
        .is_some_and(|(host, path)| !host.is_empty() && !host.contains('@') && !path.is_empty());
    if valid && !url.contains(|c: char| c.is_whitespace() || c.is_control()) {
        return Ok(());
    }
    Err("expected an HTTPS archive URL without credentials".into())
}

fn copy(reader: impl Read, target: &File) -> io::Result<String> {
    let mut writer = Hasher {
        hash: Sha256::new(),
        inner: target,
    };
    let limit = MAX_ARCHIVE.saturating_add(1);
    if io::copy(&mut reader.take(limit), &mut writer)? > MAX_ARCHIVE {
        return Err(io::Error::other("archive exceeds 2 GiB"));
    }
    Ok(pin(&writer.hash.finalize()))
}

fn download(url: &str, target: &File) -> Result<String, String> {
    #[expect(
        clippy::duration_suboptimal_units,
        reason = "The Rust 1.90 bootstrap compiler predates Duration::from_mins"
    )]
    const TIMEOUT: std::time::Duration = std::time::Duration::from_secs(600);
    let config = ureq::Agent::config_builder()
        .https_only(true)
        .timeout_global(Some(TIMEOUT))
        .build();
    let mut response = ureq::Agent::new_with_config(config)
        .get(url)
        .call()
        .map_err(|e| format!("download {url}: {e}"))?;
    copy(response.body_mut().as_reader(), target).map_err(|e| format!("download {url}: {e}"))
}

/// Put the archive in the store's download cache and return its pin.
pub fn acquire(url: &str, origin: &Origin, cache: &Cache) -> Result<Archive, String> {
    check_url(url)?;
    let expected = origin.sha256.as_deref().map(normalize).transpose()?;
    // The open store holds the lock that protects its downloads.
    let store = cache.open()?;
    let downloads = cache.store.join("downloads");
    let cached = |hash: &str| downloads.join(URL_SAFE_NO_PAD.encode(Sha256::digest(hash)));
    let temp = tempfile::NamedTempFile::new_in(&downloads).map_err(|e| e.to_string())?;
    let local = origin.archive.clone().or_else(|| {
        expected
            .as_deref()
            .map(cached)
            .filter(|file| file.is_file())
    });
    let sha256 = if let Some(file) = local {
        let context = |e: io::Error| format!("{}: {e}", file.display());
        copy(File::open(&file).map_err(context)?, temp.as_file()).map_err(context)?
    } else if cache.offline {
        return Err(format!(
            "offline: missing source {url}. Pass a local copy with --archive"
        ));
    } else {
        download(url, temp.as_file())?
    };
    if let Some(expected) = expected.filter(|hash| *hash != sha256) {
        return Err(format!(
            "SHA-256 mismatch for {url}: expected {expected}, got {sha256}"
        ));
    }
    let file = cached(&sha256);
    temp.persist(&file).map_err(|e| e.to_string())?;
    drop(store);
    Ok(Archive { sha256, file })
}

impl Archive {
    /// Read the names and manifests at the top of the archive.
    pub fn inspect(&self) -> Result<Project, String> {
        let file = File::open(&self.file).map_err(|e| e.to_string())?;
        scan(file)
            .map_err(|e| format!("expected a .tar.gz, .tar.xz or .tar.bz2 source release: {e}"))
    }
}

fn scan(file: File) -> io::Result<Project> {
    let mut project = Project::default();
    let mut top = BTreeSet::new();
    let mut archive = tar::Archive::new(lithra::source_reader(file)?.take(MAX_UNPACKED));
    for entry in archive.entries()? {
        let mut entry = entry?;
        let kind = entry.header().entry_type();
        if kind.is_pax_global_extensions() || kind.is_pax_local_extensions() {
            continue;
        }
        let path = entry.path()?.into_owned();
        let parts: Vec<_> = path
            .components()
            .filter(|part| !matches!(part, Component::CurDir))
            .collect();
        if let Some(first) = parts.first() {
            top.insert(first.as_os_str().to_owned());
        }
        let [_, Component::Normal(name)] = parts.as_slice() else {
            continue;
        };
        if kind.is_dir() {
            continue;
        }
        let Some(name) = name.to_str() else { continue };
        project.names.insert(name.into());
        let go = Path::new(name).extension().is_some_and(|ext| ext == "go")
            && !name.ends_with("_test.go");
        if name == "configure" {
            project.runnable_configure = entry.header().mode()? & 0o111 != 0;
        } else if go || matches!(name, "Cargo.toml" | "go.mod" | "package.json") {
            let mut bytes = Vec::new();
            entry.by_ref().take(MAX_MANIFEST).read_to_end(&mut bytes)?;
            let text = String::from_utf8_lossy(&bytes).into_owned();
            match name {
                "Cargo.toml" => project.cargo = text,
                "package.json" => project.package_json = text,
                "go.mod" => project.module = text,
                _ => project.go_main |= text.lines().any(|line| line.trim() == "package main"),
            }
        }
    }
    if top.len() != 1 {
        return Err(io::Error::other("expected a single top-level directory"));
    }
    Ok(project)
}

impl Project {
    fn has(&self, name: &str) -> bool {
        self.names.contains(name)
    }

    /// Pick a supported build system, or check the one the user asked for.
    pub fn choose(&self, wanted: Option<Kind>) -> Result<Kind, String> {
        // Preserve the choice of the native build system when a project
        // also ships a convenience Makefile.
        let mut found: Vec<_> = [
            (Kind::Configure, "configure"),
            (Kind::Cargo, "Cargo.toml"),
            (Kind::Go, "go.mod"),
            (Kind::CMake, "CMakeLists.txt"),
            (Kind::Meson, "meson.build"),
            (Kind::Node, "package.json"),
        ]
        .into_iter()
        .filter(|(_, file)| self.has(file))
        .map(|(kind, _)| kind)
        .collect();
        if (found.is_empty() || wanted == Some(Kind::Make))
            && ["Makefile", "makefile", "GNUmakefile"]
                .iter()
                .any(|name| self.has(name))
        {
            found.push(Kind::Make);
        }
        let kind = match (wanted, found.as_slice()) {
            (Some(kind), _) if found.contains(&kind) => kind,
            (Some(kind), _) => {
                return Err(format!(
                    "the archive has no {} at its top level",
                    kind.marker()
                ));
            }
            (None, [kind]) => *kind,
            (None, []) => return Err(self.unsupported()),
            (None, _) => {
                return Err(
                    "the archive supports several build systems. Choose one with --build".into(),
                );
            }
        };
        match kind {
            Kind::Configure if !self.runnable_configure => {
                Err("the archive's configure script is not executable".into())
            }
            Kind::Cargo if !self.has("Cargo.lock") => {
                Err("Cargo builds need a Cargo.lock at the top of the archive".into())
            }
            Kind::Go if !self.go_main => {
                Err("Go builds need a main package at the top of the archive".into())
            }
            kind => Ok(kind),
        }
    }

    fn unsupported(&self) -> String {
        let hints = [("build.zig", "Zig"), ("pyproject.toml", "Python")];
        if self.has("configure.ac") {
            return "this archive has configure.ac but no configure script. Use the project's release archive instead of a repository snapshot".into();
        }
        let supported = "Lithra builds projects with a configure script, Makefile, CMakeLists.txt, meson.build, package.json, Cargo.lock or a Go main package";
        for (file, name) in hints {
            if self.has(file) {
                return format!("this is a {name} project. {supported}");
            }
        }
        format!("no supported build file found. {supported}")
    }

    pub fn needs_npm(&self) -> bool {
        ["package-lock.json", "npm-shrinkwrap.json", "binding.gyp"]
            .iter()
            .any(|name| self.has(name))
    }

    /// Select a declared CLI without running package scripts.
    pub fn node(&self, wanted: Option<&str>) -> Result<(String, String), String> {
        let manifest: serde_json::Value = serde_json::from_str(&self.package_json)
            .map_err(|e| format!("invalid package.json: {e}"))?;
        let (name, entry) = match manifest.get("bin").unwrap_or(&serde_json::Value::Null) {
            serde_json::Value::String(path) => {
                let name = manifest
                    .get("name")
                    .and_then(serde_json::Value::as_str)
                    .and_then(|s| s.rsplit('/').next());
                (
                    wanted
                        .or(name)
                        .ok_or("missing package name. Pass --binary")?,
                    path.as_str(),
                )
            }
            serde_json::Value::Object(commands) => {
                let name = match wanted {
                    Some(name) => name,
                    None if commands.len() == 1 => commands.keys().next().ok_or("missing bin")?,
                    None => {
                        return Err(format!(
                            "choose a package.json bin with --binary from {}",
                            commands.keys().cloned().collect::<Vec<_>>().join(", ")
                        ));
                    }
                };
                let path = commands
                    .get(name)
                    .and_then(serde_json::Value::as_str)
                    .ok_or_else(|| format!("no package.json bin for {name}"))?;
                (name, path)
            }
            _ => return Err("Node.js packages need a package.json bin command".into()),
        };
        Ok((name.into(), entry.trim_start_matches("./").into()))
    }

    /// The executable that a Cargo or Go recipe should install by default.
    pub fn binary(&self, kind: Kind) -> Result<String, String> {
        if kind == Kind::Go {
            return self
                .module
                .lines()
                .find_map(|line| line.trim().strip_prefix("module "))
                .and_then(|module| {
                    module
                        .trim()
                        .trim_matches('"')
                        .rsplit('/')
                        .find(|part| !is_major(part))
                })
                .map(str::to_owned)
                .ok_or_else(|| "cannot read the module name. Pass --binary".into());
        }
        let (package, binaries) = cargo_names(&self.cargo);
        match (binaries.as_slice(), package) {
            ([only], _) => Ok(only.clone()),
            ([], Some(package)) => Ok(package),
            (_, Some(package)) if binaries.contains(&package) => Ok(package),
            ([], None) => Err("this is a Cargo workspace. Pass --binary".into()),
            _ => Err(format!(
                "choose an executable with --binary: {}",
                binaries.join(", ")
            )),
        }
    }
}

/// Go module paths can end in a major version such as v2.
fn is_major(part: &str) -> bool {
    part.strip_prefix('v')
        .is_some_and(|digits| !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()))
}

/// Read the package name and explicit executables. The build itself validates the choice.
fn cargo_names(manifest: &str) -> (Option<String>, Vec<String>) {
    let mut section = String::new();
    let mut package = None;
    let mut binaries = Vec::new();
    for line in manifest.lines().map(str::trim) {
        if line.starts_with('[') {
            section = line
                .split('#')
                .next()
                .unwrap_or_default()
                .split_whitespace()
                .collect();
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        if key.trim() != "name" {
            continue;
        }
        let value = value.trim();
        let Some(name) = ['"', '\''].iter().find_map(|quote| {
            value
                .strip_prefix(*quote)?
                .split_once(*quote)
                .map(|(name, _)| name.to_owned())
        }) else {
            continue;
        };
        match section.as_str() {
            "[package]" => package = Some(name),
            "[[bin]]" => binaries.push(name),
            _ => {}
        }
    }
    (package, binaries)
}

#[cfg(test)]
mod tests {
    use super::{cargo_names, check_url, is_major, normalize};

    #[test]
    fn checksums_accept_hexadecimal_and_reject_ambiguity() {
        let base = "sha256-47DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU=";
        let hex = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
        assert_eq!(normalize(hex).unwrap(), base);
        assert_eq!(normalize(base).unwrap(), base);
        for bad in ["", "sha256-AAAA", "é", &hex.replace('e', "g")] {
            assert!(normalize(bad).is_err());
        }
    }

    #[test]
    fn urls_need_https_without_credentials() {
        assert!(check_url("https://example.org/a.tar.gz").is_ok());
        for bad in [
            "http://example.org/a",
            "https://user@example.org/a",
            "https://example.org",
            "https://example.org/a b",
        ] {
            assert!(check_url(bad).is_err());
        }
    }

    #[test]
    fn manifests_name_their_executables() {
        let text = "[package]\nname = \"demo\"\n[[bin]] # main\nname = 'rg'\n[dependencies.x]\nname = \"no\"";
        assert_eq!(
            cargo_names(text),
            (Some("demo".into()), vec!["rg".to_owned()])
        );
        assert!(is_major("v2") && !is_major("vet"));
    }
}
