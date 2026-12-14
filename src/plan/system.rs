//! Declarative x86-64 Linux guests assembled from verified regular files.
pub(super) mod cpio;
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
        for input in &self.inputs {
            let path = store.fetch(&input.url, &input.sha256)?;
            input.extract(File::open(path)?, out, &mut archive)?;
        }
        archive.finish()?.finish()?;
        Ok(())
    }
}

impl Input {
    fn extract<W: Write>(&self, file: File, out: &Path, output: &mut Cpio<W>) -> io::Result<()> {
        if Path::new(&self.url)
            .extension()
            .is_some_and(|ext| ext == "deb")
        {
            return self.collect(super::deb::data(file)?, out, output);
        }
        let mut tar = tar::Archive::new(flate2::read::MultiGzDecoder::new(file));
        tar.set_ignore_zeros(true);
        self.collect(tar, out, output)
    }

    fn collect(
        &self,
        mut tar: tar::Archive<impl Read>,
        out: &Path,
        output: &mut Cpio<impl Write>,
    ) -> io::Result<()> {
        let mut missing = self.files.clone();
        for entry in tar.entries()? {
            let mut item = entry?;
            let Some(dest) =
                missing.remove(item.path()?.to_string_lossy().trim_start_matches("./"))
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
        Err(Error::other(format!(
            "{} missing files: {missing:?}",
            self.name
        )))
    }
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
