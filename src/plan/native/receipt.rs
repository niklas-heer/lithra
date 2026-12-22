//! Portable native build records. A receipt is evidence, never authority to run code.
use super::{
    ARCH, BTreeMap, Build, Error, ID, OS, Path, PathBuf, Plan, Sdk, SdkMode, Sha256, Store,
    checksum, file_hash, fs, io,
};
use crate::Dev;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use sha2::Digest as _;

/// Resolved recipes, project tasks and independent hashes for every package.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Receipt {
    format: u32,
    os: String,
    arch: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sdk: Option<String>,
    plan: Plan,
    development: Option<Dev>,
    outputs: BTreeMap<String, String>,
}

impl Plan {
    fn native_only(&self) -> io::Result<()> {
        self.validate()?;
        if self
            .packages
            .iter()
            .any(|pkg| matches!(pkg.build, Build::Forge(_) | Build::Linux(_)))
        {
            return Err(Error::other(
                "expected native tools. Use lithra os receipt for systems",
            ));
        }
        Ok(())
    }
}

// outputs() has just verified every byte under the store lock. Legacy
// entries carry tar digests, so only those need a separate tree hash.
fn tree_hash(path: &Path, digest: String) -> io::Result<String> {
    if digest.starts_with("blake3-") {
        Ok(digest)
    } else {
        checksum(path)
    }
}

impl Store {
    /// Rebuild every native package in a new store with no binary substitutes.
    /// Keep successful builds at their original paths for packages with absolute prefixes.
    ///
    /// # Errors
    /// Requires a local toolchain and verified source archives for all packages.
    pub fn realize_from_source(&self, plan: &Plan) -> io::Result<PathBuf> {
        plan.native_only()?;
        let mut mode = Sdk::open(&self.root)?.map_or(SdkMode::HostTools, SdkMode::Local);
        if let Some(sdk) = mode.local() {
            sdk.verify()?;
        }
        let dir = tempfile::Builder::new()
            .prefix("from-source-")
            .tempdir_in(&self.root)?;
        let fresh = Self::open(dir.path(), true)?;
        for pkg in &plan.packages {
            if let Some((url, hash)) = pkg.build.archive() {
                let archive = self.fetch(url, hash)?;
                fresh.copy_source(&archive, hash)?;
                self.dependency_sources(pkg, &archive, true, Some(&fresh))?;
            }
        }
        let mut outputs = fresh.outputs_with_mode(plan, true, &mut mode, false)?;
        let (root, _) = outputs
            .remove(plan.root.as_str())
            .ok_or_else(|| Error::other("missing root output"))?;
        let _ = dir.keep();
        Ok(root)
    }

    fn copy_source(&self, source: &Path, hash: &str) -> io::Result<()> {
        fs::copy(
            source,
            self.root
                .join("downloads")
                .join(ID.encode(Sha256::digest(hash))),
        )?;
        Ok(())
    }

    /// Build or verify a native plan and record the complete dependency graph.
    ///
    /// # Errors
    /// Requires every pinned source archive and verified package output.
    pub fn receipt(&self, plan: Plan, development: Option<Dev>) -> io::Result<Receipt> {
        self.record_receipt(plan, development, true)
            .map(|(receipt, _)| receipt)
    }

    /// Export the same verified root used to produce the receipt under the store lock.
    ///
    /// # Errors
    /// Requires verified sources and outputs, and a new destination outside the store.
    pub fn export_with_receipt(&self, plan: Plan, dev: Dev, file: &Path) -> io::Result<Receipt> {
        self.check_destination(file)?;
        let (receipt, root) = self.record_receipt(plan, Some(dev), true)?;
        self.write_verified_archive(&receipt.plan, file, None, &root)?;
        Ok(receipt)
    }

