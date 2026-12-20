//! A project-local store. Publish complete entries and switch a link only after success.
use super::{Build, MAX_DEPTH, MAX_PACKAGES, Package, Plan};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD as ID};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    env::consts::{ARCH, OS},
    fs::{self, File},
    io::{self, Error, Read, Write},
    os::unix::fs::symlink,
    path::{Path, PathBuf},
};
mod archive;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
mod bootstrap;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
pub use bootstrap::BootstrapSource;
mod build;
mod history;
pub mod os;
#[cfg(target_os = "linux")]
mod prepare;
mod receipt;
mod sdk;
pub(in crate::plan) use archive::checksum;
use archive::verify_entries;
pub use receipt::Receipt;
use sdk::Sdk;

const FILE_HASH_BUF_LEN: usize = 64 * 1024;

struct HashWriter(Sha256);
impl Write for HashWriter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.update(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn file_hash(path: &Path) -> io::Result<[u8; 32]> {
    let mut file = File::open(path)?;
    let mut hash = Sha256::new();
    let mut buf = vec![0u8; FILE_HASH_BUF_LEN];
    loop {
        let read = file.read(&mut buf)?;
        if read == 0 {
            break;
        }
        let chunk = buf
            .get(..read)
            .ok_or_else(|| Error::other("invalid read size"))?;
        hash.update(chunk);
    }
    Ok(hash.finalize().into())
}

#[derive(Serialize)]
struct Selection<'a> {
    format: u32,
    root: &'a str,
    packages: Vec<&'a Package>,
}

impl Plan {
    fn selection<'a>(&'a self, root: &'a str) -> Selection<'a> {
        let mut names = BTreeSet::from([root]);
        let mut packages = Vec::new();
        for p in self.packages.iter().rev() {
            if names.contains(p.name.as_str()) {
                names.extend(p.dependencies.iter().map(String::as_str));
                packages.push(p);
            }
        }
        packages.reverse();
        Selection {
            format: self.format,
            root,
            packages,
        }
    }

    pub(super) fn validate(&self) -> io::Result<()> {
        if self.format != 1 || self.packages.is_empty() || self.packages.len() > MAX_PACKAGES {
            return Err(Error::other("invalid plan format or package count"));
        }
        let mut depths = BTreeMap::new();
        for pkg in &self.packages {
            pkg.validate().map_err(Error::other)?;
            let mut seen = BTreeSet::new();
            let mut depth = 1usize;
            for dep in &pkg.dependencies {
                let d: usize = *depths
                    .get(dep)
                    .ok_or_else(|| Error::other(format!("missing or out-of-order input {dep}")))?;
                depth = depth.max(d.saturating_add(1));
                if !seen.insert(dep) {
                    return Err(Error::other("duplicate input"));
                }
            }
            if depth > MAX_DEPTH || depths.insert(&pkg.name, depth).is_some() {
                return Err(Error::other("duplicate package or excessive graph depth"));
            }
        }
        if self.selection(&self.root).packages.len() != self.packages.len() {
            return Err(Error::other("plan contains unreachable packages"));
        }
        Ok(())
    }
}

struct PendingReuse<'a> {
    name: &'a str,
    out: PathBuf,
    digest: String,
}

/// A locked store. All paths refer to this local machine and toolchain.
pub struct Store {
    root: PathBuf,
    offline: bool,
    _lock: File,
}

impl Store {
    /// Open or initialize a store, waiting for other writers.
    ///
    /// # Errors
    /// Returns an error if the store cannot be created or locked.
    pub fn open(path: &Path, offline: bool) -> io::Result<Self> {
        fs::create_dir_all(path)?;
        let root = path.canonicalize()?;
        let lock = File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(root.join("lock"))?;
        lock.lock()?;
        for dir in ["downloads", "store", "previous"] {
            fs::create_dir_all(root.join(dir))?;
        }
        Ok(Self {
            root,
            offline,
            _lock: lock,
        })
    }

    /// Build or verify the closed plan without creating a result link.
    ///
    /// # Errors
    /// Fails for invalid plans, failed builds and damaged caches.
    pub fn realize(&self, plan: &Plan) -> io::Result<PathBuf> {
        let sdk = if plan.is_linux_image() {
            None
        } else {
            Sdk::open(&self.root)?
        };
        let mut outputs = self.outputs(plan, true, sdk.as_ref())?;
        outputs
            .remove(plan.root.as_str())
            .map(|(out, _)| out)
            .ok_or_else(|| Error::other("missing root"))
    }

