//! A project-local store. Publish complete entries and switch a link only after success.
use super::{Build, MAX_DEPTH, MAX_PACKAGES, Package, Plan};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD as ID};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    env::consts::{ARCH, OS},
    fs::{self, File},
    io::{self, Error, Write},
    os::unix::fs::symlink,
    path::{Path, PathBuf},
};
mod archive;
mod build;
use archive::checksum;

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
    let mut hash = HashWriter(Sha256::new());
    io::copy(&mut File::open(path)?, &mut hash)?;
    Ok(hash.0.finalize().into())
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

    fn validate(&self) -> io::Result<()> {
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
        plan.validate()?;
        let mut outputs = BTreeMap::new();
        for pkg in &plan.packages {
            let selection = plan.selection(&pkg.name);
            let plan_json = serde_json::to_vec_pretty(&selection)?;
            let inputs = pkg
                .dependencies
                .iter()
                .map(|d| {
                    outputs
                        .get(d)
                        .cloned()
                        .ok_or_else(|| Error::other("missing input"))
                })
                .collect::<io::Result<Vec<PathBuf>>>()?;
            let mut key = Sha256::new();
            key.update(format!("lithra-build-v1/{OS}/{ARCH}/"));
            key.update(&plan_json);
            for input in &inputs {
                key.update(fs::read(input.with_file_name("digest"))?);
            }
            let entry =
                self.root
                    .join("store")
                    .join(format!("{}-{}", ID.encode(key.finalize()), pkg.name));
            let out = entry.join("out");
            if entry.try_exists()? {
                self.verify(&out)?;
                eprintln!("  reuse  {}", pkg.name);
            } else {
                eprintln!("  build  {} {}", pkg.name, pkg.version);
                let work = tempfile::tempdir_in(&self.root)?;
                let stage = work.path().join("entry");
                fs::create_dir(&stage)?;
                let dest = stage.join("out");
                self.compile(&pkg.build, &inputs, work.path(), &dest, &out)
                    .map_err(|e| Error::other(format!("{}: {e}", pkg.name)))?;
                let meta = dest.join("share/lithra");
                fs::create_dir_all(&meta)?;
                fs::write(meta.join("plan.json"), plan_json)?;
                fs::write(stage.join("digest"), checksum(&dest)?)?;
                fs::rename(stage, &entry)?;
            }
            outputs.insert(&pkg.name, out);
        }
        outputs
            .remove(&plan.root)
            .ok_or_else(|| Error::other("missing root"))
    }

    fn verify(&self, out: &Path) -> io::Result<()> {
        if out.file_name() != Some("out".as_ref())
            || out.parent().and_then(Path::parent) != Some(self.root.join("store").as_path())
            || out.canonicalize()? != out
            || fs::read_to_string(out.with_file_name("digest"))? != checksum(out)?
        {
            return Err(Error::other(format!(
                "unmanaged or damaged output: {}",
                out.display()
            )));
        }
        Ok(())
    }

    // A user path can traverse an existing result symlink. Writing below
    // that link would silently invalidate an otherwise verified store entry.
    fn check_destination(&self, path: &Path) -> io::Result<()> {
        let dir = parent(path).canonicalize()?;
        if ["store", "downloads", "previous"]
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
        let tmp = tempfile::tempdir_in(parent(link))?;
        let new = tmp.path().join("current");
        symlink(out, &new)?;
        match fs::read_link(link) {
            Ok(current) => {
                self.verify(&current)?;
                if current == out {
                    return Ok(());
                }
                let state = tempfile::tempdir_in(&self.root)?;
                let old = state.path().join("previous");
                symlink(current, &old)?;
                fs::rename(old, self.previous(link)?)?;
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => {
                return Err(Error::other(format!(
                    "refusing to replace {}: {e}",
                    link.display()
                )));
            }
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
        self.verify(&out)?;
        self.switch(link, &out)?;
        Ok(out)
    }
}

fn parent(path: &Path) -> &Path {
    path.parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
}
