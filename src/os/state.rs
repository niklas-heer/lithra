//! An opt-in data disk is separate from signed and reproducible system images.
use std::{
    fs::File,
    io::{self, Error},
    os::unix::fs::{FileExt, PermissionsExt},
    path::Path,
    process::Command,
};

const LABEL: &str = "LITHRA_STATE";

pub(super) fn create(path: &Path, mib: u32) -> io::Result<()> {
    let dir = path
        .parent()
        .ok_or_else(|| Error::other("expected a new file"))?;
    if path.try_exists()? {
        return Err(Error::other("state disk already exists"));
    }
    let disk = tempfile::NamedTempFile::new_in(dir)?;
    disk.as_file().set_len(u64::from(mib) << 20)?;
    let status = Command::new("mkfs.ext4")
        .args(["-q", "-F", "-L", LABEL])
        .arg(disk.path().canonicalize()?)
        .status()
        .map_err(|e| Error::other(format!("mkfs.ext4: {e}")))?;
    if !status.success() {
        return Err(Error::other("failed to create ext4 state disk"));
    }
    disk.persist_noclobber(path)?;
    Ok(())
}

pub(super) fn attach(vm: &mut Command, path: &Path, nvme: bool) -> io::Result<()> {
    let meta = path.symlink_metadata()?;
    if !meta.is_file() || meta.permissions().mode() & 0o077 != 0 {
        return Err(Error::other("expected a private, regular state file"));
    }
    // Read the filesystem magic and volume name in the primary ext4 superblock.
    let disk = File::open(path)?;
    let mut magic = [0; 2];
    let mut label = [0; 16];
    disk.read_exact_at(&mut magic, 1024 + 56)?;
    disk.read_exact_at(&mut label, 1024 + 120)?;
    if magic != [0x53, 0xef] || label != *b"LITHRA_STATE\0\0\0\0" {
        return Err(Error::other("expected a Lithra state disk"));
    }
    let file = path.canonicalize()?;
    let filename = file
        .to_str()
        .ok_or_else(|| Error::other("expected UTF-8 state path"))?;
    let interface = if nvme { "none,id=state" } else { "virtio" };
    vm.arg("-drive").arg(format!(
        "file={},format=raw,if={interface}",
        filename.replace(',', ",,")
    ));
    if nvme {
        vm.args(["-device", "nvme,drive=state,serial=lithra"]);
    }
    Ok(())
}
