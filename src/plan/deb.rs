//! Read the data member of a verified Debian binary archive. Skip control scripts.
use lzma_rust2::XzReader;
use std::{
    fs::File,
    io::{self, Error, Read, Seek, Take},
};

pub(super) fn data(mut file: File) -> io::Result<tar::Archive<XzReader<Take<File>>>> {
    let bad = || Error::other("expected a Debian archive with data.tar.xz");
    let mut magic = [0; 8];
    file.read_exact(&mut magic)?;
    if &magic != b"!<arch>\n" {
        return Err(bad());
    }
    loop {
        let mut header = [0; 60];
        file.read_exact(&mut header)?;
        let name = header.first_chunk::<16>().ok_or_else(bad)?;
        let size = str::from_utf8(header.get(48..58).ok_or_else(bad)?)
            .map_err(Error::other)?
            .trim()
            .parse::<u64>()
            .map_err(Error::other)?;
        if !header.ends_with(b"`\n") {
            return Err(bad());
        }
        if name == b"data.tar.xz     " {
            return Ok(tar::Archive::new(XzReader::new(file.take(size), false)));
        }
        let padded = size.checked_add(size & 1).ok_or_else(bad)?;
        file.seek_relative(i64::try_from(padded).map_err(Error::other)?)?;
    }
}
