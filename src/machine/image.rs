//! An ordinary static ELF followed by four sections, their lengths, a digest and a tag.
use lithra::capsule::Machine;
use std::{
    fs::File,
    io::{self, Error, Read, Seek, SeekFrom, Write},
    os::unix::fs::PermissionsExt,
    path::Path,
};

pub(super) const MAGIC: &[u8; 16] = b"LITHRA_MACHINE_1";
const LIMIT: u64 = 96 * 1024 * 1024;

pub fn load() -> io::Result<Option<Vec<u8>>> {
    if !super::STANDALONE {
        return Ok(None);
    }
    let mut file = File::open("/proc/self/exe")?;
    let mut tail = [0; 16];
    file.seek(SeekFrom::End(-16))?;
    file.read_exact(&mut tail)?;
    if &tail != MAGIC {
        return Ok(None);
    }
    file.rewind()?;
    let mut bytes = Vec::new();
    file.take(LIMIT.saturating_add(1)).read_to_end(&mut bytes)?;
    Ok(Some(bytes))
}

pub struct Image<'a> {
    pub runner: &'a [u8],
    pub kernel: &'a [u8],
    pub root: &'a [u8],
    pub compiler: &'a [u8],
    pub source: &'a str,
}

fn split(bytes: &[u8], count: usize) -> io::Result<(&[u8], &[u8])> {
    if count == 0 || count >= bytes.len() {
        return Err(Error::other("invalid machine section length"));
    }
    Ok(bytes.split_at(bytes.len().saturating_sub(count)))
}

impl Image<'_> {
    pub fn decode(bytes: &[u8]) -> io::Result<Image<'_>> {
        let data = bytes
            .strip_suffix(MAGIC)
            .ok_or_else(|| Error::other("missing machine trailer"))?;
        let (body, digest) = split(data, 32)?;
        if u64::try_from(bytes.len()).map_err(Error::other)? > LIMIT
            || blake3::hash(body).as_bytes() != digest
        {
            return Err(Error::other("damaged machine executable"));
        }
        let (mut prefix, lengths) = split(body, 16)?;
        let mut sections = [&[][..]; 4];
        for (section, len) in sections.iter_mut().zip(lengths.rchunks_exact(4)) {
            let count = u32::from_le_bytes(len.try_into().map_err(Error::other)?);
            (prefix, *section) = split(prefix, usize::try_from(count).map_err(Error::other)?)?;
        }
        let [recipe, compiler, root, kernel] = sections;
        let source = std::str::from_utf8(recipe).map_err(Error::other)?;
        Machine::parse(source)?;
        Ok(Image {
            runner: prefix,
            kernel,
            root,
            compiler,
            source,
        })
    }

    pub fn encode(&self) -> io::Result<Vec<u8>> {
        let sections = [
            self.kernel,
            self.root,
            self.compiler,
            self.source.as_bytes(),
        ];
        let mut out = self.runner.to_vec();
        for section in sections {
            out.extend_from_slice(section);
        }
        for section in sections {
            out.extend_from_slice(
                &u32::try_from(section.len())
                    .map_err(Error::other)?
                    .to_le_bytes(),
            );
        }
        out.extend_from_slice(blake3::hash(&out).as_bytes());
        out.extend_from_slice(MAGIC);
        if u64::try_from(out.len()).map_err(Error::other)? > LIMIT {
            return Err(Error::other("machine exceeds 96 MiB"));
        }
        Ok(out)
    }
}

pub fn publish(path: &Path, image: &[u8]) -> io::Result<()> {
    let mut file =
        tempfile::NamedTempFile::new_in(path.parent().unwrap_or_else(|| Path::new(".")))?;
    file.write_all(image)?;
    file.as_file()
        .set_permissions(std::fs::Permissions::from_mode(0o755))?;
    file.persist_noclobber(path)?;
    println!("Saved {}  blake3 {}", path.display(), blake3::hash(image));
    Ok(())
}