    /// Verify a local project without invoking a builder or fetching missing inputs.
    ///
    /// # Errors
    /// Requires an offline store. A missing input returns `NotFound`.
    pub fn cached_receipt(&self, plan: Plan, development: Dev) -> io::Result<Receipt> {
        if !self.offline {
            return Err(Error::other("cached receipts require an offline store"));
        }
        self.record_receipt(plan, Some(development), false)
            .map(|(receipt, _)| receipt)
    }

    fn record_receipt(
        &self,
        plan: Plan,
        development: Option<Dev>,
        build: bool,
    ) -> io::Result<(Receipt, PathBuf)> {
        plan.native_only()?;
        let mut sdk_mode = match Sdk::open(&self.root)? {
            Some(tools) => {
                tools.verify()?;
                SdkMode::Local(tools)
            }
            None => SdkMode::HostTools,
        };
        for pkg in &plan.packages {
            if let Some((url, hash)) = pkg.build.archive() {
                let archive = if build {
                    self.fetch(url, hash)?
                } else {
                    self.check_source(&pkg.name, hash)?
                };
                self.dependency_sources(pkg, &archive, build, None)?;
            }
        }
        let sdk_id = sdk_mode.id().map(str::to_owned);
        let realized = self.outputs_with_mode(&plan, build, &mut sdk_mode, false)?;
        let root = realized
            .get(plan.root.as_str())
            .ok_or_else(|| Error::other("missing root output"))?
            .0
            .clone();
        let outputs = realized
            .into_iter()
            .map(|(name, (path, digest))| Ok((name.to_owned(), tree_hash(&path, digest)?)))
            .collect::<io::Result<_>>()?;
        Ok((
            Receipt {
                format: 1,
                os: OS.into(),
                arch: ARCH.into(),
                sdk: sdk_id,
                plan,
                development,
                outputs,
            },
            root,
        ))
    }
}

impl Receipt {
    /// Bind an evaluated project, including its tasks, to this record.
    ///
    /// # Errors
    /// Rejects any change in the evaluated configuration or recipes.
    pub fn verify_dev(&self, store: &Store, dev: &Dev, plan: &Plan) -> io::Result<PathBuf> {
        if self.development.as_ref() != Some(dev) || self.plan != *plan {
            return Err(Error::other(
                "development configuration differs from receipt",
            ));
        }
        self.check(store, false, false)
    }

    /// Check cached archives and output trees without running any recipes.
    /// With explicit rebuild permission, compile trusted inputs in a fresh offline store.
    ///
    /// # Errors
    /// Refuses missing inputs, changed hashes, incompatible targets or incomplete graphs.
    pub fn verify(&self, store: &Store, rebuild: bool) -> io::Result<()> {
        self.check(store, rebuild, true).map(drop)
    }

    fn check(&self, store: &Store, rebuild: bool, verify_sdk: bool) -> io::Result<PathBuf> {
        if self.format != 1 || self.os != OS || self.arch != ARCH {
            return Err(Error::other("unsupported receipt format or platform"));
        }
        self.plan.native_only()?;
        let mut sdk_mode = if verify_sdk || rebuild {
            Sdk::open(&store.root)?.map_or(SdkMode::HostTools, SdkMode::Local)
        } else {
            SdkMode::resolve(store)?
        };
        if sdk_mode.id() != self.sdk.as_deref() {
            return Err(Error::other("native SDK differs from receipt"));
        }
        if verify_sdk && let Some(tools) = sdk_mode.local() {
            tools.verify()?;
        }
        if self.outputs.len() != self.plan.packages.len() {
            return Err(Error::other("incomplete receipt"));
        }
        let temp = rebuild
            .then(|| tempfile::tempdir_in(&store.root))
            .transpose()?;
        let fresh = temp
            .as_ref()
            .map(|t| Store::open(t.path(), true))
            .transpose()?;
        for pkg in &self.plan.packages {
            if !self.outputs.contains_key(&pkg.name) {
                return Err(Error::other(format!(
                    "missing receipt entry for {}",
                    pkg.name
                )));
            }
            if let Some((_, hash)) = pkg.build.archive() {
                let archive = store.check_source(&pkg.name, hash)?;
                if let Some(target) = &fresh {
                    target.copy_source(&archive, hash)?;
                }
                store.dependency_sources(pkg, &archive, false, fresh.as_ref())?;
            }
        }
        let mut realized = fresh.as_ref().unwrap_or(store).outputs_with_mode(
            &self.plan,
            rebuild,
            &mut sdk_mode,
            false,
        )?;
        let mut root = None;
        for pkg in &self.plan.packages {
            let name = &pkg.name;
            let (out, digest) = realized
                .remove(name.as_str())
                .ok_or_else(|| Error::other(format!("missing output for {name}")))?;
            if self.outputs.get(name) != Some(&tree_hash(&out, digest)?) {
                return Err(Error::other(format!("receipt mismatch for {name}")));
            }
            if *name == self.plan.root {
                root = Some(out);
            }
        }
        root.ok_or_else(|| Error::other("missing receipt root"))
    }
}

