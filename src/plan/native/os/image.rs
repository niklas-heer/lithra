use super::{
    Error, Lock, Path, PathBuf, Store, System, checked, fs, io, packages, parent, sandbox,
};
use crate::plan::{native::archive::checksum, system::cpio::Cpio};
use flate2::{Compression, write::GzEncoder};
use std::{
    fs::File,
    io::{Read, Write},
    os::unix::fs::PermissionsExt,
    process::Command,
};

const INIT: &[u8] = include_bytes!("init");

/// A frozen set of build inputs shared by a development shell, VM and signed cache.
pub struct Project {
    sys: System,
    lock: Lock,
    inputs: Vec<(String, Vec<u8>)>,
    key: String,
    env_key: String,
}

impl Project {
    /// Snapshot declared source files and bind their contents to the settings and pins.
    ///
    /// # Errors
    /// Rejects stale locks, symlinks, missing sources and paths outside this project.
    pub fn open(path: &Path, sys: System) -> io::Result<Self> {
        let lock = Lock::read(path, &sys)?;
        let base = parent(path).canonicalize()?;
        let mut inputs = Vec::new();
        let mut h = blake3::Hasher::new_derive_key("lithra system builder v1");

        h.update(include_bytes!("image.rs"));
        h.update(include_bytes!("packages.rs"));
        h.update(include_bytes!("assemble"));
        h.update(include_bytes!("../../deb.rs"));
        h.update(&serde_json::to_vec(&(&sys.sources, &sys.build, &lock))?);
        for file in &sys.sources {
            let path = base.join(file);
            if file.split('/').any(|p| matches!(p, "" | "." | ".."))
                || path.canonicalize()? != path
                || !path.is_file()
            {
                return Err(Error::other(format!("invalid source {file}")));
            }
            let bytes = fs::read(path)?;
            h.update(blake3::hash(&bytes).as_bytes());
            inputs.push((file.clone(), bytes));
        }
        let env_key = h.finalize().to_hex().to_string();
        h.update(INIT);
        h.update(&serde_json::to_vec(&sys)?);
        Ok(Self {
            env_key,
            sys,
            lock,
            inputs,
            key: h.finalize().to_hex().to_string(),
        })
    }

    /// The content key identifies a build request across machines.
    #[must_use]
    pub fn key(&self) -> &str {
        &self.key
    }

    #[must_use]
    pub const fn system(&self) -> &System {
        &self.sys
    }

    fn entry(&self, store: &Store) -> PathBuf {
        store.root.join("store").join(format!("{}-os", self.key))
    }

    fn root(&self, store: &Store) -> io::Result<PathBuf> {
        let entry = store.root.join(format!("dev-{}", self.env_key));
        let path = entry.join("root");
        if entry.try_exists()? {
            if path.canonicalize()? != path
                || tree(&path, blake3::Hasher::new())?
                    .finalize()
                    .to_hex()
                    .as_str()
                    != fs::read_to_string(entry.join("digest"))?
            {
                return Err(Error::other("damaged development environment"));
            }
            return Ok(path);
        }
        let tmp = tempfile::tempdir_in(&store.root)?;
        let work = tmp.path();
        let root = packages::install(store, &self.lock, work)?;
        let sources = work.join("src");
        fs::create_dir(&sources)?;
        for (name, data) in &self.inputs {
            let file = sources.join(name);
            fs::create_dir_all(parent(&file))?;
            File::create_new(file)?.write_all(data)?;
        }
        let output = work.join("out");
        fs::create_dir(&output)?;
        for dir in ["src", "out", "work", "opt/project"] {
            let path = root.join(dir);
            if path.canonicalize()? != path || !path.is_dir() {
                return Err(Error::other("invalid project mount point"));
            }
        }
        for step in &self.sys.build {
            checked(
                sandbox(&root, false)
                    .arg("--ro-bind")
                    .arg(&sources)
                    .arg("/src")
                    .arg("--bind")
                    .arg(&output)
                    .args(["/out", "--chdir", "/src", "/bin/sh", "-ec", step]),
            )?;
        }
        fs::rename(output, root.join("opt/project"))?;
        let stage = work.join("stage");
        fs::create_dir(&stage)?;
        let hash = tree(&root, blake3::Hasher::new())?.finalize();
        fs::write(stage.join("digest"), hash.to_hex().as_bytes())?;
        fs::rename(root, stage.join("root"))?;
        fs::rename(stage, entry)?;
        Ok(path)
    }

