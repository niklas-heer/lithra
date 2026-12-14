use super::{
    BTreeMap, BTreeSet, Error, Lock, Path, PathBuf, Pin, Store, System, atomic, checked, fs, io,
    parent, sandbox,
};
use crate::plan::{
    native::{ID, build::download, file_hash},
    validate_pin,
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::fs::File;

const BASE: &str = "https://dl-cdn.alpinelinux.org/alpine/v3.23/releases/x86_64/alpine-minirootfs-3.23.8-x86_64.tar.gz";
const BASE_HASH: &str = "sha256-VuKBAgXBel3/eM3XssKvTM3vFvGNdl1bsPUnQ4sTZnY=";
pub(super) const KERNEL: &str =
    "https://dl-cdn.alpinelinux.org/alpine/v3.23/main/x86_64/linux-virt-6.18.67-r0.apk";
pub(super) const KERNEL_HASH: &str = "sha256-EZruLFNTQPkFPNg1+AuvJiPdO2caOkqo+yI+20Wx1jc=";
const MIRROR: &str = "https://dl-cdn.alpinelinux.org/alpine/v3.23/";

pub(super) fn safe(s: &str) -> bool {
    s.starts_with(|c: char| c.is_ascii_alphanumeric())
        && s.bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"+_.-".contains(&c))
}

impl Pin {
    fn file(&self) -> String {
        format!("{}-{}.apk", self.name, self.version)
    }
}

impl Lock {
    pub(super) fn validate(&self, sys: &System) -> io::Result<()> {
        if self.format != 1
            || self.base != BASE_HASH
            || self.kernel != KERNEL_HASH
            || self.roots != sys.packages
        {
            return Err(Error::other("stale system lock. Run lithra os lock"));
        }
        let names: BTreeSet<_> = self.packages.iter().map(|p| &p.name).collect();
        if names.len() != self.packages.len() || !self.roots.iter().all(|root| names.contains(root))
        {
            return Err(Error::other("duplicate or missing locked package"));
        }
        for p in &self.packages {
            validate_pin(&p.url, &p.sha256).map_err(Error::other)?;
            if !safe(&p.name)
                || !safe(&p.version)
                || !["main", "community"]
                    .iter()
                    .any(|repo| p.url == format!("{MIRROR}{repo}/x86_64/{}", p.file()))
                || p.dependencies.iter().any(|d| !names.contains(d))
            {
                return Err(Error::other(format!("invalid pin for {}", p.name)));
            }
        }
        Ok(())
    }
}

#[derive(Deserialize)]
struct Candidate {
    name: String,
    version: String,
    #[serde(rename = "file-size")]
    bytes: u64,
    repositories: Vec<String>,
    #[serde(default)]
    depends: Vec<String>,
    #[serde(default)]
    provides: Vec<String>,
}

fn capability(s: &str) -> &str {
    s.split(['<', '>', '=', '~']).next().unwrap_or(s)
}

fn resolve(candidates: &[Candidate]) -> io::Result<Vec<Pin>> {
    let mut providers = BTreeMap::new();
    for pkg in candidates {
        for alias in &pkg.provides {
            providers.entry(capability(alias)).or_insert(&pkg.name);
        }
    }
    for pkg in candidates {
        providers.insert(pkg.name.as_str(), &pkg.name);
    }
    candidates
        .iter()
        .map(|pkg| {
            let repo = pkg
                .repositories
                .iter()
                .find(|r| r.starts_with(MIRROR))
                .ok_or_else(|| Error::other("missing Alpine repository"))?;
            let url = format!("{repo}/x86_64/{}-{}.apk", pkg.name, pkg.version);
            let dependencies = pkg
                .depends
                .iter()
                .filter_map(|dep| providers.get(capability(dep)).copied())
                .filter(|p| *p != &pkg.name)
                .cloned()
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect();
            Ok(Pin {
                name: pkg.name.clone(),
                version: pkg.version.clone(),
                bytes: pkg.bytes,
                url,
                sha256: String::new(),
                dependencies,
            })
        })
        .collect()
}

fn base(store: &Store, root: &Path) -> io::Result<()> {
    let archive = store.fetch(BASE, BASE_HASH)?;
    tar::Archive::new(flate2::read::GzDecoder::new(File::open(archive)?)).unpack(root)?;
    fs::write(root.join("etc/resolv.conf"), "")?;
    fs::create_dir_all(root.join("pkgs"))?;
    Ok(())
}

fn query(root: &Path, args: &[&str], packages: &[String]) -> io::Result<Vec<u8>> {
    let output = sandbox(root, true)
        .args([
            "--share-net",
            "--ro-bind",
            "/etc/resolv.conf",
            "/etc/resolv.conf",
            "/sbin/apk",
        ])
        .args(args)
        .args(packages)
        .output()?;
    if !output.status.success() {
        return Err(Error::other(
            String::from_utf8_lossy(&output.stderr).into_owned(),
        ));
    }
    Ok(output.stdout)
}

