//! Only fetch registry tarballs bound by the project archive or an explicit catalog lock.
use super::{Build, Error, File, Package, Path, fs, io};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::Deserialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    io::Read as _,
    path::Component,
};

const LOCKS: [&str; 2] = ["npm-shrinkwrap.json", "package-lock.json"];
const MAX_LOCK: u64 = 32 * 1024 * 1024;

impl Package {
    // A registry release can omit its source repository's lockfile. Keep the
    // production lock in the CLI and its digest in plans, receipts and keys.
    pub(in crate::plan) fn catalog_lock(&self) -> Result<Option<&'static [u8]>, String> {
        use sha2::{Digest as _, Sha256};
        #[derive(Deserialize)]
        struct Release<'a> {
            version: &'a str,
        }
        let Build::Node(spec) = &self.build else {
            return Ok(None);
        };
        if spec.npm_lock.is_empty() {
            return Ok(None);
        }
        let bytes = include_bytes!("../../locks/eslint.json");
        if spec.npm_lock != format!("sha256-{}", STANDARD.encode(Sha256::digest(bytes))) {
            return Err(format!("unknown npm lock for {}", self.name));
        }
        let release: Release<'_> = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
        if self.version != release.version {
            return Err(format!(
                "catalog npm lock is for version {}, not {}",
                release.version, self.version
            ));
        }
        Ok(Some(bytes))
    }

    pub(in crate::plan) fn catalog_hashes(&self) -> io::Result<Vec<String>> {
        let Some(lock) = self.catalog_lock().map_err(Error::other)? else {
            return Ok(vec![]);
        };
        Ok(parse(lock)?.into_iter().map(|pin| pin.hash).collect())
    }

    pub(in crate::plan) fn uses_npm(&self) -> bool {
        matches!(self.build, Build::Node(_)) && self.dependencies.iter().any(|d| d == "npm")
    }
}

pub(super) fn needs_npm(root: &Path) -> io::Result<bool> {
    for name in LOCKS.into_iter().chain(["binding.gyp"]) {
        if root.join(name).try_exists()? {
            return Ok(true);
        }
    }
    Ok(false)
}

