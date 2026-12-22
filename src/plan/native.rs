//! A project-local store. Publish complete entries and switch a link only after success.
use super::{Build, MAX_DEPTH, MAX_PACKAGES, Package, Plan};
use base64::{
    Engine as _,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD as ID},
};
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
pub mod cache;
mod history;
mod npm;
pub mod os;
#[cfg(target_os = "linux")]
mod prepare;
mod receipt;
mod sdk;
pub(in crate::plan) use archive::checksum;
use archive::verify_entries;
pub use receipt::Receipt;
use sdk::{Sdk, SdkMode};

const FILE_HASH_BUF_LEN: usize = 64 * 1024;
const MAX_PULL_WORKERS: usize = 4;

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

fn archive_hash(path: &Path, expected: &str) -> io::Result<String> {
    if expected.starts_with("sha512-") {
        Ok(format!(
            "sha512-{}",
            STANDARD.encode(file_digest::<sha2::Sha512>(path)?)
        ))
    } else {
        Ok(format!("sha256-{}", STANDARD.encode(file_hash(path)?)))
    }
}

fn file_hash(path: &Path) -> io::Result<[u8; 32]> {
    Ok(file_digest::<Sha256>(path)?.into())
}

fn file_digest<D: Digest>(path: &Path) -> io::Result<sha2::digest::Output<D>> {
    let mut file = File::open(path)?;
    let mut hash = D::new();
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
    Ok(hash.finalize())
}

#[derive(Serialize)]
struct Selection<'a> {
    format: u32,
    root: &'a str,
    packages: Vec<&'a Package>,
}

impl Plan {
    fn selection<'a>(&'a self, root: &'a str) -> Selection<'a> {
        // A shared dependency can appear earlier in the enclosing project.
        // Recreate the package's own traversal so a cache published from a
        // large project also serves a standalone build. Validation bounds depth.
        fn collect<'a>(
            plan: &'a Plan,
            name: &'a str,
            seen: &mut BTreeSet<&'a str>,
            packages: &mut Vec<&'a Package>,
        ) {
            if seen.insert(name)
                && let Some(pkg) = plan.packages.iter().find(|p| p.name == name)
            {
                for dep in &pkg.dependencies {
                    collect(plan, dep, seen, packages);
                }
                packages.push(pkg);
            }
        }
        let mut packages = Vec::new();
        collect(self, root, &mut BTreeSet::new(), &mut packages);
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

struct WaveMiss<'a> {
    index: usize,
    pkg: &'a Package,
    plan: &'a Plan,
    key: String,
    entry: PathBuf,
    out: PathBuf,
    plan_json: Vec<u8>,
    inputs: Vec<PathBuf>,
}

impl Selection<'_> {
    fn node_commands(&self) -> impl Iterator<Item = &str> {
        self.packages.iter().filter_map(|p| match &p.build {
            Build::Node(script) => Some(script.binary.as_str()),
            _ => None,
        })
    }
}

fn store_key(
    pkg: &Package,
    selection: &Selection<'_>,
    sdk_id: Option<&str>,
    plan_json: &[u8],
    dep_digests: &[&str],
) -> io::Result<String> {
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
    if let Some(sdk_id) = sdk_id {
        key.update(b"native-sdk-static-v2/");
        key.update(sdk_id);
    }
    if matches!(pkg.build, Build::Toolkit) && selection.node_commands().next().is_some() {
        key.update(b"shared-node-v1/");
    }
    if pkg.uses_npm() {
        key.update(b"npm-ci-v1/");
        key.update(include_bytes!("native/npm.cjs"));
    }
    key.update(plan_json);
    for digest in dep_digests {
        key.update(digest.as_bytes());
    }
    Ok(format!("{}-{}", ID.encode(key.finalize()), pkg.name))
}

type PullSlot = std::sync::OnceLock<io::Result<Option<(PathBuf, String)>>>;

