//! Typed machine recipes and the two initramfs members used to boot them.
use super::system::{cpio::Cpio, validate_hostname};
use flate2::{Compression, write::GzEncoder};
use serde::Deserialize;
use std::{
    collections::BTreeMap,
    fs,
    io::{self, Error, Write},
    os::unix::fs::PermissionsExt,
    path::Path,
};

/// Maximum editable source carried over the guest serial port.
pub const MAX_SOURCE: usize = 16 * 1024;

/// A machine uses only named C programs. No recipe text becomes shell code.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Machine {
    hostname: String,
    banner: String,
    start: String,
    apps: BTreeMap<String, String>,
}

impl Machine {
    /// Evaluate the pure machine export and check the names used in the guest.
    ///
    /// # Errors
    /// Returns an error for invalid Morrow, missing programs or unsafe names.
    pub fn parse(source: &str) -> io::Result<Self> {
        if source.len() > MAX_SOURCE {
            return Err(Error::other("machine recipe exceeds 16 KiB"));
        }
        let output =
            super::eval_export(include_str!("../lithra.mr"), source.into(), "machine", None)
                .map_err(Error::other)?;
        let machine: Self = serde_json::from_str(&output)?;
        validate_hostname(&machine.hostname).map_err(Error::other)?;
        if machine.banner.len() > 160 || machine.banner.chars().any(char::is_control) {
            return Err(Error::other(
                "use a single banner line of at most 160 bytes",
            ));
        }
        if !machine.apps.contains_key(&machine.start) {
            return Err(Error::other("start must name one of the apps"));
        }
        if machine.apps.len() > 32
            || machine.apps.iter().any(|(name, code)| {
                !super::valid_name(name)
                    || name.len() > 63
                    || code.len() > MAX_SOURCE
                    || code.contains('\0')
            })
        {
            return Err(Error::other("invalid app name, count or source size"));
        }
        Ok(machine)
    }

    /// Write compiler inputs to a new directory.
    ///
    /// # Errors
    /// Fails if the destination exists or cannot be written.
    pub fn write(&self, dir: &Path) -> io::Result<()> {
        fs::create_dir(dir)?;
        fs::create_dir(dir.join("apps"))?;
        fs::write(dir.join("hostname"), &self.hostname)?;
        fs::write(dir.join("banner"), &self.banner)?;
        fs::write(dir.join("start"), &self.start)?;
        for (name, code) in &self.apps {
            fs::write(dir.join("apps").join(format!("{name}.c")), code)?;
        }
        Ok(())
    }
}

fn tree(archive: &mut Cpio<impl Write>, root: &Path, dir: &Path) -> io::Result<()> {
    let mut entries = fs::read_dir(dir)?.collect::<Result<Vec<_>, _>>()?;
    entries.sort_by_key(fs::DirEntry::file_name);
    for entry in entries {
        let path = entry.path();
        let name = path
            .strip_prefix(root)
            .map_err(Error::other)?
            .to_str()
            .ok_or_else(|| Error::other("non-UTF8 path"))?;
        if matches!(
            name,
            "init" | "etc/hostname" | "usr/bin/tcc" | "usr/lib/tcc"
        ) {
            continue;
        }
        let ty = entry.file_type()?;
        if ty.is_dir() {
            archive.dir(name)?;
            tree(archive, root, &path)?;
        } else if ty.is_file() {
            archive.file(
                name,
                &fs::read(&path)?,
                entry.metadata()?.permissions().mode() & 0o111 != 0,
            )?;
        } else {
            return Err(Error::other("unexpected special file in Forge runtime"));
        }
    }
    Ok(())
}

/// Pack the verified Forge runtime without the compiler or its runtime library.
///
/// # Errors
/// Returns an error for missing files, unsupported entries or archive errors.
pub fn base(runtime: &Path) -> io::Result<Vec<u8>> {
    let mut archive = Cpio::new(GzEncoder::new(Vec::new(), Compression::fast()));
    tree(&mut archive, runtime, runtime)?;
    archive.console()?;
    archive.file("init", include_bytes!("capsule/init"), true)?;
    archive.file("bin/bootstrap", include_bytes!("capsule/bootstrap"), true)?;
    archive.file("bin/save", include_bytes!("capsule/save"), true)?;
    archive.file("bin/preview", include_bytes!("capsule/preview"), true)?;
    let hash = blake3::hash(&fs::read(runtime.join("usr/lib/tcc/libtcc1.a"))?);
    archive.file("etc/runtime.b3", hash.as_bytes(), false)?;
    archive.finish()?.finish()
}

/// Append the executable, compiler and editable source to the base initramfs.
///
/// # Errors
/// Returns an error if writing the archive fails.
pub fn append(
    output: impl Write,
    image: &[u8],
    compiler: &[u8],
    source: &str,
    next: Option<&str>,
) -> io::Result<()> {
    let mut archive = Cpio::new(GzEncoder::new(output, Compression::none()));
    archive.file("bin/machine", image, true)?;
    archive.file("usr/bin/tcc", compiler, true)?;
    archive.file("root/machine.mr", source.as_bytes(), false)?;
    if let Some(recipe) = next {
        archive.file("root/next.mr", recipe.as_bytes(), false)?;
    }
    archive.finish()?.finish()?;
    Ok(())
}
