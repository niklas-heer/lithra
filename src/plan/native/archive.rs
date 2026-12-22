//! Verify stored trees with BLAKE3. Keep deterministic tar exports and legacy SHA-256 checks.
use super::{HashWriter, ID, Plan, Store, file_hash, parent};
use base64::{Engine, engine::general_purpose::STANDARD};
use sha2::{Digest, Sha256};
use std::{
    ffi::OsStr,
    fs::{self, File},
    io::{self, Error, Read, Write},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering},
    thread,
};

const BLAKE3_PREFIX: &str = "blake3-";
const DIGEST_V2_FILE: &str = "digest.b3";
const TREE_DOMAIN: &[u8] = b"lithra-tree-v1\0";
const READ_BUF_LEN: usize = 16 * 1024;
const PARALLEL_FILE_THRESHOLD: usize = 4;
const MAX_WORKERS: usize = 8;

enum TreeEntry {
    Dir { rel: PathBuf, mode: u32 },
    File { rel: PathBuf, task: usize },
    Symlink { rel: PathBuf, target: PathBuf },
}

struct FileHash {
    mode: u32,
    size: u64,
    digest: blake3::Hash,
}

fn archive<W: Write>(root: &Path, writer: W, legacy: bool) -> io::Result<tar::Builder<W>> {
    let mut tar = tar::Builder::new(writer);
    // Physical holes vary between filesystems. Only the legacy store digest
    // needs tar's historical GNU sparse encoding. Ship ordinary files.
    tar.sparse(legacy);
    tar.mode(tar::HeaderMode::Deterministic);
    tar.follow_symlinks(false);
    append(&mut tar, root, Path::new(""), Path::new(""))?;
    Ok(tar)
}

fn append<W: Write>(
    tar: &mut tar::Builder<W>,
    root: &Path,
    dir: &Path,
    prefix: &Path,
) -> io::Result<()> {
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
        tar.append_path_with_name(entry.path(), prefix.join(&path))?;
        if kind.is_dir() {
            append(tar, root, &path, prefix)?;
        }
    }
    Ok(())
}

fn walk_tree(
    root: &Path,
    canonical_root: Option<&Path>,
    dir: &Path,
    entries: &mut Vec<TreeEntry>,
    files: &mut Vec<PathBuf>,
) -> io::Result<()> {
    let mut items = fs::read_dir(root.join(dir))?.collect::<io::Result<Vec<_>>>()?;
    items.sort_by_key(fs::DirEntry::file_name);
    for entry in items {
        let rel = dir.join(entry.file_name());
        let full = entry.path();
        let kind = entry.file_type()?;
        if kind.is_symlink() {
            let target = fs::read_link(&full)?;
            if let Some(root) = canonical_root
                && (target.is_absolute() || !full.canonicalize()?.starts_with(root))
            {
                return Err(Error::other(format!("external symlink: {}", rel.display())));
            }
            entries.push(TreeEntry::Symlink { rel, target });
        } else if kind.is_dir() {
            let mode = entry.metadata()?.permissions().mode() & 0o7777;
            entries.push(TreeEntry::Dir {
                rel: rel.clone(),
                mode,
            });
            walk_tree(root, canonical_root, &rel, entries, files)?;
        } else if kind.is_file() {
            let task = files.len();
            files.push(full);
            entries.push(TreeEntry::File { rel, task });
        } else {
            return Err(Error::other("unexpected special file in output"));
        }
    }
    Ok(())
}

fn hash_file(path: &Path, buf: &mut [u8]) -> io::Result<FileHash> {
    let mut file = File::open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(Error::other("unexpected special file in output"));
    }
    let mode = meta.permissions().mode() & 0o7777;
    let mut hasher = blake3::Hasher::new();
    let mut total = 0u64;
    loop {
        let read = file.read(buf)?;
        if read == 0 {
            break;
        }
        let chunk = buf
            .get(..read)
            .ok_or_else(|| Error::other("invalid read size"))?;
        hasher.update(chunk);
        total = total.saturating_add(u64::try_from(read).map_err(Error::other)?);
    }
    Ok(FileHash {
        mode,
        size: total,
        digest: hasher.finalize(),
    })
}

