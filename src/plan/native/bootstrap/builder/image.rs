//! Package only the tools and libraries needed to start again at hex0.
use super::{Error, Path, Tree, fs, io};
use crate::plan::system::cpio::Cpio;
use flate2::{Compression, write::GzEncoder};
use std::io::Write as _;
use std::os::unix::fs::{PermissionsExt, symlink};

fn append(cpio: &mut Cpio<impl io::Write>, root: &Path, dir: &Path) -> io::Result<()> {
    let mut paths = fs::read_dir(dir)?
        .map(|e| e.map(|item| item.path()))
        .collect::<io::Result<Vec<_>>>()?;
    paths.sort();
    for path in paths {
        let name = path
            .strip_prefix(root)
            .map_err(Error::other)?
            .to_str()
            .ok_or_else(|| Error::other("invalid image path"))?;
        let meta = fs::symlink_metadata(&path)?;
        if meta.is_dir() {
            cpio.dir(name)?;
            append(cpio, root, &path)?;
        } else if meta.is_symlink() {
            cpio.entry(
                name,
                0o120_777,
                0,
                0,
                fs::read_link(&path)?.as_os_str().as_encoded_bytes(),
            )?;
        } else if meta.is_file() {
            cpio.file(
                name,
                &fs::read(&path)?,
                meta.permissions().mode() & 0o111 != 0,
            )?;
        } else {
            return Err(Error::other("unexpected image file type"));
        }
    }
    Ok(())
}

impl Tree<'_> {
    pub(in crate::plan::native::bootstrap) fn resume(&self, from: &Path) -> io::Result<()> {
        self.load_gcc(from)?;
        self.image()
    }

    pub(super) fn load_gcc(&self, from: &Path) -> io::Result<()> {
        let src = from.join("root");
        for name in [
            "g4/bin/gcc",
            "compiler/bin/gcc",
            "bin/busybox",
            "bin/bc",
            "usr/bin/bash",
        ] {
            let file = src.join(name);
            if !file.is_symlink() && !file.is_file() {
                return Err(Error::other(format!("missing GCC checkpoint file {name}")));
            }
        }
        let root = self.0.join("out");
        fs::create_dir(&root)?;
        for dir in ["bin", "usr", "g4", "compiler"] {
            super::Input::Checkpoint.copy_tree(&src.join(dir), &root.join(dir))?;
        }
        for dir in [
            "work", "dev", "proc", "sys", "tmp", "etc", "build", "sources",
        ] {
            fs::create_dir(root.join(dir))?;
        }
        fs::create_dir_all(self.0.join("work"))
    }

    pub(super) fn kernel(&self) -> io::Result<()> {
        let work = self.0.join("work");
        fs::write(work.join("kernel"), include_str!("kernel"))?;
        fs::write(work.join("init.c"), include_str!("init.c"))?;
        let status = self
            .inside("/build")
            .args(["/usr/bin/bash", "/build/kernel"])
            .status()?;
        if !status.success() {
            return Err(Error::other(format!("kernel build failed ({status})")));
        }
        Ok(())
    }

    pub(super) fn image(&self) -> io::Result<()> {
        self.kernel()?;
        let work = self.0.join("work");
        let result = self.0.join("machine");
        fs::create_dir(&result)?;
        let boot = result.join("boot");
        fs::rename(work.join("boot"), &boot)?;
        let root = result.join("root");
        fs::rename(self.0.join("out"), &root)?;
        for dir in ["compiler", "g4"] {
            fs::remove_dir_all(root.join(dir))?;
        }
        fs::create_dir(root.join("root"))?;
        symlink("work/out", root.join("out"))?;
        fs::create_dir_all(root.join("recipe/root"))?;
        fs::write(root.join("recipe/root/rebuild"), include_str!("rebuild"))?;
        let mut pins = fs::File::create(root.join("recipe/archives"))?;
        for line in include_str!("../sources").lines() {
            let mut fields = line.split_whitespace();
            let hash = fields.next().ok_or_else(|| Error::other("missing hash"))?;
            let name = fields
                .next()
                .ok_or_else(|| Error::other("missing archive name"))?;
            writeln!(pins, "{hash}  {name}")?;
            fs::copy(
                self.0.join("sources").join(name),
                root.join("sources").join(name),
            )?;
        }
        self.pack()
    }

    pub(super) fn pack(&self) -> io::Result<()> {
        let boot = self.0.join("machine/boot");
        let root = self.0.join("machine/root");
        let mut archive = Cpio::new(GzEncoder::new(
            fs::File::create(boot.join("initramfs.gz"))?,
            Compression::fast(),
        ));
        append(&mut archive, &root, &root)?;
        archive.console()?;
        archive.finish()?.finish()?;
        Ok(())
    }
}
