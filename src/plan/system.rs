//! Declarative x86-64 Linux guests assembled from verified regular files.
pub(super) mod cpio;
use super::os::payload;
use super::{Store, validate_pin};
use cpio::Cpio;
use flate2::{Compression, write::GzEncoder};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::{self, Error, Read, Write},
    os::unix::fs::OpenOptionsExt,
    path::Path,
};

#[derive(Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Input {
    pub name: String,
    pub version: String,
    url: String,
    sha256: String,
    files: BTreeMap<String, String>,
}

#[derive(Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Linux {
    pub hostname: String,
    pub inputs: Vec<Input>,
    #[serde(default)]
    pub source: bool,
    #[serde(default)]
    pub packages: Vec<String>,
    // Resolve these once when evaluating Morrow. A saved plan must not silently
    // pick up newer tool or kernel sources from a different CLI.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pins: Vec<super::os::Pin>,
}

pub(super) fn validate_hostname(hostname: &str) -> Result<(), String> {
    if hostname.len() > 63
        || !super::valid_name(hostname)
        || hostname.contains('_')
        || hostname.ends_with('-')
    {
        return Err("invalid Linux hostname".into());
    }
    Ok(())
}

impl Linux {
    pub(super) fn validate(&self) -> Result<(), String> {
        validate_hostname(&self.hostname)?;
        if self.source {
            if !self.inputs.is_empty()
                || self.packages.iter().collect::<BTreeSet<_>>().len() != self.packages.len()
                || self
                    .packages
                    .iter()
                    .any(|name| !matches!(name.as_str(), "jq" | "ripgrep" | "fd" | "bat" | "fzf"))
            {
                return Err("invalid source image package selection".into());
            }
            if self.pins != super::os::sources(&self.packages).map_err(|e| e.to_string())? {
                return Err("stale source image pins. Regenerate the plan".into());
            }
            return Ok(());
        }
        if !self.packages.is_empty() || !self.pins.is_empty() {
            return Err("source packages require source mode".into());
        }
        let mut paths = BTreeSet::new();
        let mut names = BTreeSet::new();
        for input in &self.inputs {
            validate_pin(&input.url, &input.sha256)?;
            if !names.insert(&input.name) || input.files.is_empty() {
                return Err("duplicate or empty image input".into());
            }
            for (source, dest) in &input.files {
                let allowed = dest == "boot/vmlinuz"
                    || dest == "bin/busybox"
                    || dest.rsplit_once('/').is_some_and(|(dir, _)| {
                        matches!(dir, "usr/bin" | "usr/lib" | "lib" | "lib64")
                    });
                if !allowed
                    || !valid_path(source)
                    || !valid_path(dest)
                    || !paths.insert(dest.as_str())
                {
                    return Err(format!("invalid or duplicate image path {dest:?}"));
                }
            }
        }
        if !paths.contains("boot/vmlinuz") || !paths.contains("bin/busybox") {
            return Err("image requires a kernel and static BusyBox".into());
        }
        Ok(())
    }

    pub(super) fn assemble(&self, store: &Store, out: &Path) -> io::Result<()> {
        let boot = out.join("boot");
        fs::create_dir_all(&boot)?;
        let dest = File::create(boot.join("initramfs.gz"))?;
        let mut archive = Cpio::new(GzEncoder::new(dest, Compression::fast()));
        for dir in [
            "bin", "dev", "etc", "lib", "lib64", "proc", "root", "sys", "tmp", "usr", "usr/bin",
            "usr/lib",
        ] {
            archive.dir(dir)?;
        }
        archive.console()?;
        archive.file("init", include_bytes!("system/init"), true)?;
        archive.file(
            "etc/hostname",
            format!("{}\n", self.hostname).as_bytes(),
            false,
        )?;
        archive.file("etc/lithra.json", &serde_json::to_vec_pretty(self)?, false)?;
        archive.file("etc/passwd", b"root:x:0:0:root:/root:/bin/sh\n", false)?;
        for sub in [
            "runtime/bin",
            "runtime/lib",
            "runtime/lib64",
            "runtime/usr/bin",
            "runtime/usr/lib",
        ] {
            fs::create_dir_all(out.join(sub))?;
        }
        if self.source {
            let built = payload::build(store, &self.packages)?;
            fs::copy(built.join("vmlinuz"), boot.join("vmlinuz"))?;
            let mut files = BTreeMap::from([("usr/bin/busybox".into(), "bin/busybox".into())]);
            for name in &self.packages {
                let bin = if name == "ripgrep" { "rg" } else { name };
                let path = format!("usr/bin/{bin}");
                files.insert(path.clone(), path);
            }
            collect(
                "source tools",
                &files,
                File::open(built.join("root.tar.gz"))?,
                out,
                &mut archive,
            )?;
        }
        for input in &self.inputs {
            let path = store.fetch(&input.url, &input.sha256)?;
            collect(
                &input.name,
                &input.files,
                File::open(path)?,
                out,
                &mut archive,
            )?;
        }
        archive.finish()?.finish()?;
        Ok(())
    }
}