// Claim tasks in reverse order so binaries in the root toolkit start early.
// Each worker keeps one scratch buffer. Results stay in the original order.
fn parallel<T: Sync, R: Send + Sync>(
    tasks: &[T],
    process: impl Fn(&T, &mut [u8]) -> io::Result<R> + Sync,
) -> Vec<Option<io::Result<R>>> {
    let count = tasks.len();
    let workers = if count < PARALLEL_FILE_THRESHOLD {
        1
    } else {
        thread::available_parallelism()
            .map_or(1, usize::from)
            .min(MAX_WORKERS)
            .min(count)
    };
    let remaining = AtomicUsize::new(count);
    let results: Vec<_> = (0..count).map(|_| std::sync::OnceLock::new()).collect();
    let work = || {
        let mut buf = [0u8; READ_BUF_LEN];
        while let Ok(pos) =
            remaining.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_sub(1))
        {
            let idx = pos.saturating_sub(1);
            if let (Some(task), Some(slot)) = (tasks.get(idx), results.get(idx)) {
                slot.get_or_init(|| process(task, &mut buf));
            }
        }
    };
    thread::scope(|scope| {
        for _ in 1..workers {
            // The caller can finish the queue if the OS refuses more threads.
            if thread::Builder::new().spawn_scoped(scope, work).is_err() {
                break;
            }
        }
        work();
    });
    results
        .into_iter()
        .map(std::sync::OnceLock::into_inner)
        .collect()
}

fn update_os(hasher: &mut blake3::Hasher, value: &OsStr) -> io::Result<()> {
    let bytes = value.as_encoded_bytes();
    let len = u64::try_from(bytes.len()).map_err(Error::other)?;
    hasher.update(&len.to_le_bytes());
    hasher.update(bytes);
    Ok(())
}

fn finish_tree_hash(
    entries: &[TreeEntry],
    file_hashes: &mut [Option<io::Result<FileHash>>],
) -> io::Result<String> {
    let mut root_digest = blake3::Hasher::new();
    root_digest.update(TREE_DOMAIN);
    for entry in entries {
        match entry {
            TreeEntry::Dir { rel, mode } => {
                root_digest.update(b"D");
                update_os(&mut root_digest, rel.as_os_str())?;
                root_digest.update(&mode.to_le_bytes());
            }
            TreeEntry::File { rel, task } => {
                let info = file_hashes
                    .get_mut(*task)
                    .and_then(Option::take)
                    .ok_or_else(|| Error::other("missing file hash"))??;
                root_digest.update(b"F");
                update_os(&mut root_digest, rel.as_os_str())?;
                root_digest.update(&info.mode.to_le_bytes());
                root_digest.update(&info.size.to_le_bytes());
                root_digest.update(info.digest.as_bytes());
            }
            TreeEntry::Symlink { rel, target } => {
                root_digest.update(b"L");
                update_os(&mut root_digest, rel.as_os_str())?;
                update_os(&mut root_digest, target.as_os_str())?;
            }
        }
    }
    Ok(format!(
        "{BLAKE3_PREFIX}{}",
        ID.encode(root_digest.finalize().as_bytes())
    ))
}

pub(in crate::plan) fn checksum(out: &Path) -> io::Result<String> {
    tree_checksum(out, Some(&out.canonicalize()?))
}

// Absolute links in a guest resolve inside its root. Hash the link text only.
// Package outputs must still resolve every link within the package itself.
pub(super) fn sdk_checksum(root: &Path) -> io::Result<String> {
    tree_checksum(root, None)
}

fn tree_checksum(out: &Path, canonical: Option<&Path>) -> io::Result<String> {
    let mut entries = Vec::new();
    let mut files = Vec::new();
    walk_tree(out, canonical, Path::new(""), &mut entries, &mut files)?;
    let mut hashes = parallel(&files, |path, buf| hash_file(path, buf));
    finish_tree_hash(&entries, &mut hashes)
}

fn legacy_checksum(out: &Path) -> io::Result<String> {
    let hash = archive(out, HashWriter(Sha256::new()), true)?.into_inner()?;
    Ok(ID.encode(hash.0.finalize()))
}

