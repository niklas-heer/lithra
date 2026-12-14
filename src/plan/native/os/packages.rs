use super::{
    BTreeMap, BTreeSet, Error, Lock, Path, PathBuf, Pin, Store, System, atomic, checked, fs, io,
    parent, sandbox,
};
use crate::plan::{deb, validate_pin};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use lzma_rust2::XzReader;
use std::{fs::File, io::Read};

// The index digest comes from the signed trixie InRelease dated 2026-11-21.
const INDEX: &str = "https://snapshot.debian.org/archive/debian/20261124T000000Z/dists/trixie/main/binary-amd64/Packages.xz";
const INDEX_HASH: &str = "sha256-vj19lqBA7aBQXBgIzMxn8YO7wF3/CELFD4jmw5ZVdBI=";
const BASE: &str =
    "https://deb.debian.org/debian/pool/main/b/busybox/busybox-static_1.37.0-6+b9_amd64.deb";
const BASE_HASH: &str = "sha256-WYo/2Sva/DTNgRlrKVKtNukQ5HpOzxYvjOXo4mJZjlM=";
pub(super) const KERNEL: &str = "https://deb.debian.org/debian/pool/main/l/linux-signed-amd64/linux-image-6.12.117+deb13-cloud-amd64_6.12.117-1_amd64.deb";
pub(super) const KERNEL_HASH: &str = "sha256-6Yk+UpXQVJuIUmEfEqS4tfbMS4Eo3MIIa5hHeTuQSrc=";
const MIRROR: &str = "https://deb.debian.org/debian/";

pub(super) fn safe(s: &str) -> bool {
    s.starts_with(|c: char| c.is_ascii_alphanumeric())
        && s.bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"+.-".contains(&c))
}

impl Lock {
    pub(super) fn validate(&self, sys: &System) -> io::Result<()> {
        if self.format != 2
            || self.base != BASE_HASH
            || self.kernel != KERNEL_HASH
            || self.roots != sys.packages
        {
            return Err(Error::other("stale system lock. Run lithra os lock"));
        }
        let names: BTreeSet<_> = self.packages.iter().map(|p| &p.name).collect();
        if names.len() != self.packages.len()
            || !self.packages.iter().any(|pin| pin.name == "dash")
            || !self.roots.iter().all(|root| names.contains(root))
        {
            return Err(Error::other("duplicate or missing locked package"));
        }
        for p in &self.packages {
            validate_pin(&p.url, &p.sha256).map_err(Error::other)?;
            if !safe(&p.name)
                || p.version.is_empty()
                || !p.url.starts_with(&format!("{MIRROR}pool/main/"))
                || p.url.contains("/../")
                || Path::new(&p.url).extension().is_none_or(|ext| ext != "deb")
                || p.dependencies.iter().any(|d| !names.contains(d))
            {
                return Err(Error::other(format!("invalid pin for {}", p.name)));
            }
        }
        Ok(())
    }
}

fn field<'a>(record: &'a str, key: &str) -> &'a str {
    record
        .lines()
        .find_map(|line| line.strip_prefix(key))
        .unwrap_or_default()
}

fn package(s: &str) -> &str {
    s.trim().split([' ', ':']).next().unwrap_or_default()
}

fn digest(s: &str) -> io::Result<String> {
    let mut sha = [0; 32];
    if s.len() != 64 {
        return Err(Error::other("invalid index hash"));
    }
    for (byte, pair) in sha.iter_mut().zip(s.as_bytes().chunks_exact(2)) {
        *byte = u8::from_str_radix(str::from_utf8(pair).map_err(Error::other)?, 16)
            .map_err(Error::other)?;
    }
    Ok(format!("sha256-{}", STANDARD.encode(sha)))
}

fn matches_version(version: &str, clause: &str) -> bool {
    use debversion::Version;
    let Some((_, rest)) = clause.split_once('(') else {
        return true;
    };
    let Some((op, required)) = rest.trim_end_matches(')').split_once(' ') else {
        return false;
    };
    let (Ok(actual), Ok(want)) = (version.parse::<Version>(), required.parse::<Version>()) else {
        return false;
    };
    match op {
        "=" => actual == want,
        ">=" => actual >= want,
        "<=" => actual <= want,
        ">>" => actual > want,
        "<<" => actual < want,
        _ => false,
    }
}

fn resolve(index: &str, roots: &[String]) -> io::Result<Vec<Pin>> {
    let mut records = BTreeMap::new();
    let mut providers: BTreeMap<_, Vec<_>> = BTreeMap::new();
    for record in index.split("\n\n") {
        let name = field(record, "Package: ");
        if !name.is_empty() {
            records.insert(name, record);
            for alias in field(record, "Provides: ")
                .split(',')
                .filter(|a| !a.is_empty())
            {
                let version = alias
                    .split_once("(= ")
                    .map_or("", |(_, v)| v.trim_end_matches(')'));
                providers
                    .entry(package(alias))
                    .or_default()
                    .push((name, version));
            }
        }
    }
    let mut selected = BTreeMap::new();
    let mut queue = roots.iter().map(String::as_str).collect::<Vec<_>>();
    while let Some(name) = queue.pop() {
        if selected.contains_key(name) {
            continue;
        }
        let record = *records
            .get(name)
            .ok_or_else(|| Error::other(format!("unknown package {name}")))?;
        let mut deps = BTreeSet::new();
        for key in ["Pre-Depends: ", "Depends: "] {
            for clause in field(record, key).split(',').filter(|s| !s.is_empty()) {
                let dep = clause
                    .split('|')
                    .map(str::trim)
                    .find_map(|alt| {
                        let candidate = package(alt);
                        if let Some((&n, record)) = records.get_key_value(candidate)
                            && matches_version(field(record, "Version: "), alt)
                        {
                            return Some(n);
                        }
                        providers
                            .get(candidate)?
                            .iter()
                            .find_map(|&(n, v)| matches_version(v, alt).then_some(n))
                    })
                    .ok_or_else(|| Error::other(format!("{name} needs {clause}")))?;
                if dep != name && deps.insert(dep) {
                    queue.push(dep);
                }
            }
        }
        selected.insert(
            name,
            Pin {
                name: name.into(),
                version: field(record, "Version: ").into(),
                url: format!("{MIRROR}{}", field(record, "Filename: ")),
                bytes: field(record, "Size: ").parse().map_err(Error::other)?,
                sha256: digest(field(record, "SHA256: "))?,
                dependencies: deps.into_iter().map(String::from).collect(),
            },
        );
    }
    Ok(selected.into_values().collect())
}

