//! Build the source guest in a fresh root. The seed replays the same build inside Linux.
use super::{
    Store,
    system::{cpio::Cpio, validate_hostname},
    validate_pin,
};
use flate2::{Compression, read::MultiGzDecoder, write::GzEncoder};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    fs::{self, File},
    io::{self, Error, Read, Write},
    os::unix::fs::PermissionsExt,
    path::Path,
    process::{Command, Stdio},
};

const SCRIPTS: &[(&str, &[u8])] = &[
    ("build", include_bytes!("forge/build")),
    ("init", include_bytes!("forge/init")),
    ("recompile", include_bytes!("forge/recompile")),
    ("cc", include_bytes!("forge/cc")),
];

pub(super) fn hash_builder(key: &mut Sha256) {
    key.update(b"forge-v1");
    for (_, bytes) in SCRIPTS {
        key.update(Sha256::digest(bytes));
    }
}

#[derive(Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Pin {
    pub name: String,
    pub version: String,
    url: String,
    sha256: String,
}

#[derive(Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Forge {
    pub hostname: String,
    pub sources: Vec<Pin>,
    pub bootstrap: Vec<Pin>,
}

impl Forge {
    pub(super) fn validate(&self) -> Result<(), String> {
        validate_hostname(&self.hostname)?;
        let mut sources = BTreeSet::from(["linux", "musl", "make", "busybox", "tinycc"]);
        for pin in &self.sources {
            if !sources.remove(pin.name.as_str()) {
                return Err(format!("unknown or duplicate source {}", pin.name));
            }
        }
        if !sources.is_empty() {
            return Err(format!("missing sources {sources:?}"));
        }
        let mut names = BTreeSet::new();
        for pin in &self.bootstrap {
            if !pin.name.starts_with(|c: char| c.is_ascii_alphanumeric())
                || !pin
                    .name
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"._+-".contains(&c))
                || !names.insert(&pin.name)
            {
                return Err(format!("invalid or duplicate bootstrap tool {}", pin.name));
            }
        }
        if !self
            .bootstrap
            .iter()
            .any(|pin| pin.name == "busybox-static")
        {
            return Err("missing bootstrap busybox-static".into());
        }
        for pin in self.sources.iter().chain(&self.bootstrap) {
            if pin.version.is_empty() {
                return Err("missing input version".into());
            }
            validate_pin(&pin.url, &pin.sha256)?;
        }
        Ok(())
    }

    // Emit one verified input at a time to keep the kernel tarball off the heap
    // while processing other inputs. A package installer never runs on the host.
    fn inputs(
        &self,
        store: &Store,
        mut emit: impl FnMut(&str, &[u8]) -> io::Result<()>,
    ) -> io::Result<()> {
        for (name, data) in SCRIPTS {
            emit(name, data)?;
        }
        emit("hostname", format!("{}\n", self.hostname).as_bytes())?;
        for pin in &self.sources {
            let path = store.fetch(&pin.url, &pin.sha256)?;
            emit(&format!("{}.src", pin.name), &fs::read(path)?)?;
        }
        for pin in &self.bootstrap {
            let path = store.fetch(&pin.url, &pin.sha256)?;
            if pin.name == "busybox-static" {
                emit("busybox", &shell(&path)?)?;
            } else {
                emit(&format!("{}.apk", pin.name), &fs::read(path)?)?;
            }
        }
        Ok(())
    }

    pub(super) fn assemble(&self, store: &Store, work: &Path, out: &Path) -> io::Result<()> {
        if !cfg!(all(target_os = "linux", target_arch = "x86_64")) {
            return Err(Error::other(
                "forge requires an x86-64 Linux host with Bubblewrap",
            ));
        }
        let inputs = work.join("inputs");
        let root = work.join("builder");
        fs::create_dir(&inputs)?;
        fs::create_dir(&root)?;
        fs::create_dir(out)?;
        self.inputs(store, |name, data| fs::write(inputs.join(name), data))?;
        let shell = inputs.join("busybox");
        fs::set_permissions(&shell, fs::Permissions::from_mode(0o755))?;
        let log = work.join("build.log");
        let status = Command::new("bwrap")
            .args([
                "--die-with-parent",
                "--new-session",
                "--unshare-all",
                "--uid",
                "0",
                "--gid",
                "0",
                "--cap-add",
                "CAP_SYS_CHROOT",
                "--clearenv",
                "--bind",
            ])
            .arg(root)
            .arg("/")
            .arg("--ro-bind")
            .arg(&inputs)
            .arg("/inputs")
            .arg("--ro-bind")
            .arg(shell)
            .arg("/bin/busybox")
            .arg("--bind")
            .arg(out)
            .arg("/output")
            .args([
                "--proc",
                "/proc",
                "--dev",
                "/dev",
                "--chdir",
                "/",
                "/bin/busybox",
                "sh",
                "/inputs/build",
            ])
            .stdin(Stdio::null())
            .stdout(io::stderr())
            .stderr(File::create(&log)?)
            .status()
            .map_err(|e| Error::other(format!("cannot start Bubblewrap (bwrap): {e}")))?;
        if !status.success() {
            let errors = fs::read_to_string(log)?;
            let mut tail: Vec<_> = errors.lines().rev().take(24).collect();
            tail.reverse();
            return Err(Error::other(format!(
                "source build failed ({status})\n{}",
                tail.join("\n")
            )));
        }
        for file in [
            "boot/vmlinuz",
            "boot/initramfs.gz",
            "runtime/usr/bin/tcc",
            "runtime/bin/busybox",
        ] {
            if !out.join(file).is_file() {
                return Err(Error::other(format!("source build omitted {file}")));
            }
        }
        Ok(())
    }

    pub(super) fn append_downloads<W: Write>(
        &self,
        store: &Store,
        tar: &mut tar::Builder<W>,
        cache: &Path,
    ) -> io::Result<()> {
        let mut seen = BTreeSet::new();
        for pin in self.sources.iter().chain(&self.bootstrap) {
            if seen.insert(&pin.sha256) {
                let file = store.fetch(&pin.url, &pin.sha256)?;
                if !file.symlink_metadata()?.is_file() {
                    return Err(Error::other("expected a regular download"));
                }
                let name = file
                    .file_name()
                    .ok_or_else(|| Error::other("missing input name"))?;
                tar.append_path_with_name(&file, cache.join("downloads").join(name))?;
            }
        }
        Ok(())
    }

    pub(super) fn write_seed(
        &self,
        store: &Store,
        base: &Path,
        mut output: &File,
    ) -> io::Result<()> {
        io::copy(
            &mut File::open(base.join("boot/initramfs.gz"))?,
            &mut output,
        )?;
        // Inputs are already compressed. A separate gzip member preserves the base image.
        let mut archive = Cpio::new(GzEncoder::new(output, Compression::none()));
        archive.dir("inputs")?;
        let mut sums = Vec::new();
        self.inputs(store, |name, data| {
            digest_line(&mut sums, name, data)?;
            archive.file(&format!("inputs/{name}"), data, name == "busybox")
        })?;
        let mut expected = Vec::new();
        for file in ["boot/vmlinuz", "boot/initramfs.gz"] {
            digest_line(&mut expected, file, &fs::read(base.join(file))?)?;
        }
        archive.file("inputs/EXPECTED", &expected, false)?;
        archive.file("inputs/SHA256SUMS", &sums, false)?;
        archive.file(
            "inputs/plan.json",
            &fs::read(base.join("share/lithra/plan.json"))?,
            false,
        )?;
        archive.finish()?.finish()?;
        Ok(())
    }
}

fn digest_line(lines: &mut Vec<u8>, name: &str, data: &[u8]) -> io::Result<()> {
    for byte in Sha256::digest(data) {
        write!(lines, "{byte:02x}")?;
    }
    writeln!(lines, "  {name}")
}

fn shell(path: &Path) -> io::Result<Vec<u8>> {
    let mut tar = tar::Archive::new(MultiGzDecoder::new(File::open(path)?));
    tar.set_ignore_zeros(true);
    for entry in tar.entries()? {
        let mut entry = entry?;
        if entry.path()?.as_ref() == Path::new("bin/busybox.static")
            && entry.header().entry_type().is_file()
            && entry.size() <= 16 * 1024 * 1024
        {
            let mut data = Vec::new();
            entry.read_to_end(&mut data)?;
            return Ok(data);
        }
    }
    Err(Error::other("missing static bootstrap shell"))
}