fn download_all(dir: &Path, pins: &mut [Pin]) -> io::Result<()> {
    for batch in pins.chunks_mut(8) {
        std::thread::scope(|scope| {
            let workers = batch
                .iter_mut()
                .map(|pin| {
                    scope.spawn(move || {
                        let path = dir.join(pin.file());
                        download(&pin.url, &File::create(&path)?)?;
                        if fs::metadata(&path)?.len() != pin.bytes {
                            return Err(Error::other("package length mismatch"));
                        }
                        pin.sha256 = format!("sha256-{}", STANDARD.encode(file_hash(&path)?));
                        Ok(())
                    })
                })
                .collect::<Vec<_>>();
            for worker in workers {
                worker
                    .join()
                    .map_err(|_| Error::other("download worker failed"))??;
            }
            Ok::<_, Error>(())
        })?;
    }
    Ok(())
}

impl Store {
    /// Search signed Alpine indexes for matching package names.
    ///
    /// # Errors
    /// Requires network access and a working sandbox.
    pub fn search_os(&self, term: &str) -> io::Result<String> {
        if self.offline || !safe(term) {
            return Err(Error::other(
                "search requires a package name and network access",
            ));
        }
        let tmp = tempfile::tempdir_in(&self.root)?;
        base(self, tmp.path())?;
        let output = query(tmp.path(), &["search", "-v"], &[format!("*{term}*")])?;
        Ok(String::from_utf8_lossy(&output).into_owned())
    }

    /// Resolve the signed Alpine indexes, verify every package, then publish the lock.
    ///
    /// # Errors
    /// Resolution, signature, download or filesystem errors leave the old lock intact.
    pub fn lock_os(&self, path: &Path, sys: &System) -> io::Result<Lock> {
        sys.validate()?;
        if self.offline {
            let lock = Lock::read(path, sys)?;
            self.fetch(BASE, BASE_HASH)?;
            self.fetch(KERNEL, KERNEL_HASH)?;
            for pin in &lock.packages {
                self.fetch(&pin.url, &pin.sha256)?;
            }
            return Ok(lock);
        }
        let dst = path.with_extension("lock");
        self.check_destination(&dst)?;
        if path == dst || !parent(path).is_dir() {
            return Err(Error::other("expected a Morrow file"));
        }
        if dst.try_exists()? && serde_json::from_slice::<Lock>(&fs::read(&dst)?).is_err() {
            return Err(Error::other(format!(
                "refusing to overwrite unrelated {}",
                dst.display()
            )));
        }
        let work = tempfile::tempdir_in(&self.root)?;
        let root = work.path();
        base(self, root)?;
        let data = query(
            root,
            &[
                "query",
                "--from",
                "repositories",
                "--recursive",
                "--fields",
                "name,version,file-size,depends,provides,repositories",
                "--format",
                "json",
            ],
            &sys.packages,
        )?;
        let mut lock = Lock {
            format: 1,
            base: BASE_HASH.into(),
            kernel: KERNEL_HASH.into(),
            roots: sys.packages.clone(),
            packages: resolve(&serde_json::from_slice::<Vec<Candidate>>(&data)?)?,
        };
        let dir = root.join("pkgs");
        eprintln!("Verifying {} package archives", lock.packages.len());
        download_all(&dir, &mut lock.packages)?;
        lock.validate(sys)?;
        checked(sandbox(root, true).args(["/bin/sh", "-ec", "apk verify /pkgs/*.apk >/dev/null"]))?;
        for p in &lock.packages {
            let dst = self
                .root
                .join("downloads")
                .join(ID.encode(Sha256::digest(&p.sha256)));
            fs::rename(dir.join(p.file()), dst)?;
        }
        self.fetch(KERNEL, KERNEL_HASH)?;
        atomic(&dst, &serde_json::to_vec_pretty(&lock)?)?;
        Ok(lock)
    }
}

pub(super) fn install(store: &Store, lock: &Lock, work: &Path) -> io::Result<PathBuf> {
    let root = work.join("root");
    base(store, &root)?;
    let dir = work.join("pkgs");
    fs::create_dir(&dir)?;
    for pin in &lock.packages {
        fs::hard_link(store.fetch(&pin.url, &pin.sha256)?, dir.join(pin.file()))?;
    }
    checked(sandbox(&root, true).arg("--ro-bind").arg(&dir).args([
        "/pkgs",
        "/bin/sh",
        "-ec",
        "apk add -q --initdb --usermode --repositories-file /dev/null --no-network --no-scripts --no-logfile /pkgs/*.apk >&2",
    ]))?;
    Ok(root)
}