fn pull_wave_parallel(
    store_root: &Path,
    offline: bool,
    caches: &[cache::CacheSource],
    sdk_id: Option<&str>,
    misses: &[WaveMiss<'_>],
) -> io::Result<Vec<Option<(PathBuf, String)>>> {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let count = misses.len();
    if count == 0 {
        return Ok(Vec::new());
    }
    let run_one = |miss: &WaveMiss<'_>| -> io::Result<Option<(PathBuf, String)>> {
        let req = cache::PullRequest {
            key: &miss.key,
            pkg: miss.pkg,
            sdk_id,
            plan_json: &miss.plan_json,
        };
        cache::try_pull_package(store_root, offline, caches, &req)
    };
    let workers = std::thread::available_parallelism()
        .map_or(1, usize::from)
        .min(MAX_PULL_WORKERS)
        .min(count);
    if workers <= 1 {
        return misses.iter().map(run_one).collect();
    }
    let next = AtomicUsize::new(0);
    let slots: Vec<PullSlot> = (0..count).map(|_| PullSlot::new()).collect();
    let worker = || loop {
        let idx = next.fetch_add(1, Ordering::Relaxed);
        let Some(miss) = misses.get(idx) else {
            break;
        };
        if let Some(slot) = slots.get(idx) {
            let _ = slot.set(run_one(miss));
        }
    };
    std::thread::scope(|scope| {
        for _ in 1..workers {
            if std::thread::Builder::new()
                .spawn_scoped(scope, worker)
                .is_err()
            {
                break;
            }
        }
        worker();
    });
    slots
        .into_iter()
        .map(|slot| {
            slot.into_inner()
                .ok_or_else(|| Error::other("cache pull worker failed"))?
        })
        .collect()
}

struct WaveState<'a> {
    outputs: BTreeMap<&'a str, (PathBuf, String)>,
    pending: Vec<PendingReuse<'a>>,
    done: Vec<bool>,
    completed: usize,
}

impl<'a> WaveState<'a> {
    fn new(len: usize) -> Self {
        Self {
            outputs: BTreeMap::new(),
            pending: Vec::new(),
            done: vec![false; len],
            completed: 0,
        }
    }

    fn mark_done(&mut self, index: usize, name: &'a str, out: PathBuf, digest: String) {
        self.outputs.insert(name, (out, digest));
        if let Some(slot) = self.done.get_mut(index) {
            *slot = true;
        }
        self.completed = self.completed.saturating_add(1);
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
        let mut sdk_mode = if plan.is_linux_image() {
            SdkMode::HostTools
        } else {
            SdkMode::resolve(self)?
        };
        let mut outputs = self.outputs_with_mode(plan, true, &mut sdk_mode, true)?;
        outputs
            .remove(plan.root.as_str())
            .map(|(out, _)| out)
            .ok_or_else(|| Error::other("missing root"))
    }