impl Store {
    fn index(&self) -> io::Result<String> {
        let mut text = String::new();
        XzReader::new(File::open(self.fetch(INDEX, INDEX_HASH)?)?, false)
            .read_to_string(&mut text)?;
        Ok(text)
    }

    /// Find names in the pinned package index.
    ///
    /// # Errors
    /// Requires a valid term and a readable or downloadable index.
    pub fn search_os(&self, term: &str) -> io::Result<String> {
        if !safe(term) {
            return Err(Error::other("expected a package name"));
        }
        let mut out = String::new();
        for record in self.index()?.split("\n\n") {
            let name = field(record, "Package: ");
            if name.contains(term) {
                use std::fmt::Write as _;
                writeln!(out, "{name} {}", field(record, "Version: ")).map_err(Error::other)?;
            }
        }
        Ok(out)
    }

    fn fetch_all(&self, lock: &Lock) -> io::Result<()> {
        self.fetch(BASE, BASE_HASH)?;
        self.fetch(KERNEL, KERNEL_HASH)?;
        for batch in lock.packages.chunks(8) {
            std::thread::scope(|scope| {
                let workers = batch
                    .iter()
                    .map(|p| scope.spawn(|| self.fetch(&p.url, &p.sha256)))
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

    /// Resolve the pinned index and verify every archive before publishing.
    ///
    /// # Errors
    /// Resolution, download or filesystem errors leave the old lock intact.
    pub fn lock_os(&self, path: &Path, sys: &System) -> io::Result<Lock> {
        sys.validate()?;
        if self.offline {
            let lock = Lock::read(path, sys)?;
            self.fetch_all(&lock)?;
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
        // The standalone BusyBox shell gives applets precedence over PATH. Use
        // dash so user commands see the exact binaries selected by the lock.
        let mut roots = sys.packages.clone();
        roots.push("dash".into());
        let lock = Lock {
            format: 2,
            base: BASE_HASH.into(),
            kernel: KERNEL_HASH.into(),
            roots: sys.packages.clone(),
            packages: resolve(&self.index()?, &roots)?,
        };
        lock.validate(sys)?;
        eprintln!("Verifying {} package archives", lock.packages.len());
        self.fetch_all(&lock)?;
        atomic(&dst, &serde_json::to_vec_pretty(&lock)?)?;
        Ok(lock)
    }
}

pub(super) fn install(store: &Store, lock: &Lock, work: &Path) -> io::Result<PathBuf> {
    let root = work.join("root");
    fs::create_dir(&root)?;
    let shell = store.fetch(BASE, BASE_HASH)?;
    deb::data(File::open(shell)?)?.unpack(&root)?;
    let dir = work.join("pkgs");
    fs::create_dir(&dir)?;
    for pin in &lock.packages {
        fs::hard_link(
            store.fetch(&pin.url, &pin.sha256)?,
            dir.join(format!("{}.deb", pin.name)),
        )?;
    }
    checked(sandbox(&root, true).arg("--ro-bind").arg(&dir).args([
        "/pkgs",
        "/usr/bin/busybox",
        "sh",
        "-ec",
        include_str!("assemble"),
    ]))?;
    Ok(root)
}

#[cfg(test)]
mod tests {
    use super::resolve;

    fn package(name: &str, extra: &str) -> String {
        format!(
            "Package: {name}\nVersion: 1.0\nSHA256: {}\nSize: 1\nFilename: pool/main/p/{name}.deb\n{extra}\n\n",
            "ab".repeat(32)
        )
    }

    #[test]
    fn resolves_versioned_alternatives_virtual_providers_and_cycles() {
        let index = package(
            "root",
            "Depends: old (>= 2) | tool:any (>= 1:1.0), old\nPre-Depends: dep",
        ) + &package("old", "")
            + &package("bad", "Provides: tool (= 1:1.0~rc1)")
            + &package("good", "Provides: tool (= 1:1.0-1)")
            + &package("dep", "Depends: root");
        let pins = resolve(&index, &["root".into()]).unwrap();
        assert_eq!(pins.len(), 4);
        assert_eq!(
            pins.iter().find(|p| p.name == "root").unwrap().dependencies,
            ["dep", "good", "old"]
        );
        assert!(resolve(&index.replace(">= 1:1.0", ">> 1:1.0-1"), &["root".into()]).is_err());
    }
}
