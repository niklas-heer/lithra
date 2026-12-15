use super::{
    BTreeMap, Error, Lock, Path, PathBuf, Pin, Store, System, atomic, checked, fs, io, parent,
    sandbox,
};
use crate::plan::{Build, Forge, Plan, validate_pin};
use std::fs::File;

const CATALOG: &[u8] = include_bytes!("catalog.json");
const ROOTS: &[&str] = &[
    "bash",
    "busybox",
    "gcc",
    "make",
    "musl",
    "tinycc",
    "git",
    "jq",
    "sqlite3",
    "python3",
    "curl",
    "rsync",
    "patch",
    "zip",
    "unzip",
    "zstd",
    "ripgrep",
    "fd",
    "bat",
    "fzf",
    "libvncserver",
];

pub(super) fn safe(s: &str) -> bool {
    s.starts_with(|c: char| c.is_ascii_alphanumeric())
        && s.bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"+.-".contains(&c))
}

pub(super) fn forge(plan: &Plan) -> io::Result<&Forge> {
    match plan.packages.as_slice() {
        [
            crate::plan::Package {
                build: Build::Forge(f),
                ..
            },
        ] => Ok(f),
        _ => Err(Error::other("expected the embedded Forge recipe")),
    }
}

fn visit(
    name: &str,
    available: &mut BTreeMap<String, Pin>,
    selected: &mut Vec<Pin>,
) -> io::Result<()> {
    if selected.iter().any(|p| p.name == name) {
        return Ok(());
    }
    let pin = available
        .remove(name)
        .ok_or_else(|| Error::other(format!("missing or cyclic source dependency {name}")))?;
    validate_pin(&pin.url, &pin.sha256).map_err(Error::other)?;
    for dep in &pin.dependencies {
        visit(dep, available, selected)?;
    }
    selected.push(pin);
    Ok(())
}

pub(in crate::plan) fn resolve(roots: &[String]) -> io::Result<Vec<Pin>> {
    let mut available = serde_json::from_slice::<Vec<Pin>>(CATALOG)?
        .into_iter()
        .map(|p| (p.name.clone(), p))
        .collect::<BTreeMap<_, _>>();
    let mut selected = Vec::new();
    for root in roots {
        if !ROOTS.contains(&root.as_str()) {
            return Err(Error::other(format!(
                "unknown source package {root}. Try lithra os search"
            )));
        }
        visit(root, &mut available, &mut selected)?;
    }
    let plan = Plan::resolve("forge", None, None).map_err(Error::other)?;
    let base = forge(&plan)?;
    for src in base.sources.iter().chain(&base.bootstrap) {
        visit(&src.name, &mut available, &mut selected)?;
        if !selected.iter().any(|p| {
            p.name == src.name
                && p.version == src.version
                && p.url == src.url
                && p.sha256 == src.sha256
        }) {
            return Err(Error::other(format!(
                "source catalog disagrees with Forge for {}",
                src.name
            )));
        }
    }
    Ok(selected)
}

impl Lock {
    fn new(sys: &System) -> io::Result<Self> {
        Ok(Self {
            format: 3,
            roots: sys.packages.clone(),
            packages: resolve(&sys.packages)?,
        })
    }

    pub(super) fn validate(&self, sys: &System) -> io::Result<()> {
        if self.format != 3 || self.roots != sys.packages || self.packages != resolve(&self.roots)?
        {
            return Err(Error::other("stale system lock. Run lithra os lock"));
        }
        Ok(())
    }
}

impl Store {
    /// Search locally available source recipes.
    ///
    /// # Errors
    /// Invalid names and malformed catalog records fail.
    pub fn search_os(&self, term: &str) -> io::Result<String> {
        if !safe(term) {
            return Err(Error::other("expected a package name"));
        }
        let mut out = String::new();
        for p in serde_json::from_slice::<Vec<Pin>>(CATALOG)? {
            if ROOTS.contains(&p.name.as_str()) && p.name.contains(term) {
                use std::fmt::Write as _;
                writeln!(out, "{} {}", p.name, p.version).map_err(Error::other)?;
            }
        }
        Ok(out)
    }

    // Fetch the language-level source dependencies before the offline build.
    // The verified archive contains Cargo.lock or go.sum.
    fn fetch_modules(&self, name: &str, archive: &Path) -> io::Result<()> {
        use std::process::Command;
        let temp = tempfile::tempdir_in(&self.root)?;
        checked(
            Command::new("tar")
                .arg("xf")
                .arg(archive)
                .args(["--strip-components=1", "--no-same-owner", "-C"])
                .arg(temp.path()),
        )?;
        if name == "fzf" {
            checked(
                Command::new("go")
                    .current_dir(temp.path())
                    .env("GOTOOLCHAIN", "local")
                    .env("GOWORK", "off")
                    .args(["mod", "download"]),
            )
        } else {
            checked(Command::new("cargo").current_dir(temp.path()).args([
                "fetch",
                "--locked",
                "--target",
                "x86_64-unknown-linux-musl",
            ]))
        }
    }

    /// Resolve and verify every upstream source before replacing a lock.
    ///
    /// # Errors
    /// Resolution, download or filesystem errors leave the old lock intact.
    pub fn lock_os(&self, path: &Path, sys: &System) -> io::Result<Lock> {
        sys.validate()?;
        let dst = path.with_extension("lock");
        self.check_destination(&dst)?;
        if path == dst || !parent(path).is_dir() {
            return Err(Error::other("expected a Morrow file"));
        }
        let lock = if self.offline {
            Lock::read(path, sys)?
        } else {
            if dst.try_exists()? {
                let bytes = fs::read(&dst)?;
                if serde_json::from_slice::<Lock>(&bytes).is_err() && !legacy_lock(&bytes) {
                    return Err(Error::other(format!(
                        "refusing to overwrite unrelated {}",
                        dst.display()
                    )));
                }
            }
            Lock::new(sys)?
        };
        eprintln!("Verifying {} sources", lock.packages.len());
        for pin in &lock.packages {
            let archive = self.fetch(&pin.url, &pin.sha256)?;
            if super::payload::language(&pin.name) && !self.offline {
                self.fetch_modules(&pin.name, &archive)?;
            }
        }
        if !self.offline {
            atomic(&dst, &serde_json::to_vec_pretty(&lock)?)?;
        }
        Ok(lock)
    }
}

pub(super) fn legacy_lock(bytes: &[u8]) -> bool {
    let Ok(serde_json::Value::Object(mut obj)) = serde_json::from_slice(bytes) else {
        return false;
    };
    obj.remove("base").is_some_and(|s| s.is_string())
        && obj.remove("kernel").is_some_and(|s| s.is_string())
        && serde_json::from_value::<Lock>(obj.into()).is_ok_and(|l| l.format == 2)
}

pub(super) fn install(store: &Store, lock: &Lock, work: &Path) -> io::Result<PathBuf> {
    let root = work.join("root");
    fs::create_dir(&root)?;
    let built = super::payload::build(store, &lock.roots)?;
    tar::Archive::new(flate2::read::GzDecoder::new(File::open(
        built.join("root.tar.gz"),
    )?))
    .unpack(&root)?;
    checked(sandbox(&root, true).args([
        "/usr/bin/busybox",
        "sh",
        "-ec",
        include_str!("assemble"),
    ]))?;
    Ok(root)
}