    /// Enter the verified environment with a read-only project mount and no network.
    ///
    /// # Errors
    /// Fails if a dependency, the build, or the sandbox is unavailable.
    pub fn dev(&self, store: &Store, dir: &Path) -> io::Result<Command> {
        let mut cmd = sandbox(&self.root(store)?, false);
        cmd.arg("--ro-bind").arg(dir.canonicalize()?).args([
            "/work",
            "--chdir",
            "/work",
            "--setenv",
            "PATH",
            "/opt/project/bin:/usr/bin:/bin:/usr/sbin:/sbin",
        ]);
        Ok(cmd)
    }

    /// Reuse a verified image or assemble one from locked packages.
    ///
    /// # Errors
    /// Stops on damaged inputs or image assembly errors.
    pub fn build(&self, store: &Store) -> io::Result<PathBuf> {
        let out = self.entry(store).join("out");
        if out.try_exists()? {
            store.verify(&out)?;
            return Ok(out);
        }
        let root = self.root(store)?;
        let tmp = tempfile::tempdir_in(&store.root)?;
        let image = tmp.path().join("image");
        fs::create_dir(&image)?;
        let file = File::create(image.join("initramfs.gz"))?;
        let mut writer = tree(&root, GzEncoder::new(file, Compression::fast()))?;
        let mut archive = Cpio::new(&mut writer);
        archive.file("init", INIT, true)?;
        archive.console()?;
        self.settings(&mut archive)?;
        kernel(
            store,
            &image,
            &mut archive,
            self.sys.network || self.sys.desktop,
        )?;
        archive.finish()?;
        writer.finish()?;
        self.publish(store, &image)
    }

    pub(super) fn publish(&self, store: &Store, image: &Path) -> io::Result<PathBuf> {
        let tmp = tempfile::tempdir_in(&store.root)?;
        let stage = tmp.path().join("entry");
        fs::create_dir(&stage)?;
        let out = stage.join("out");
        fs::rename(image, &out)?;
        fs::write(
            out.join("system.json"),
            serde_json::to_vec_pretty(&self.sys)?,
        )?;
        fs::write(
            out.join("system.lock"),
            serde_json::to_vec_pretty(&self.lock)?,
        )?;
        fs::write(stage.join("digest"), checksum(&out)?)?;
        let entry = self.entry(store);
        if entry.try_exists()? {
            store.verify(&entry.join("out"))?;
            if fs::read(stage.join("digest"))? != fs::read(entry.join("digest"))? {
                return Err(Error::other("same inputs produced different outputs"));
            }
        } else {
            fs::rename(stage, &entry)?;
        }
        Ok(entry.join("out"))
    }

    /// Switch the local boot profile to this verified image.
    ///
    /// # Errors
    /// Refuses unmanaged links or corrupt images.
    pub fn activate(&self, store: &Store, link: &Path) -> io::Result<()> {
        store.check_destination(link)?;
        let out = self.entry(store).join("out");
        store.verify(&out)?;
        store.switch(link, &out)
    }

    fn settings(&self, a: &mut Cpio<impl Write>) -> io::Result<()> {
        a.dir("etc/lithra")?;
        let mut write =
            |name: &str, text: &str| a.file(&format!("etc/lithra/{name}"), text.as_bytes(), false);
        write("hostname", &self.sys.hostname)?;
        write("users", &lines(&self.sys.users))?;
        write("checks", &lines(&self.sys.checks))?;
        if self.sys.network {
            write("network", "")?;
        }
        let mut order = String::new();
        for service in &self.sys.services {
            let item = format!("service-{}", service.name);
            order.push_str(&item);
            order.push('\n');
            let dir = format!("etc/lithra/{item}");
            let retries = service.retries.to_string();
            a.dir(&dir)?;
            for (file, value) in [
                ("user", &service.user),
                ("run", &service.run),
                ("ready", &service.ready),
                ("retries", &retries),
            ] {
                a.file(&format!("{dir}/{file}"), value.as_bytes(), false)?;
            }
        }
        a.file("etc/lithra/order", order.as_bytes(), false)
    }
}

fn lines(values: &[String]) -> String {
    let mut result = String::new();
    for value in values {
        result.push_str(value);
        result.push('\n');
    }
    result
}