fn collect(
    name: &str,
    files: &BTreeMap<String, String>,
    file: File,
    out: &Path,
    output: &mut Cpio<impl Write>,
) -> io::Result<()> {
    let mut tar = tar::Archive::new(flate2::read::MultiGzDecoder::new(file));
    tar.set_ignore_zeros(true);
    let mut missing = files.clone();
    for entry in tar.entries()? {
        let mut item = entry?;
        let Some(dest) = missing.remove(item.path()?.to_string_lossy().trim_start_matches("./"))
        else {
            continue;
        };
        if !item.header().entry_type().is_file() || item.size() > 128 * 1024 * 1024 {
            return Err(Error::other(format!("invalid image member {dest}")));
        }
        if dest == "boot/vmlinuz" {
            io::copy(&mut item, &mut File::create(out.join("boot/vmlinuz"))?)?;
        } else {
            let mut data = Vec::new();
            item.read_to_end(&mut data)?;
            // Let the same pinned loader run these exact bytes outside a VM.
            let path = out.join("runtime").join(&dest);
            File::options()
                .create_new(true)
                .write(true)
                .mode(0o755)
                .open(path)?
                .write_all(&data)?;
            output.file(&dest, &data, true)?;
        }
        if missing.is_empty() {
            return Ok(());
        }
    }
    Err(Error::other(format!("{name} missing files: {missing:?}")))
}

fn valid_path(path: &str) -> bool {
    path.split('/').all(|part| {
        !matches!(part, "" | "." | "..")
            && part
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"._+-".contains(&c))
    })
}

impl Linux {
    pub(super) fn write_seed(&self, store: &Store, base: &Path, mut file: &File) -> io::Result<()> {
        use sha2::{Digest, Sha256};
        // The Linux unpacker accepts a sequence of compressed newc archives.
        // Leave the original image unchanged so the guest can reproduce it.
        io::copy(&mut File::open(base.join("boot/initramfs.gz"))?, &mut file)?;
        let mut archive = Cpio::new(GzEncoder::new(file, Compression::fast()));
        for dir in ["seed", "seed/.lithra", "seed/.lithra/downloads"] {
            archive.dir(dir)?;
        }
        archive.file("bin/lithra", &fs::read(std::env::current_exe()?)?, true)?;
        archive.file(
            "seed/plan.json",
            &fs::read(base.join("share/lithra/plan.json"))?,
            false,
        )?;
        let mut sums = Vec::new();
        for name in ["boot/vmlinuz", "boot/initramfs.gz"] {
            for byte in Sha256::digest(fs::read(base.join(name))?) {
                write!(sums, "{byte:02x}")?;
            }
            writeln!(sums, "  {name}")?;
        }
        archive.file("seed/SHA256SUMS", &sums, false)?;
        if self.source {
            let built = payload::build(store, &self.packages)?;
            let entry = built
                .parent()
                .and_then(Path::file_name)
                .ok_or_else(|| Error::other("missing payload entry"))?;
            let dir = format!("seed/.lithra/store/{}", entry.display());
            archive.dir("seed/.lithra/store")?;
            archive.dir(&dir)?;
            archive.dir(&format!("{dir}/out"))?;
            for name in ["vmlinuz", "root.tar.gz"] {
                archive.file(
                    &format!("{dir}/out/{name}"),
                    &fs::read(built.join(name))?,
                    false,
                )?;
            }
            archive.file(
                &format!("{dir}/digest"),
                &fs::read(built.with_file_name("digest"))?,
                false,
            )?;
        }
        let mut included = BTreeSet::new();
        for input in &self.inputs {
            if !included.insert(&input.sha256) {
                continue;
            }
            let path = store.fetch(&input.url, &input.sha256)?;
            let name = path
                .file_name()
                .ok_or_else(|| Error::other("missing input name"))?;
            archive.file(
                &format!("seed/.lithra/downloads/{}", name.display()),
                &fs::read(&path)?,
                false,
            )?;
        }
        archive.finish()?.finish()?;
        Ok(())
    }
}