impl Store {
    /// Describe a verified OS generation even when its recipe no longer exists.
    ///
    /// # Errors
    /// Requires a valid boot profile and, when requested, all pinned downloads.
    pub fn system_receipt(
        &self,
        link: &Path,
        number: Option<usize>,
        sources: bool,
    ) -> io::Result<serde_json::Value> {
        use super::os::{Lock, System};
        let out = self.generation(link, number)?;
        let system: System = serde_json::from_slice(&fs::read(out.join("system.json"))?)?;
        let lock: Lock = serde_json::from_slice(&fs::read(out.join("system.lock"))?)?;
        let key = out
            .parent()
            .and_then(Path::file_name)
            .and_then(|n| n.to_str())
            .and_then(|n| n.strip_suffix("-os"))
            .ok_or_else(|| Error::other("expected a system generation"))?;
        if sources {
            for pin in &lock.packages {
                self.check_source(&pin.name, &pin.sha256)?;
            }
        }
        let mut files = BTreeMap::new();
        for name in ["vmlinuz", "initramfs.gz"] {
            files.insert(
                name,
                format!("sha256-{}", STANDARD.encode(file_hash(&out.join(name))?)),
            );
        }
        Ok(serde_json::json!({
            "format": 1,
            "system_key": key,
            "system": system,
            "lock": lock,
            "files": files,
        }))
    }

    fn dependency_sources(
        &self,
        pkg: &super::Package,
        archive: &Path,
        fetch: bool,
        target: Option<&Self>,
    ) -> io::Result<()> {
        let check = |name: &str, url: &str, hash: &str| -> io::Result<()> {
            let path = if fetch {
                self.fetch(url, hash)?
            } else {
                self.check_source(name, hash)?
            };
            if let Some(fresh) = target {
                fresh.copy_source(&path, hash)?;
            }
            Ok(())
        };
        if let Build::Go(module) = &pkg.build {
            for (path, hash) in &module.proxy {
                check(path, &crate::plan::Module::proxy_url(path), hash)?;
            }
        } else if pkg.uses_npm() {
            let pins = match pkg.catalog_lock().map_err(Error::other)? {
                Some(lock) => super::npm::parse(lock)?,
                None => super::npm::from_archive(archive)?,
            };
            for pin in pins {
                check(&pin.name, &pin.url, &pin.hash)?;
            }
        }
        Ok(())
    }

    fn check_source(&self, name: &str, hash: &str) -> io::Result<PathBuf> {
        let key = ID.encode(Sha256::digest(hash));
        let archive = self.root.join("downloads").join(key);
        let actual = super::archive_hash(&archive, hash)
            .map_err(|e| Error::new(e.kind(), format!("{name} source: {e}")))?;
        if actual != hash {
            return Err(Error::other(format!("{name} source hash mismatch")));
        }
        Ok(archive)
    }
}
