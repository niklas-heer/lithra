//! Linux initramfs "newc" format. Offsets and all names include their padding.
use std::io::{self, Error, Write};

pub(in crate::plan) struct Cpio<W> {
    output: W,
    inode: u32,
}

impl<W: Write> Cpio<W> {
    pub const fn new(output: W) -> Self {
        Self { output, inode: 0 }
    }

    pub fn dir(&mut self, path: &str) -> io::Result<()> {
        self.entry(path, 0o040_755, 0, 0, &[])
    }

    pub fn console(&mut self) -> io::Result<()> {
        self.entry("dev/console", 0o020_600, 5, 1, &[])
    }

    pub fn file(&mut self, path: &str, data: &[u8], executable: bool) -> io::Result<()> {
        self.entry(
            path,
            if executable { 0o100_755 } else { 0o100_644 },
            0,
            0,
            data,
        )
    }

    pub fn finish(mut self) -> io::Result<W> {
        self.entry("TRAILER!!!", 0, 0, 0, &[])?;
        Ok(self.output)
    }

    pub(in crate::plan) fn entry(
        &mut self,
        name: &str,
        mode: u32,
        major: u32,
        minor: u32,
        data: &[u8],
    ) -> io::Result<()> {
        self.inode = self
            .inode
            .checked_add(1)
            .ok_or_else(|| Error::other("too many image files"))?;
        let size = u32::try_from(data.len()).map_err(Error::other)?;
        let namesize = u32::try_from(name.len().saturating_add(1)).map_err(Error::other)?;
        write!(self.output, "070701")?;
        for field in [
            self.inode, mode, 0, 0, 1, 0, size, 0, 0, major, minor, namesize, 0,
        ] {
            write!(self.output, "{field:08x}")?;
        }
        self.output.write_all(name.as_bytes())?;
        self.output.write_all(&[0])?;
        self.pad(110usize.saturating_add(name.len()).saturating_add(1))?;
        self.output.write_all(data)?;
        self.pad(data.len())
    }

    fn pad(&mut self, len: usize) -> io::Result<()> {
        for _ in 0..(len.wrapping_neg() & 3) {
            self.output.write_all(&[0])?;
        }
        Ok(())
    }
}