    fn collect_ready_wave<'a>(
        &self,
        plan: &'a Plan,
        sdk_id: Option<&str>,
        state: &mut WaveState<'a>,
        mut reused: Option<&mut Vec<String>>,
    ) -> io::Result<(bool, Vec<WaveMiss<'a>>)> {
        let store_dir = self.root.join("store");
        let mut progressed = false;
        let mut misses = Vec::new();
        for (index, pkg) in plan.packages.iter().enumerate() {
            if state.done.get(index).copied().unwrap_or(true) {
                continue;
            }
            if !pkg
                .dependencies
                .iter()
                .all(|dep| state.outputs.contains_key(dep.as_str()))
            {
                continue;
            }
            let selection = plan.selection(&pkg.name);
            let plan_json = serde_json::to_vec_pretty(&selection)?;
            let mut inputs = Vec::with_capacity(pkg.dependencies.len());
            let mut dep_digests = Vec::with_capacity(pkg.dependencies.len());
            for dep in &pkg.dependencies {
                let (input_out, input_digest) = state
                    .outputs
                    .get(dep.as_str())
                    .ok_or_else(|| Error::other("missing input"))?;
                inputs.push(input_out.clone());
                dep_digests.push(input_digest.as_str());
            }
            let key = store_key(pkg, &selection, sdk_id, &plan_json, &dep_digests)?;
            let entry = store_dir.join(&key);
            let out = entry.join("out");
            if entry.try_exists()? {
                if let Err(err) = self.check_entry_path(&out) {
                    Self::flush_pending(&mut state.pending)?;
                    return Err(err);
                }
                let digest = match fs::read_to_string(entry.join("digest")) {
                    Ok(digest) => digest,
                    Err(err) => {
                        Self::flush_pending(&mut state.pending)?;
                        return Err(err);
                    }
                };
                state.pending.push(PendingReuse {
                    name: &pkg.name,
                    out: out.clone(),
                    digest: digest.clone(),
                });
                if let Some(names) = reused.as_deref_mut() {
                    names.push(pkg.name.clone());
                }
                state.mark_done(index, &pkg.name, out, digest);
                progressed = true;
            } else {
                misses.push(WaveMiss {
                    index,
                    pkg,
                    plan,
                    key,
                    entry,
                    out,
                    plan_json,
                    inputs,
                });
            }
        }
        Ok((progressed, misses))
    }

    fn build_single_miss(
        &self,
        miss: &WaveMiss<'_>,
        sdk_mode: &mut SdkMode,
        effective_cache: &mut Option<cache::EffectiveCache>,
    ) -> io::Result<String> {
        if !matches!(
            miss.pkg.build,
            Build::Toolkit | Build::Linux(_) | Build::Forge(_)
        ) && let SdkMode::IdentityOnly(sdk_id) = sdk_mode
        {
            let sdk_id = sdk_id.clone();
            let effective = if let Some(cfg) = effective_cache.as_ref() {
                cfg
            } else {
                let loaded = cache::load_effective_cache(&self.root)?;
                effective_cache.insert(loaded)
            };
            if effective.auto_fetch_sdk && !effective.caches.is_empty() {
                eprintln!("  sdk    {sdk_id}");
                let sdk_dest = self.root.join("sdk");
                cache::pull_sdk_from_caches(
                    &self.root,
                    self.offline,
                    &effective.caches,
                    Some(&sdk_id),
                    &sdk_dest,
                )?;
                *sdk_mode = SdkMode::Local(Sdk::open_at(&sdk_dest)?);
            } else {
                return Err(Error::other(format!(
                    "package {} is not in the local store or configured binary caches, and no local native SDK is installed (run 'lithra cache pull-sdk', enable auto_fetch_sdk, set LITHRA_SDK, or use LITHRA_HOST_TOOLS=1)",
                    miss.pkg.name
                )));
            }
        }
        eprintln!("  build  {} {}", miss.pkg.name, miss.pkg.version);
        let work = tempfile::tempdir_in(&self.root)?;
        let stage = work.path().join("entry");
        fs::create_dir(&stage)?;
        let dest = stage.join("out");
        self.compile(miss, work.path(), &dest, &miss.out, sdk_mode.local())
            .map_err(|e| Error::other(format!("{}: {e}", miss.pkg.name)))?;
        let meta = dest.join("share/lithra");
        fs::create_dir_all(&meta)?;
        fs::write(meta.join("plan.json"), &miss.plan_json)?;
        let digest = checksum(&dest)?;
        fs::write(stage.join("digest"), &digest)?;
        fs::rename(stage, &miss.entry)?;
        Ok(digest)
    }

    fn outputs_with_mode<'a>(
        &self,
        plan: &'a Plan,
        build: bool,
        sdk_mode: &mut SdkMode,
        allow_cache_pull: bool,
    ) -> io::Result<BTreeMap<&'a str, (PathBuf, String)>> {
        plan.validate()?;
        let mut state = WaveState::new(plan.packages.len());
        let mut effective_cache: Option<cache::EffectiveCache> = None;

        while state.completed < plan.packages.len() {
            let (mut progressed, wave_misses) =
                self.collect_ready_wave(plan, sdk_mode.id(), &mut state, None)?;
            if !wave_misses.is_empty() {
                Self::flush_pending(&mut state.pending)?;
                if !build {
                    let first = wave_misses
                        .first()
                        .ok_or_else(|| Error::other("missing package"))?;
                    return Err(Error::new(
                        io::ErrorKind::NotFound,
                        format!("missing cached package {}", first.pkg.name),
                    ));
                }
                let mut still_missing = Vec::new();
                if allow_cache_pull {
                    let effective = if let Some(cfg) = effective_cache.as_ref() {
                        cfg
                    } else {
                        let loaded = cache::load_effective_cache(&self.root)?;
                        effective_cache.insert(loaded)
                    };
                    if effective.caches.is_empty() {
                        still_missing = wave_misses;
                    } else {
                        let pulled = pull_wave_parallel(
                            &self.root,
                            self.offline,
                            &effective.caches,
                            sdk_mode.id(),
                            &wave_misses,
                        )?;
                        for (miss, outcome) in wave_misses.into_iter().zip(pulled) {
                            if let Some((out, digest)) = outcome {
                                eprintln!("  pull   {}", miss.pkg.name);
                                state.mark_done(miss.index, &miss.pkg.name, out, digest);
                                progressed = true;
                            } else {
                                still_missing.push(miss);
                            }
                        }
                    }
                } else {
                    still_missing = wave_misses;
                }
                for miss in still_missing {
                    let digest = self.build_single_miss(&miss, sdk_mode, &mut effective_cache)?;
                    state.mark_done(miss.index, &miss.pkg.name, miss.out, digest);
                    progressed = true;
                }
            }
            if !progressed {
                return Err(Error::other("plan dependencies could not be resolved"));
            }
        }
        Self::flush_pending(&mut state.pending)?;
        Ok(state.outputs)
    }

    fn pull_plan_entries(
        &self,
        plan: &Plan,
        sdk_id: Option<&str>,
        caches: &[cache::CacheSource],
    ) -> io::Result<(Vec<String>, Vec<String>, Vec<String>)> {
        plan.validate()?;
        let mut state = WaveState::new(plan.packages.len());
        let mut pulled_names = Vec::new();
        let mut reused_names = Vec::new();
        let mut assembled_names = Vec::new();

        while state.completed < plan.packages.len() {
            let (mut progressed, wave_misses) =
                self.collect_ready_wave(plan, sdk_id, &mut state, Some(&mut reused_names))?;
            if !wave_misses.is_empty() {
                Self::flush_pending(&mut state.pending)?;
                let results =
                    pull_wave_parallel(&self.root, self.offline, caches, sdk_id, &wave_misses)?;
                for (miss, outcome) in wave_misses.into_iter().zip(results) {
                    if let Some((out, digest)) = outcome {
                        eprintln!("  pull   {}", miss.pkg.name);
                        pulled_names.push(miss.pkg.name.clone());
                        state.mark_done(miss.index, &miss.pkg.name, out, digest);
                        progressed = true;
                    } else if matches!(miss.pkg.build, Build::Toolkit) {
                        let mut host = SdkMode::HostTools;
                        let mut no_cache = None;
                        let digest = self.build_single_miss(&miss, &mut host, &mut no_cache)?;
                        assembled_names.push(miss.pkg.name.clone());
                        state.mark_done(miss.index, &miss.pkg.name, miss.out, digest);
                        progressed = true;
                    } else {
                        return Err(Error::other(format!(
                            "missing prebuilt package {} in configured binary caches",
                            miss.pkg.name
                        )));
                    }
                }
            }
            if !progressed {
                return Err(Error::other("plan dependencies could not be resolved"));
            }
        }
        Self::flush_pending(&mut state.pending)?;
        Ok((pulled_names, reused_names, assembled_names))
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
        if ["store", "downloads", "previous", "sdk", "cache-meta"]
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
