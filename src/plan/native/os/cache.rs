//! A signed cache entry contains exactly two files, never a remotely supplied path.
use super::{Error, Path, PathBuf, Project, Store, fs, io};
use crate::plan::native::{build::download, file_hash};
use ring::{
    rand::SystemRandom,
    signature::{self, Ed25519KeyPair, KeyPair},
};
use std::{
    fs::File,
    io::{Read, Write},
    os::unix::fs::OpenOptionsExt,
};

const FILES: [&str; 2] = ["vmlinuz", "initramfs.gz"];

/// Generate a PKCS#8 private key and a raw Ed25519 public key.
///
/// # Errors
/// Neither destination may exist.
pub fn keygen(secret: &Path, public: &Path) -> io::Result<()> {
    let der = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new())
        .map_err(|_| Error::other("key generation failed"))?;
    let key = Ed25519KeyPair::from_pkcs8(der.as_ref())
        .map_err(|_| Error::other("invalid Ed25519 secret key"))?;
    let mut private = File::options()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(secret)?;
    private.write_all(der.as_ref())?;
    File::create_new(public)?.write_all(key.public_key().as_ref())
}

fn message(key: &str, dir: &Path) -> io::Result<Vec<u8>> {
    let mut data = format!("lithra boot cache v1\n{key}\n").into_bytes();
    for file in FILES {
        data.extend_from_slice(&file_hash(&dir.join(file))?);
    }
    Ok(data)
}

fn receive(source: &str, dir: &Path, file: &str, offline: bool) -> io::Result<()> {
    let dst = dir.join(file);
    if source.starts_with("https://") {
        if offline {
            return Err(Error::other("offline: cannot use a remote cache"));
        }
        download(&format!("{source}/{file}"), &File::create(dst)?)
    } else {
        fs::copy(Path::new(source).join(file), dst)?;
        Ok(())
    }
}

impl Project {
    /// Write a signed generation into a local or shared cache directory.
    ///
    /// # Errors
    /// Requires a valid key and a fresh destination.
    pub fn push(&self, store: &Store, dir: &Path, secret: &Path) -> io::Result<()> {
        let signer = Ed25519KeyPair::from_pkcs8(&fs::read(secret)?)
            .map_err(|_| Error::other("invalid Ed25519 secret key"))?;
        let out = self.build(store)?;
        store.check_destination(dir)?;
        fs::create_dir_all(dir)?;
        let tmp = tempfile::tempdir_in(dir)?;
        for name in FILES {
            fs::copy(out.join(name), tmp.path().join(name))?;
        }
        let sig = signer.sign(&message(self.key(), tmp.path())?);
        fs::write(tmp.path().join("signature"), sig.as_ref())?;
        fs::rename(tmp.path(), dir.join(self.key()))
    }

    /// Verify the expected project and both image digests before publishing any output.
    ///
    /// # Errors
    /// Returns an error on a cache miss, signature mismatch, or output conflict.
    pub fn pull(&self, store: &Store, source: &str, public: &Path) -> io::Result<PathBuf> {
        let src = format!("{}/{}", source.trim_end_matches('/'), self.key());
        let tmp = tempfile::tempdir_in(&store.root)?;
        let dir = tmp.path().join("image");
        fs::create_dir(&dir)?;
        let key = fs::read(public)?;
        let verifier = signature::UnparsedPublicKey::new(&signature::ED25519, key);
        receive(&src, tmp.path(), "signature", store.offline)?;
        let mut sig = Vec::new();
        File::open(tmp.path().join("signature"))?
            .take(65)
            .read_to_end(&mut sig)?;
        for name in FILES {
            receive(&src, &dir, name, store.offline)?;
        }
        verifier
            .verify(&message(self.key(), &dir)?, &sig)
            .map_err(|_| Error::other("untrusted cache signature or mismatched system image"))?;
        self.publish(store, &dir)
    }
}