fn read_upgraded_digest(out: &Path, legacy_digest: &str) -> Option<String> {
    if legacy_digest.contains('\n') {
        return None;
    }
    let text = fs::read_to_string(out.with_file_name(DIGEST_V2_FILE)).ok()?;
    let (bound, b3) = text.split_once('\n')?;
    (bound == legacy_digest && b3.starts_with(BLAKE3_PREFIX) && !b3.contains('\n'))
        .then(|| b3.to_owned())
}

fn write_upgraded_digest(out: &Path, legacy_digest: &str, b3_digest: &str) -> io::Result<()> {
    if legacy_digest.contains('\n') {
        return Ok(());
    }
    let Some(entry_dir) = out.parent() else {
        return Ok(());
    };
    let mut tmp = tempfile::NamedTempFile::new_in(entry_dir)?;
    write!(tmp, "{legacy_digest}\n{b3_digest}")?;
    tmp.persist(entry_dir.join(DIGEST_V2_FILE))
        .map_err(|e| e.error)?;
    Ok(())
}

fn damaged(out: &Path) -> Error {
    Error::other(format!("unmanaged or damaged output: {}", out.display()))
}

struct FastEntry<'a> {
    index: usize,
    out: &'a Path,
    expected_b3: String,
    tree: io::Result<Vec<TreeEntry>>,
}

struct LegacyEntry<'a> {
    index: usize,
    out: &'a Path,
    expected_legacy: &'a str,
}

fn verify_legacy_one(item: &LegacyEntry<'_>, buf: &mut [u8]) -> io::Result<()> {
    if legacy_checksum(item.out)? != item.expected_legacy {
        return Err(damaged(item.out));
    }
    // Migration already runs in parallel across packages. Do not start a
    // second pool per package while computing the initial BLAKE3 digest.
    let mut tree = Vec::new();
    let mut files = Vec::new();
    walk_tree(
        item.out,
        Some(item.out),
        Path::new(""),
        &mut tree,
        &mut files,
    )?;
    let mut hashes: Vec<_> = files
        .iter()
        .map(|path| Some(hash_file(path, buf)))
        .collect();
    let b3 = finish_tree_hash(&tree, &mut hashes)?;
    write_upgraded_digest(item.out, item.expected_legacy, &b3)
}

pub(super) fn verify_entries(entries: &[(&Path, &str)]) -> Vec<io::Result<()>> {
    let mut results: Vec<Option<io::Result<()>>> = (0..entries.len()).map(|_| None).collect();
    let mut fast = Vec::new();
    let mut legacy = Vec::new();
    let mut files = Vec::new();

    for (index, &(out, expected)) in entries.iter().enumerate() {
        let expected_b3 = if expected.starts_with(BLAKE3_PREFIX) {
            Some(expected.to_owned())
        } else {
            read_upgraded_digest(out, expected)
        };
        if let Some(expected_b3) = expected_b3 {
            let mut tree = Vec::new();
            let walk =
                walk_tree(out, Some(out), Path::new(""), &mut tree, &mut files).map(|()| tree);
            fast.push(FastEntry {
                index,
                out,
                expected_b3,
                tree: walk,
            });
        } else {
            legacy.push(LegacyEntry {
                index,
                out,
                expected_legacy: expected,
            });
        }
    }

    if !fast.is_empty() {
        let mut hashes = parallel(&files, |path, buf| hash_file(path, buf));
        for item in fast {
            let outcome = match item.tree {
                Ok(tree) => finish_tree_hash(&tree, &mut hashes).and_then(|actual| {
                    if actual == item.expected_b3 {
                        Ok(())
                    } else {
                        Err(damaged(item.out))
                    }
                }),
                Err(err) => Err(err),
            };
            if let Some(slot) = results.get_mut(item.index) {
                *slot = Some(outcome);
            }
        }
    }

    if !legacy.is_empty() {
        for (item, result) in legacy.iter().zip(parallel(&legacy, verify_legacy_one)) {
            if let Some(slot) = results.get_mut(item.index) {
                *slot = result;
            }
        }
    }

    results
        .into_iter()
        .map(|slot| slot.unwrap_or_else(|| Err(Error::other("verification worker failed"))))
        .collect()
}

impl Store {
    /// Write a gzip-compressed tar archive without replacing an existing file.
    ///
    /// # Errors
    /// Fails if the build or the archive cannot be completed.
    pub fn export(&self, plan: &Plan, file: &Path) -> io::Result<()> {
        self.write_archive(plan, file, None)
    }