#[derive(Deserialize)]
struct Lock {
    #[serde(rename = "lockfileVersion")]
    version: u32,
    packages: BTreeMap<String, Dependency>,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Dependency {
    dev: bool,
    in_bundle: bool,
    link: bool,
    resolved: String,
    integrity: String,
    #[serde(flatten)]
    platform: Platform,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Platform {
    optional: bool,
    cpu: Vec<String>,
    os: Vec<String>,
    libc: Vec<String>,
}

pub(super) struct Pin {
    pub name: String,
    pub hash: String,
    pub url: String,
}

fn supports(values: &[String], target: &str) -> bool {
    !values.iter().any(|v| v.strip_prefix('!') == Some(target))
        && (values.iter().all(|v| v.starts_with('!'))
            || values.iter().any(|v| v == target || v == "any"))
}

pub(super) fn parse(bytes: &[u8]) -> io::Result<Vec<Pin>> {
    let lock: Lock = serde_json::from_slice(bytes)
        .map_err(|e| Error::other(format!("invalid npm lockfile (expected v2 or v3): {e}")))?;
    if !matches!(lock.version, 2 | 3) || !lock.packages.contains_key("") {
        return Err(Error::other(
            "expected an npm lockfile v2 or v3 with a root package",
        ));
    }
    let mut seen = BTreeSet::new();
    let mut pins = Vec::new();
    for (name, dep) in lock.packages {
        if name.is_empty() || dep.dev || dep.in_bundle {
            continue;
        }
        if dep.platform.optional
            && (!supports(&dep.platform.os, "linux")
                || !supports(&dep.platform.cpu, "x64")
                || !supports(&dep.platform.libc, "glibc"))
        {
            continue;
        }
        if dep.link
            || !name.starts_with("node_modules/")
            || name
                .split('/')
                .any(|p| matches!(p, "" | "." | "..") || p.contains(['\\', '\0']))
            || !dep.resolved.starts_with("https://registry.npmjs.org/")
            || dep.resolved.contains(['?', '#', '\\'])
            || dep.resolved.contains(char::is_whitespace)
        {
            return Err(Error::other(format!(
                "{name}: expected an HTTPS npm registry tarball. Workspace, file and Git dependencies are unsupported"
            )));
        }
        let valid = dep
            .integrity
            .split_once('-')
            .is_some_and(|(algorithm, digest)| {
                STANDARD.decode(digest).is_ok_and(|bytes| {
                    matches!((algorithm, bytes.len()), ("sha512", 64) | ("sha256", 32))
                        && STANDARD.encode(bytes) == digest
                })
            });
        if !valid {
            return Err(Error::other(format!(
                "{name}: expected npm integrity with SHA-512 or SHA-256"
            )));
        }
        if seen.insert(dep.integrity.clone()) {
            pins.push(Pin {
                name,
                hash: dep.integrity,
                url: dep.resolved,
            });
        }
    }
    Ok(pins)
}

pub(super) fn from_dir(root: &Path) -> io::Result<Vec<Pin>> {
    for name in LOCKS {
        let path = root.join(name);
        if path.try_exists()? {
            let meta = path.symlink_metadata()?;
            if !meta.is_file() || meta.len() > MAX_LOCK {
                return Err(Error::other("invalid npm lockfile"));
            }
            return parse(&fs::read(path)?);
        }
    }
    Ok(vec![])
}

// Reading a receipt must never require unpacking a project or executing npm.
pub(super) fn from_archive(path: &Path) -> io::Result<Vec<Pin>> {
    let mut archive = tar::Archive::new(crate::source_reader(File::open(path)?)?);
    let mut locks = BTreeMap::new();
    for entry in archive.entries()? {
        let mut entry = entry?;
        let path = entry.path()?.into_owned();
        let mut components = path.components().filter(|c| *c != Component::CurDir);
        let (Some(Component::Normal(_)), Some(Component::Normal(file)), None) =
            (components.next(), components.next(), components.next())
        else {
            continue;
        };
        let Some(name) = file.to_str().filter(|n| LOCKS.contains(n)) else {
            continue;
        };
        if !entry.header().entry_type().is_file()
            || entry.size() > MAX_LOCK
            || locks.contains_key(name)
        {
            return Err(Error::other("invalid or duplicate npm lockfile"));
        }
        let mut bytes = Vec::new();
        entry.read_to_end(&mut bytes)?;
        locks.insert(name.to_owned(), bytes);
    }
    for name in LOCKS {
        if let Some(bytes) = locks.get(name) {
            return parse(bytes);
        }
    }
    Ok(vec![])
}

pub(super) fn headers(path: &Path, dest: &Path) -> io::Result<()> {
    let mut archive = tar::Archive::new(crate::source_reader(File::open(path)?)?);
    for entry in archive.entries()? {
        let mut entry = entry?;
        if !entry.header().entry_type().is_file() {
            continue;
        }
        let path = entry.path()?.into_owned();
        let mut parts = path.components();
        parts.next();
        let rel = parts.as_path();
        if !rel.components().all(|c| matches!(c, Component::Normal(_))) {
            continue;
        }
        if rel == Path::new("common.gypi")
            || (rel.extension().is_some_and(|e| e == "h" || e == "hpp")
                && [
                    "src",
                    "deps/uv/include",
                    "deps/v8/include",
                    "deps/openssl",
                    "deps/zlib",
                ]
                .iter()
                .any(|d| rel.starts_with(d)))
        {
            let target = dest.join(rel);
            fs::create_dir_all(super::parent(&target))?;
            entry.unpack(target)?;
        }
    }
    Ok(())
}
