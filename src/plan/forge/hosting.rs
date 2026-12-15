//! The same image writer runs on the bootstrap host and in the new guest.
use super::{Cpio, SCRIPTS, Store, digest_line, recipe};
use crate::{Plan, plan::native::parent};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use flate2::{Compression, write::GzEncoder};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::{self, Error},
    path::Path,
};

// Upstream x86_64-unknown-linux-musl components from the Rust 1.97.1 manifest.
const RUST: &[(&str, &str)] = &[
    (
        "rustc",
        "sha256-M6Fd+Fqw+vY7THWxET5HtB/XRac73ImMQQNOmpJXsVQ=",
    ),
    (
        "cargo",
        "sha256-0K6t/qVZZKiGYBTvvgi8/WIl1oUp1SKm7vMA1PjVydI=",
    ),
    (
        "rust-std",
        "sha256-0WDfyB0h/cclNIWfriSf7ParcGQDdfZPxOdwBaSMGNA=",
    ),
];

impl Store {
    /// Prepare a bootable compiler seed using the local store and a trusted source snapshot.
    ///
    /// # Errors
    /// Fails for missing or damaged sources, build errors or an existing destination.
    pub fn self_host(&self, project: &Path, output: &Path) -> io::Result<()> {
        self.check_destination(output)?;
        if !project.is_file() || output.try_exists()? {
            return Err(Error::other(
                "expected a project archive and an unused output path",
            ));
        }
        let plan = Plan::resolve("forge", None, None).map_err(Error::other)?;
        let forge = recipe(&plan)?;
        let tmp = tempfile::tempdir_in(parent(output))?;
        let inputs = tmp.path();
        for (name, hash) in RUST {
            let url = format!(
                "https://static.rust-lang.org/dist/2026-07-16/{name}-1.97.1-x86_64-unknown-linux-musl.tar.gz"
            );
            fs::copy(
                self.fetch(&url, hash)?,
                inputs.join(format!("{name}.tar.gz")),
            )?;
        }
        let base = self.realize(&plan)?;
        for name in ["vmlinuz", "initramfs.gz"] {
            fs::copy(base.join("boot").join(name), inputs.join(name))?;
        }
        forge.inputs(self, |name, data| fs::write(inputs.join(name), data))?;
        fs::copy(project, inputs.join("project.tar.gz"))?;
        write_image(&plan, inputs, output)
    }

    /// Re-evaluate Forge and emit a successor image from trusted local bootstrap inputs.
    ///
    /// # Errors
    /// Fails on mismatched upstream pins, missing inputs or an existing destination.
    pub fn reassemble(inputs: &Path, output: &Path) -> io::Result<()> {
        let plan = Plan::resolve("forge", None, None).map_err(Error::other)?;
        write_image(&plan, inputs, output)
    }
}

fn write_image(plan: &Plan, inputs: &Path, output: &Path) -> io::Result<()> {
    let forge = recipe(plan)?;
    let tmp = tempfile::tempdir_in(parent(output))?;
    let path = tmp.path();
    fs::copy(inputs.join("vmlinuz"), path.join("vmlinuz"))?;
    let mut file = File::create(path.join("initramfs.gz"))?;
    io::copy(&mut File::open(inputs.join("initramfs.gz"))?, &mut file)?;
    let mut archive = Cpio::new(GzEncoder::new(file, Compression::none()));
    archive.dir("inputs")?;
    archive.file("inputs/start", include_bytes!("start"), true)?;
    let mut sums = Vec::new();
    let mut add = |name: &str, data: &[u8]| {
        digest_line(&mut sums, name, data)?;
        archive.file(&format!("inputs/{name}"), data, name == "busybox")
    };
    for (name, data) in SCRIPTS {
        add(name, data)?;
    }
    add("hostname", format!("{}\n", forge.hostname).as_bytes())?;
    add("plan.json", &serde_json::to_vec_pretty(plan)?)?;
    for name in [
        "vmlinuz",
        "initramfs.gz",
        "project.tar.gz",
        "busybox",
        "sdk.tar.gz",
    ] {
        add(name, &fs::read(inputs.join(name))?)?;
    }
    let sources = forge
        .sources
        .iter()
        .map(|p| (format!("{}.src", p.name), p.sha256.as_str()));
    let rust = RUST
        .iter()
        .map(|(name, hash)| (format!("{name}.tar.gz"), *hash));
    for (name, hash) in rust.chain(sources) {
        let data = fs::read(inputs.join(&name))?;
        if format!("sha256-{}", STANDARD.encode(Sha256::digest(&data))) != hash {
            return Err(Error::other(format!("SHA-256 mismatch for {name}")));
        }
        add(&name, &data)?;
    }
    archive.file("inputs/SHA256SUMS", &sums, false)?;
    archive.finish()?.finish()?;
    fs::create_dir(output)?;
    for name in ["vmlinuz", "initramfs.gz"] {
        fs::rename(path.join(name), output.join(name))?;
    }
    Ok(())
}