    /// Bundle one source guest and its bootstrap cache for use on another Linux host.
    ///
    /// # Errors
    /// Requires a static x86-64 Linux CLI, a source guest, verified inputs and a new filename.
    pub fn export_offline(&self, plan: &Plan, file: &Path) -> io::Result<()> {
        let [pkg] = plan.packages.as_slice() else {
            return Err(Error::other(
                "--with-inputs requires a single source system",
            ));
        };
        let super::Build::Forge(forge) = &pkg.build else {
            return Err(Error::other(
                "--with-inputs requires a source system (try export forge)",
            ));
        };
        if !cfg!(all(
            target_os = "linux",
            target_arch = "x86_64",
            target_env = "musl",
            target_feature = "crt-static"
        )) {
            return Err(Error::other(
                "--with-inputs requires the static CLI (mise run build-static)",
            ));
        }
        self.write_archive(plan, file, Some(forge))
    }

    fn write_archive(
        &self,
        plan: &Plan,
        file: &Path,
        kit: Option<&crate::plan::Forge>,
    ) -> io::Result<()> {
        self.check_destination(file)?;
        let out = self.realize(plan)?;
        self.write_verified_archive(plan, file, kit, &out)
    }

    pub(super) fn write_verified_archive(
        &self,
        plan: &Plan,
        file: &Path,
        kit: Option<&crate::plan::Forge>,
        out: &Path,
    ) -> io::Result<()> {
        use flate2::{Compression, write::GzEncoder};
        let tmp = tempfile::NamedTempFile::new_in(parent(file))?;
        let writer = GzEncoder::new(tmp.as_file(), Compression::fast());
        let tar = if let Some(forge) = kit {
            let mut tar = tar::Builder::new(writer);
            tar.mode(tar::HeaderMode::Deterministic);
            tar.follow_symlinks(false);
            let dir = Path::new("lithra-forge");
            tar.append_path_with_name(std::env::current_exe()?, dir.join("lithra"))?;
            tar.append_path_with_name(out.join("share/lithra/plan.json"), dir.join("plan.json"))?;
            let readme = include_bytes!("../forge/kit.txt");
            let mut header = tar::Header::new_gnu();
            header.set_mode(0o644);
            header.set_size(u64::try_from(readme.len()).map_err(Error::other)?);
            header.set_cksum();
            tar.append_data(&mut header, dir.join("README.txt"), &readme[..])?;
            let cache = dir.join(".lithra");
            // Copy only this entry and the exact archive set. No links, prior
            // generations, build logs or other projects' downloads belong here.
            let prefix = cache.join(out.strip_prefix(&self.root).map_err(Error::other)?);
            append(&mut tar, out, Path::new(""), &prefix)?;
            tar.append_path_with_name(
                out.with_file_name("digest"),
                prefix.with_file_name("digest"),
            )?;
            forge.append_downloads(self, &mut tar, &cache)?;
            let sdk = forge.sdk(self)?;
            let dest = cache.join(sdk.strip_prefix(&self.root).map_err(Error::other)?);
            append(&mut tar, &sdk, Path::new(""), &dest)?;
            tar.append_path_with_name(sdk.with_file_name("digest"), dest.with_file_name("digest"))?;
            tar
        } else {
            let mut tar = archive(out, writer, false)?;
            self.notices(plan, &mut tar)?;
            tar
        };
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

#[test]
fn export_does_not_depend_on_sparse_file_allocation() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("tool");
    let size = 1024 * 1024;
    std::fs::File::create(&path).unwrap().set_len(size).unwrap();
    let bytes = || {
        archive(dir.path(), Vec::new(), false)
            .unwrap()
            .into_inner()
            .unwrap()
    };
    let sparse = bytes();
    std::fs::write(&path, vec![0; usize::try_from(size).unwrap()]).unwrap();
    assert_eq!(sparse, bytes());
    let mut tar = tar::Archive::new(sparse.as_slice());
    let entry = tar.entries().unwrap().next().unwrap().unwrap();
    assert!(entry.header().entry_type().is_file());
    assert_eq!(entry.size(), size);
}