fn kernel(store: &Store, dir: &Path, archive: &mut Cpio<impl Write>, net: bool) -> io::Result<()> {
    let path = store.fetch(packages::KERNEL, packages::KERNEL_HASH)?;
    let mut tar = crate::plan::deb::data(File::open(path)?)?;
    for entry in tar.entries()? {
        let mut file = entry?;
        let path = file.path()?.into_owned();
        if path == Path::new("./boot/vmlinuz-6.12.117+deb13-cloud-amd64") {
            io::copy(&mut file, &mut File::create(dir.join("vmlinuz"))?)?;
        } else if let Some(name) = path
            .file_name()
            .and_then(|s| s.to_str())
            .and_then(|s| s.strip_suffix(".ko.xz"))
            && (name == "virtio_blk"
                || (net && matches!(name, "virtio_net" | "net_failover" | "failover")))
        {
            let mut data = Vec::new();
            lzma_rust2::XzReader::new(file, false).read_to_end(&mut data)?;
            archive.file(&format!("etc/lithra/{name}.ko"), &data, false)?;
        }
    }
    fs::metadata(dir.join("vmlinuz"))?;
    Ok(())
}

fn tree<W: Write>(root: &Path, output: W) -> io::Result<W> {
    let mut archive = Cpio::new(output);
    walk(&mut archive, root, root)?;
    archive.finish()
}

fn walk(a: &mut Cpio<impl Write>, root: &Path, dir: &Path) -> io::Result<()> {
    let mut entries = fs::read_dir(dir)?.collect::<Result<Vec<_>, _>>()?;
    entries.sort_by_key(fs::DirEntry::file_name);
    for entry in entries {
        let path = entry.path();
        let name = path
            .strip_prefix(root)
            .map_err(Error::other)?
            .to_str()
            .ok_or_else(|| Error::other("non-UTF8 file in root"))?;
        let ty = entry.file_type()?;
        if ty.is_symlink() {
            a.entry(
                name,
                0o120_777,
                0,
                0,
                fs::read_link(path.clone())?.as_os_str().as_encoded_bytes(),
            )?;
        } else {
            let mode = entry.metadata()?.permissions().mode() & 0o7777;
            if ty.is_dir() {
                a.entry(name, 0o040_000 | mode, 0, 0, &[])?;
                walk(a, root, &path)?;
            } else if ty.is_file() {
                a.entry(name, 0o100_000 | mode, 0, 0, &fs::read(&path)?)?;
            } else {
                return Err(Error::other("unexpected device or socket in system"));
            }
        }
    }
    Ok(())
}

impl Project {
    /// Rebuild with an empty output store and compare both boot files.
    ///
    /// # Errors
    /// Missing pinned inputs or any difference fails the check.
    pub fn reproduce(&self, store: &Store) -> io::Result<()> {
        let expected = self.build(store)?;
        let tmp = tempfile::tempdir_in(&store.root)?;
        let replay = Store::open(tmp.path(), true)?;
        for hash in self
            .lock
            .packages
            .iter()
            .map(|p| p.sha256.as_str())
            .chain([self.lock.base.as_str(), self.lock.kernel.as_str()])
        {
            use base64::Engine as _;
            use sha2::Digest as _;
            let file = super::super::ID.encode(sha2::Sha256::digest(hash));
            fs::hard_link(
                store.root.join("downloads").join(&file),
                replay.root.join("downloads").join(file),
            )?;
        }
        let actual = self.build(&replay)?;
        for file in ["vmlinuz", "initramfs.gz"] {
            if super::super::file_hash(&expected.join(file))?
                != super::super::file_hash(&actual.join(file))?
            {
                return Err(Error::other(format!("rebuild differs in {file}")));
            }
        }
        Ok(())
    }
}

impl Store {
    /// Resolve a managed boot profile even when the working recipe is broken.
    ///
    /// # Errors
    /// Refuses unverified, non-system and missing generations.
    pub fn profile(&self, link: &Path) -> io::Result<(PathBuf, System)> {
        let dir = fs::read_link(link)?;
        self.verify(&dir)?;
        let sys: System = serde_json::from_slice(&fs::read(dir.join("system.json"))?)?;
        sys.validate()?;
        Ok((dir, sys))
    }
}
