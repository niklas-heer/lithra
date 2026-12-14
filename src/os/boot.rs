//! Install tested, immutable image pairs into a Boot Loader Specification tree.
use std::{
    fs,
    io::{self, Error, Write},
    path::Path,
};

fn entry(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| Error::other("missing entry directory"))?;
    let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
    tmp.write_all(bytes)?;
    tmp.as_file().sync_all()?;
    tmp.persist(path)?;
    Ok(())
}

pub(super) fn install(boot: &Path, image: &Path, key: &str, hostname: &str) -> io::Result<()> {
    let entries = boot.join("loader/entries");
    let images = boot.join("lithra");
    fs::create_dir_all(&entries)?;
    fs::create_dir_all(&images)?;
    let active = entries.join("lithra.conf");
    let previous = entries.join("lithra-previous.conf");
    let dir = images.join(key);
    let lock = fs::File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(images.join(".lock"))?;
    lock.lock()?;
    for path in [&active, &previous] {
        if path.try_exists()? && !fs::read(path)?.starts_with(b"# Lithra v1\n") {
            return Err(Error::other(format!(
                "refusing to overwrite {}",
                path.display()
            )));
        }
    }
    if !dir.try_exists()? {
        let tmp = tempfile::tempdir_in(&images)?;
        for name in ["vmlinuz", "initramfs.gz"] {
            let dst = tmp.path().join(name);
            fs::copy(image.join(name), &dst)?;
            fs::File::open(dst)?.sync_all()?;
        }
        fs::rename(tmp.path(), &dir)?;
    }
    for name in ["vmlinuz", "initramfs.gz"] {
        if fs::read(image.join(name))? != fs::read(dir.join(name))? {
            return Err(Error::other("damaged boot files"));
        }
    }
    let text = format!(
        "# Lithra v1\ntitle Lithra {hostname}\nversion {key}\nlinux /lithra/{key}/vmlinuz\ninitrd /lithra/{key}/initramfs.gz\noptions console=tty0 console=ttyS0,115200 quiet\n"
    );
    if active.try_exists()? {
        let old = fs::read_to_string(&active)?;
        if old == text {
            return Ok(());
        }
        entry(
            &previous,
            old.replacen("title Lithra ", "title Lithra previous ", 1)
                .as_bytes(),
        )?;
    }
    entry(&active, text.as_bytes())
}