    fn outputs<'a>(
        &self,
        plan: &'a Plan,
        build: bool,
        sdk: Option<&Sdk>,
    ) -> io::Result<BTreeMap<&'a str, (PathBuf, String)>> {
        plan.validate()?;
        let mut outputs: BTreeMap<&str, (PathBuf, String)> = BTreeMap::new();
        let mut pending: Vec<PendingReuse<'_>> = Vec::new();
        let store_dir = self.root.join("store");

        for pkg in &plan.packages {
            let selection = plan.selection(&pkg.name);
            let plan_json = serde_json::to_vec_pretty(&selection)?;
            let mut inputs = Vec::with_capacity(pkg.dependencies.len());
            let mut key = Sha256::new();
            key.update(format!("lithra-build-v1/{OS}/{ARCH}/"));
            if matches!(pkg.build, Build::Linux(_)) {
                key.update(include_bytes!("system/init"));
                if let Build::Linux(image) = &pkg.build
                    && image.source
                {
                    key.update(os::payload::key(&image.packages)?);
                }
            }
            if matches!(pkg.build, Build::Forge(_)) {
                super::forge::hash_builder(&mut key)?;
            }
            if let Some(sdk) = sdk {
                key.update(b"native-sdk-static-v2/");
                key.update(sdk.id());
            }
            key.update(&plan_json);
            for dep in &pkg.dependencies {
                let (input_out, input_digest) = outputs
                    .get(dep.as_str())
                    .ok_or_else(|| Error::other("missing input"))?;
                key.update(input_digest.as_bytes());
                inputs.push(input_out.clone());
            }
            let entry = store_dir.join(format!("{}-{}", ID.encode(key.finalize()), pkg.name));
            let out = entry.join("out");
            if entry.try_exists()? {
                if let Err(err) = self.check_entry_path(&out) {
                    Self::flush_pending(&mut pending)?;
                    return Err(err);
                }
                let digest = match fs::read_to_string(entry.join("digest")) {
                    Ok(digest) => digest,
                    Err(err) => {
                        Self::flush_pending(&mut pending)?;
                        return Err(err);
                    }
                };
                pending.push(PendingReuse {
                    name: &pkg.name,
                    out: out.clone(),
                    digest: digest.clone(),
                });
                outputs.insert(&pkg.name, (out, digest));
            } else {
                Self::flush_pending(&mut pending)?;
                if !build {
                    return Err(Error::other(format!("missing cached package {}", pkg.name)));
                }
                eprintln!("  build  {} {}", pkg.name, pkg.version);
                let work = tempfile::tempdir_in(&self.root)?;
                let stage = work.path().join("entry");
                fs::create_dir(&stage)?;
                let dest = stage.join("out");
                self.compile(&pkg.build, &inputs, work.path(), &dest, &out, sdk)
                    .map_err(|e| Error::other(format!("{}: {e}", pkg.name)))?;
                let meta = dest.join("share/lithra");
                fs::create_dir_all(&meta)?;
                fs::write(meta.join("plan.json"), plan_json)?;
                let digest = checksum(&dest)?;
                fs::write(stage.join("digest"), &digest)?;
                fs::rename(stage, &entry)?;
                outputs.insert(&pkg.name, (out, digest));
            }
        }
        Self::flush_pending(&mut pending)?;
        Ok(outputs)
    }

    fn flush_pending(pending: &mut Vec<PendingReuse<'_>>) -> io::Result<()> {
        if pending.is_empty() {
            return Ok(());
        }
        let batch = std::mem::take(pending);
        let refs: Vec<(&Path, &str)> = batch
            .iter()
            .map(|item| (item.out.as_path(), item.digest.as_str()))
            .collect();
        let results = verify_entries(&refs);
        for (item, result) in batch.into_iter().zip(results) {
            result?;
            eprintln!("  reuse  {}", item.name);
        }
        Ok(())
    }

    fn check_entry_path(&self, out: &Path) -> io::Result<()> {
        if out.file_name() != Some("out".as_ref())
            || out.parent().and_then(Path::parent) != Some(self.root.join("store").as_path())
            || out.canonicalize()? != out
        {
            return Err(Error::other(format!(
                "unmanaged or damaged output: {}",
                out.display()
            )));
        }
        Ok(())
    }

    fn verify(&self, out: &Path) -> io::Result<()> {
        self.check_entry_path(out)?;
        let digest = fs::read_to_string(out.with_file_name("digest"))?;
        verify_entries(&[(out, digest.as_str())])
            .into_iter()
            .next()
            .ok_or_else(|| Error::other("missing verification result"))?
    }

    fn verify_pair(&self, first: &Path, second: &Path) -> io::Result<()> {
        self.check_entry_path(first)?;
        let first_digest = fs::read_to_string(first.with_file_name("digest"))?;
        self.check_entry_path(second)?;
        let second_digest = fs::read_to_string(second.with_file_name("digest"))?;
        let mut results = verify_entries(&[
            (first, first_digest.as_str()),
            (second, second_digest.as_str()),
        ])
        .into_iter();
        results
            .next()
            .ok_or_else(|| Error::other("missing verification result"))??;
        results
            .next()
            .ok_or_else(|| Error::other("missing verification result"))??;
        Ok(())
    }

    // A user path can traverse an existing result symlink. Writing below
    // that link would silently invalidate an otherwise verified store entry.
    pub(in crate::plan) fn check_destination(&self, path: &Path) -> io::Result<()> {
        let dir = parent(path).canonicalize()?;
        if ["store", "downloads", "previous", "sdk"]
            .iter()
            .any(|name| dir.starts_with(self.root.join(name)))
        {
            return Err(Error::other("refusing to write inside the package store"));
        }
        Ok(())
    }

    /// Build or verify each package, then atomically activate the selected output.
    ///
    /// # Errors
    /// Fails for invalid plans, failed builds, damaged caches and unmanaged links.
    pub fn install(&self, plan: &Plan, link: &Path) -> io::Result<PathBuf> {
        self.check_destination(link)?;
        let out = self.realize(plan)?;
        self.switch(link, &out)?;
        Ok(out)
    }

    fn previous(&self, link: &Path) -> io::Result<PathBuf> {
        let path = parent(link).canonicalize()?.join(
            link.file_name()
                .ok_or_else(|| Error::other("expected a link name"))?,
        );
        Ok(self
            .root
            .join("previous")
            .join(ID.encode(Sha256::digest(path.as_os_str().as_encoded_bytes()))))
    }

    fn switch(&self, link: &Path, out: &Path) -> io::Result<()> {
        match fs::read_link(link) {
            Ok(current) if current == out => Ok(()),
            Ok(current) => {
                self.verify(&current)?;
                self.replace_verified(link, out, Some(&current))
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => self.replace_verified(link, out, None),
            Err(e) => Err(Error::other(format!(
                "refusing to replace {}: {e}",
                link.display()
            ))),
        }
    }

    fn replace_verified(&self, link: &Path, out: &Path, current: Option<&Path>) -> io::Result<()> {
        let tmp = tempfile::tempdir_in(parent(link))?;
        let new = tmp.path().join("current");
        symlink(out, &new)?;
        self.record(link, current, out)?;
        if let Some(current) = current {
            let state = tempfile::tempdir_in(&self.root)?;
            let old = state.path().join("previous");
            symlink(current, &old)?;
            fs::rename(old, self.previous(link)?)?;
        }
        fs::rename(new, link)
    }

    /// Switch to the preceding verified installation for this link.
    ///
    /// # Errors
    /// Returns an error for missing or damaged generations.
    pub fn rollback(&self, link: &Path) -> io::Result<PathBuf> {
        self.check_destination(link)?;
        let out = fs::read_link(self.previous(link)?)
            .map_err(|e| Error::other(format!("no previous installation: {e}")))?;
        match fs::read_link(link) {
            Ok(current) if current == out => {
                self.verify(&out)?;
            }
            Ok(current) => {
                self.verify_pair(&out, &current)?;
                self.replace_verified(link, &out, Some(&current))?;
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                self.verify(&out)?;
                self.replace_verified(link, &out, None)?;
            }
            Err(e) => {
                self.verify(&out)?;
                return Err(Error::other(format!(
                    "refusing to replace {}: {e}",
                    link.display()
                )));
            }
        }
        Ok(out)
    }
}

pub(in crate::plan) fn parent(path: &Path) -> &Path {
    path.parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
}

impl Store {
    // Bootstrap and guest payloads are normal verified entries. Never expose a
    // partial compiler or unpack an unverified local cache on a retry.
    pub(in crate::plan) fn component(
        &self,
        name: &str,
        key: &[u8],
        build: impl FnOnce(&Path, &Path) -> io::Result<()>,
    ) -> io::Result<PathBuf> {
        let entry = self
            .root
            .join("store")
            .join(format!("{}-{name}", blake3::hash(key).to_hex()));
        let out = entry.join("out");
        if entry.try_exists()? {
            self.verify(&out)?;
        } else {
            let tmp = tempfile::tempdir_in(&self.root)?;
            let stage = tmp.path().join("entry");
            let output = stage.join("out");
            fs::create_dir_all(&output)?;
            build(tmp.path(), &output)?;
            fs::write(stage.join("digest"), checksum(&output)?)?;
            fs::rename(stage, entry)?;
        }
        Ok(out)
    }
}
