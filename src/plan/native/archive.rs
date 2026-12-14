//! Hash and export the same sorted tree with normalized archive metadata.
use super::{HashWriter, ID, Plan, Store, file_hash, parent};
use base64::{Engine, engine::general_purpose::STANDARD};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::{self, Error, Write},
    path::Path,
};

fn archive<W: Write>(root: &Path, writer: W) -> io::Result<tar::Builder<W>> {
    let mut tar = tar::Builder::new(writer);
    tar.mode(tar::HeaderMode::Deterministic);
    tar.follow_symlinks(false);
    append(&mut tar, root, Path::new(""))?;
    Ok(tar)
}

fn append<W: Write>(tar: &mut tar::Builder<W>, root: &Path, dir: &Path) -> io::Result<()> {
    let mut items = fs::read_dir(root.join(dir))?.collect::<io::Result<Vec<_>>>()?;
    items.sort_by_key(fs::DirEntry::file_name);
    for entry in items {
        let path = dir.join(entry.file_name());
        let kind = entry.file_type()?;
        if kind.is_symlink() {
            let target = fs::read_link(entry.path())?;
            if target.is_absolute() || !entry.path().canonicalize()?.starts_with(root) {
                return Err(Error::other(format!(
                    "external symlink: {}",
                    path.display()
                )));
            }
        } else if !kind.is_file() && !kind.is_dir() {
            return Err(Error::other("unexpected special file in output"));
        }
        tar.append_path_with_name(entry.path(), &path)?;
        if kind.is_dir() {
            append(tar, root, &path)?;
        }
    }
    Ok(())
}

pub(super) fn checksum(out: &Path) -> io::Result<String> {
    let hash = archive(out, HashWriter(Sha256::new()))?.into_inner()?;
    Ok(ID.encode(hash.0.finalize()))
}

impl Store {
    /// Write a gzip-compressed tar archive without replacing an existing file.
    ///
    /// # Errors
    /// Fails if the build or the archive cannot be completed.
    pub fn export(&self, plan: &Plan, file: &Path) -> io::Result<()> {
        use flate2::{Compression, write::GzEncoder};
        self.check_destination(file)?;
        let out = self.realize(plan)?;
        let tmp = tempfile::NamedTempFile::new_in(parent(file))?;
        let writer = GzEncoder::new(tmp.as_file(), Compression::fast());
        let mut tar = archive(&out, writer)?;
        self.notices(plan, &mut tar)?;
        tar.into_inner()?.finish()?;
        let digest = file_hash(tmp.path())?;
        tmp.persist_noclobber(file)?;
        eprintln!("  sha256-{}", STANDARD.encode(digest));
        Ok(())
    }

    // Include upstream top-level notices for the explicit graph, including
    // libraries that are statically linked and have no files in the toolkit.
    fn notices<W: Write>(&self, plan: &Plan, tar: &mut tar::Builder<W>) -> io::Result<()> {
        for pkg in &plan.packages {
            let Some((url, hash)) = pkg.build.archive() else {
                continue;
            };
            let file = File::open(self.fetch(url, hash)?)?;
            let mut source = tar::Archive::new(flate2::read::GzDecoder::new(file));
            for item in source.entries()? {
                let item = item?;
                let path = item.path()?;
                if !item.header().entry_type().is_file() || path.components().count() != 2 {
                    continue;
                }
                let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                    continue;
                };
                if !["LICENSE", "COPYING", "NOTICE"]
                    .iter()
                    .any(|prefix| name.starts_with(prefix))
                {
                    continue;
                }
                let dest = Path::new("share/lithra/licenses")
                    .join(&pkg.name)
                    .join(name);
                let mut header = tar::Header::new_gnu();
                header.set_mode(0o644);
                header.set_size(item.size());
                header.set_cksum();
                tar.append_data(&mut header, dest, item)?;
            }
        }
        Ok(())
    }
}
