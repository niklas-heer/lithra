//! Native builders run trusted upstream code, with declared inputs first.
use super::{Build, Store, file_hash};
use base64::engine::general_purpose::URL_SAFE_NO_PAD as ID;
use base64::{Engine, engine::general_purpose::STANDARD};
use flate2::read::GzDecoder;
use sha2::{Digest, Sha256};
use std::{
    env,
    fs::{self, File},
    io::{self, Error},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

impl Store {
    pub(super) fn fetch(&self, url: &str, hash: &str) -> io::Result<PathBuf> {
        let downloads = self.root.join("downloads");
        let archive = downloads.join(ID.encode(Sha256::digest(hash)));
        let verify = |file: &Path| -> io::Result<()> {
            let actual = format!("sha256-{}", STANDARD.encode(file_hash(file)?));
            if actual != hash {
                return Err(Error::other(format!(
                    "SHA-256 mismatch for {url}: expected {hash}, got {actual} at {}",
                    file.display()
                )));
            }
            Ok(())
        };
        if archive.try_exists()? {
            verify(&archive)?;
            return Ok(archive);
        }
        if self.offline {
            return Err(Error::other(format!("offline: missing source {url}")));
        }
        let tmp = tempfile::NamedTempFile::new_in(downloads)?;
        let status = Command::new("curl")
            .args([
                "-q",
                "--fail",
                "--silent",
                "--show-error",
                "--location",
                "--proto",
                "=https",
                "--retry",
                "2",
                "--output",
            ])
            .arg(tmp.path())
            .arg(url)
            .status()?;
        if !status.success() {
            return Err(Error::other(format!("curl {url}: {status}")));
        }
        verify(tmp.path())?;
        tmp.persist(&archive)?;
        Ok(archive)
    }

    pub(super) fn compile(
        &self,
        build: &Build,
        inputs: &[PathBuf],
        work: &Path,
        out: &Path,
        prefix: &Path,
    ) -> io::Result<()> {
        let Some((url, hash)) = build.archive() else {
            return toolkit(inputs, out);
        };
        let archive = File::open(self.fetch(url, hash)?)?;
        let mut builder = Builder::unpack(archive, work, inputs)?;
        match build {
            Build::Configure(s) => {
                let staged = work.join("dest");
                let mut configure = Command::new("./configure");
                configure
                    .args(&s.configure)
                    .args(["--disable-shared", "--enable-static"])
                    .arg(format!("--prefix={}", prefix.display()));
                builder.run(&mut configure)?;
                let jobs = std::thread::available_parallelism()
                    .map_or(1, usize::from)
                    .min(8);
                builder.run(Command::new("make").arg(format!("-j{jobs}")))?;
                builder.run(
                    Command::new("make")
                        .arg(format!("DESTDIR={}", staged.display()))
                        .arg("install"),
                )?;
                fs::rename(
                    staged.join(prefix.strip_prefix("/").map_err(Error::other)?),
                    out,
                )?;
            }
            Build::Cargo(s) => {
                let target = work.join("target");
                let mut cargo = Command::new("cargo");
                cargo
                    .args([
                        "build",
                        "--locked",
                        "--release",
                        "--bin",
                        &s.binary,
                        "--target-dir",
                    ])
                    .arg(&target)
                    .env("CARGO_PROFILE_RELEASE_STRIP", "symbols");
                if !s.features.is_empty() {
                    cargo.arg("--features").arg(s.features.join(","));
                }
                if self.offline {
                    cargo.arg("--offline");
                }
                builder.run(&mut cargo)?;
                fs::create_dir_all(out.join("bin"))?;
                fs::copy(
                    target.join("release").join(&s.binary),
                    out.join("bin").join(&s.binary),
                )?;
            }
            Build::Go(s) => {
                fs::create_dir_all(out.join("bin"))?;
                let mut go = Command::new("go");
                go.args([
                    "build",
                    "-mod=readonly",
                    "-trimpath",
                    "-buildvcs=false",
                    "-ldflags",
                    &s.ldflags,
                    "-o",
                ])
                .arg(out.join("bin").join(&s.binary))
                .arg(".")
                .env("CGO_ENABLED", "0")
                .env("GOWORK", "off")
                .env("GOTMPDIR", work)
                .env("GOTOOLCHAIN", "local");
                if self.offline {
                    go.env("GOPROXY", "off");
                }
                builder.run(&mut go)?;
            }
            Build::Toolkit => return Err(Error::other("unexpected toolkit archive")),
        }
        Ok(())
    }
}

struct Builder {
    source: PathBuf,
    log: File,
    include: std::ffi::OsString,
    lib: std::ffi::OsString,
    pkg_config: std::ffi::OsString,
}

impl Builder {
    fn unpack(archive: File, work: &Path, inputs: &[PathBuf]) -> io::Result<Self> {
        let src = work.join("source");
        tar::Archive::new(GzDecoder::new(archive)).unpack(&src)?;
        let dirs = fs::read_dir(src)?.collect::<io::Result<Vec<_>>>()?;
        let [dir] = dirs.as_slice() else {
            return Err(Error::other("expected a single source directory"));
        };
        if !dir.file_type()?.is_dir() {
            return Err(Error::other("invalid source directory"));
        }
        let log = File::options()
            .create_new(true)
            .write(true)
            .read(true)
            .open(work.join("build.log"))?;
        let paths =
            |sub: &str| env::join_paths(inputs.iter().map(|p| p.join(sub))).map_err(Error::other);
        Ok(Self {
            source: dir.path(),
            log,
            include: paths("include")?,
            lib: paths("lib")?,
            pkg_config: paths("lib/pkgconfig")?,
        })
    }

    fn run(&mut self, cmd: &mut Command) -> io::Result<()> {
        use io::{Read, Seek};
        let name = cmd.get_program().to_string_lossy().into_owned();
        cmd.current_dir(&self.source)
            // Archive builds must never report the enclosing project as their own revision.
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env(
                "GIT_CEILING_DIRECTORIES",
                self.source
                    .parent()
                    .ok_or_else(|| Error::other("missing source parent"))?,
            )
            .env("CPATH", &self.include)
            .env("LIBRARY_PATH", &self.lib)
            .env("PKG_CONFIG_PATH", &self.pkg_config)
            .stdout(Stdio::from(self.log.try_clone()?))
            .stderr(Stdio::from(self.log.try_clone()?));
        let status = cmd
            .status()
            .map_err(|e| Error::other(format!("{name}: {e}")))?;
        if status.success() {
            return Ok(());
        }
        let start = self.log.metadata()?.len().saturating_sub(4096);
        self.log.seek(io::SeekFrom::Start(start))?;
        let mut tail = Vec::new();
        self.log.read_to_end(&mut tail)?;
        Err(Error::other(format!(
            "{name}: {status}\n{}",
            String::from_utf8_lossy(&tail)
        )))
    }
}

fn toolkit(inputs: &[PathBuf], out: &Path) -> io::Result<()> {
    for input in inputs {
        for sub in ["bin", "share/man"] {
            if input.join(sub).try_exists()? {
                merge(&input.join(sub), &out.join(sub), input)?;
            }
        }
    }
    if !out.join("bin").is_dir() {
        return Err(Error::other("toolkit has no executables"));
    }
    Ok(())
}

fn merge(src: &Path, dest: &Path, root: &Path) -> io::Result<()> {
    fs::create_dir_all(dest)?;
    for item in fs::read_dir(src)? {
        let item = item?;
        let target = dest.join(item.file_name());
        if item.file_type()?.is_dir() {
            merge(&item.path(), &target, root)?;
        } else {
            if target.try_exists()? {
                return Err(Error::other(format!(
                    "toolkit collision at {}",
                    target.display()
                )));
            }
            let file = item.path().canonicalize()?;
            if !file.starts_with(root) || !file.is_file() {
                return Err(Error::other("invalid toolkit member"));
            }
            fs::copy(file, target)?;
        }
    }
    Ok(())
}
