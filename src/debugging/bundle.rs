//! Capture, verify, inspect and explicitly run tools from `.lithra` bug reports.

use super::model::{
    BUNDLE_FORMAT, BUNDLE_KIND, BoundedReader, DEV_FILE_NAME, HashReader, MANIFEST_NAME,
    MAX_BUNDLE_BYTES, MAX_BUNDLE_ENTRIES, MAX_MANIFEST_BYTES, MAX_RECEIPT_BYTES, MAX_RECIPE_BYTES,
    MAX_TOOL_ENTRIES, MAX_TOOL_FILE_BYTES, MAX_TOOLS_ARCHIVE_BYTES, MAX_UNPACKED_BYTES, Manifest,
    ManifestEntry, PlanView, RECEIPT_NAME, ReceiptView, STREAM_BUF_LEN, TOOLS_ARCHIVE_NAME,
    blake3_bytes, blake3_digest, check_output_destination, clean_relative_path, entry_size_limit,
    parent_dir, read_bounded, read_stream_bounded, valid_tool_name, validate_bundle_entry_path,
    validate_manifest, validate_receipt_bytes,
};
use flate2::read::GzDecoder;
use lithra::{Dev, Plan, Store};
use std::{
    collections::{BTreeMap, BTreeSet},
    env::{
        self,
        consts::{ARCH, OS},
    },
    ffi::OsString,
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    os::unix::fs::{PermissionsExt, symlink},
    path::{Component, Path},
    process::Command,
};
use tempfile::{NamedTempFile, TempDir};

pub(super) struct CaptureRequest<'a> {
    pub file: &'a Path,
    pub output: &'a Path,
    pub recipes: Option<&'a Path>,
    pub store: &'a Path,
    pub offline: bool,
}

pub(super) struct VerifiedBundle {
    pub manifest: Manifest,
    pub receipt_bytes: Vec<u8>,
    pub receipt: ReceiptView,
    pub plan: Plan,
    pub dev: Dev,
    pub custom_recipes: Vec<String>,
    pub tools_size: u64,
    pub tools_blake3: String,
    pub extracted_tools: Option<TempDir>,
}

pub(super) fn capture(req: &CaptureRequest<'_>, mut out: impl Write) -> Result<(), String> {
    check_output_destination(req.output, Some(req.store))?;

    // Read the declared dev.mr once into memory and evaluate that exact copy to eliminate TOCTOU.
    let dev_bytes = read_bounded(req.file, MAX_RECIPE_BYTES).map_err(|e| {
        if req.file.exists() {
            e
        } else {
            format!("{e}. Try lithra dev --init")
        }
    })?;
    let dev_source = String::from_utf8(dev_bytes.clone())
        .map_err(|e| format!("{}: invalid UTF-8: {e}", req.file.display()))?;
    let dev = Dev::parse(dev_source).map_err(|e| format!("{}: {e}", req.file.display()))?;

    let (plan, custom_recipes) = resolve_and_snapshot_recipes(&dev, req.recipes)?;

    let store = Store::open(req.store, req.offline).map_err(|e| e.to_string())?;
    check_output_destination(req.output, Some(req.store))?;

    let export_dir = tempfile::tempdir_in(parent_dir(req.output)).map_err(|e| e.to_string())?;
    let tools_path = export_dir.path().join(TOOLS_ARCHIVE_NAME);
    let receipt = store
        .export_with_receipt(plan, dev, &tools_path)
        .map_err(|e| e.to_string())?;
    let receipt_bytes = serde_json::to_vec_pretty(&receipt).map_err(|e| e.to_string())?;
    let (_, receipt_view, export_plan) = validate_receipt_bytes(&receipt_bytes)?;
    let root_output = receipt_view
        .outputs
        .get(&receipt_view.plan.root)
        .ok_or("missing root output in receipt")?
        .clone();

    drop(store);

    let (tools_size, tools_blake3, tools) = inspect_exported_tools(&tools_path, &export_plan)?;

    let mut entries = Vec::with_capacity(custom_recipes.len().saturating_add(3));
    entries.push(ManifestEntry {
        path: DEV_FILE_NAME.into(),
        size: u64::try_from(dev_bytes.len()).map_err(|e| e.to_string())?,
        blake3: blake3_bytes(&dev_bytes),
    });
    entries.push(ManifestEntry {
        path: RECEIPT_NAME.into(),
        size: u64::try_from(receipt_bytes.len()).map_err(|e| e.to_string())?,
        blake3: blake3_bytes(&receipt_bytes),
    });
    for (rel, bytes) in &custom_recipes {
        entries.push(ManifestEntry {
            path: rel.clone(),
            size: u64::try_from(bytes.len()).map_err(|e| e.to_string())?,
            blake3: blake3_bytes(bytes),
        });
    }
    entries.push(ManifestEntry {
        path: TOOLS_ARCHIVE_NAME.into(),
        size: tools_size,
        blake3: tools_blake3,
    });
    entries.sort_by(|a, b| a.path.cmp(&b.path));

    let manifest = Manifest {
        format: BUNDLE_FORMAT,
        kind: BUNDLE_KIND.into(),
        lithra_version: env!("CARGO_PKG_VERSION").into(),
        os: receipt_view.os.clone(),
        arch: receipt_view.arch.clone(),
        sdk: receipt_view.sdk.clone(),
        root_output,
        custom_recipes: req.recipes.is_some(),
        tools,
        entries,
    };
    validate_manifest(&manifest)?;
    let manifest_bytes = serde_json::to_vec_pretty(&manifest).map_err(|e| e.to_string())?;
    let manifest_len = u64::try_from(manifest_bytes.len()).map_err(|e| e.to_string())?;
    if manifest_len > MAX_MANIFEST_BYTES {
        return Err("generated manifest exceeds maximum allowed size".into());
    }

    let (bundle_size, bundle_digest) = write_bundle_file(
        req.output,
        &manifest_bytes,
        &receipt_bytes,
        &dev_bytes,
        &custom_recipes,
        &tools_path,
        tools_size,
    )?;

    writeln!(
        out,
        "Captured {} ({bundle_digest}, {bundle_size} bytes, {} packages, {}/{})",
        req.output.display(),
        receipt_view.plan.packages.len(),
        receipt_view.os,
        receipt_view.arch,
    )
    .map_err(|e| e.to_string())
}

type RecipeSnapshots = Vec<(String, Vec<u8>)>;

fn resolve_and_snapshot_recipes(
    dev: &Dev,
    recipes_dir: Option<&Path>,
) -> Result<(Plan, RecipeSnapshots), String> {
    let plan = dev.plan(recipes_dir)?;
    let Some(dir) = recipes_dir else {
        return Ok((plan, Vec::new()));
    };
    let plan_bytes = serde_json::to_vec(&plan).map_err(|e| e.to_string())?;
    let view: PlanView = serde_json::from_slice(&plan_bytes).map_err(|e| e.to_string())?;
    let staging = tempfile::tempdir().map_err(|e| e.to_string())?;
    let staged_recipes = staging.path().join("recipes");
    fs::create_dir(&staged_recipes).map_err(|e| e.to_string())?;
    let mut snapshots = Vec::new();
    for pkg in &view.packages {
        if pkg.name == view.root {
            continue;
        }
        let file_name = format!("{}.mr", pkg.name);
        let source_path = dir.join(&file_name);
        let bytes = read_bounded(&source_path, MAX_RECIPE_BYTES)?;
        fs::write(staged_recipes.join(&file_name), &bytes).map_err(|e| e.to_string())?;
        snapshots.push((format!("recipes/{file_name}"), bytes));
    }
    // Re-evaluate against only the snapshotted recipes so bundled bytes match the resolved plan.
    let verified_plan = dev.plan(Some(&staged_recipes))?;
    if verified_plan != plan {
        return Err("custom recipes changed during capture".into());
    }
    snapshots.sort_by(|a, b| a.0.cmp(&b.0));
    Ok((verified_plan, snapshots))
}

fn inspect_exported_tools(
    tools_path: &Path,
    expected_plan: &Plan,
) -> Result<(u64, String, Vec<String>), String> {
    let file = File::open(tools_path).map_err(|e| format!("{}: {e}", tools_path.display()))?;
    let hashed = HashReader::new(file, MAX_TOOLS_ARCHIVE_BYTES, TOOLS_ARCHIVE_NAME);
    let decoder = GzDecoder::new(hashed);
    let bounded = BoundedReader::new(decoder, MAX_UNPACKED_BYTES, TOOLS_ARCHIVE_NAME);
    let mut archive = tar::Archive::new(bounded);

    let mut tools = BTreeSet::new();
    let mut found_plan = false;
    let mut count = 0usize;
    let entries = archive.entries().map_err(|e| e.to_string())?;
    for item in entries {
        count = count
            .checked_add(1)
            .ok_or("exported tools archive entry count overflow")?;
        if count > MAX_TOOL_ENTRIES {
            return Err(format!(
                "exported tools archive exceeds {MAX_TOOL_ENTRIES} entries"
            ));
        }
        let entry = item.map_err(|e| e.to_string())?;
        let raw_path = entry.path().map_err(|e| e.to_string())?;
        let clean = clean_relative_path(&raw_path)?;
        let kind = entry.header().entry_type();
        let mode = entry.header().mode().map_err(|e| e.to_string())?;
        if clean == Path::new("share/lithra/plan.json") {
            let bytes = read_stream_bounded(entry, MAX_RECEIPT_BYTES, "share/lithra/plan.json")?;
            let inner_plan: Plan =
                serde_json::from_slice(&bytes).map_err(|e| format!("exported plan.json: {e}"))?;
            if inner_plan != *expected_plan {
                return Err("exported tools archive plan.json differs from resolved plan".into());
            }
            found_plan = true;
            continue;
        }
        if let Some(name) = bin_executable_name(&clean, kind, mode) {
            tools.insert(name);
        }
    }
    if !found_plan {
        return Err("exported tools archive is missing share/lithra/plan.json".into());
    }
    let decoder = archive.into_inner().into_inner();
    let hashed = decoder.into_inner();
    let (size, digest) = hashed.drain_and_finish().map_err(|e| e.to_string())?;
    Ok((size, digest, tools.into_iter().collect()))
}

fn bin_executable_name(path: &Path, kind: tar::EntryType, mode: u32) -> Option<String> {
    if !(kind.is_file() || kind.is_symlink()) {
        return None;
    }
    let mut components = path.components();
    let first = components.next()?;
    let second = components.next()?;
    if components.next().is_some() || first != Component::Normal("bin".as_ref()) {
        return None;
    }
    let Component::Normal(name_os) = second else {
        return None;
    };
    let name = name_os.to_str()?;
    if !valid_tool_name(name) {
        return None;
    }
    if kind.is_file() && (mode & 0o111) == 0 {
        return None;
    }
    Some(name.to_owned())
}

fn write_bundle_file(
    output: &Path,
    manifest_bytes: &[u8],
    receipt_bytes: &[u8],
    dev_bytes: &[u8],
    custom_recipes: &[(String, Vec<u8>)],
    tools_path: &Path,
    tools_size: u64,
) -> Result<(u64, String), String> {
    let tmp = NamedTempFile::new_in(parent_dir(output)).map_err(|e| e.to_string())?;
    let writer = HashWriter::new(tmp.as_file());
    let mut tar = tar::Builder::new(writer);
    tar.mode(tar::HeaderMode::Deterministic);
    tar.follow_symlinks(false);

    // Manifest is always first so readers can validate all following entries in one pass.
    append_bytes(&mut tar, MANIFEST_NAME, manifest_bytes)?;

    let mut ordered: BTreeMap<&str, &[u8]> = BTreeMap::new();
    ordered.insert(DEV_FILE_NAME, dev_bytes);
    ordered.insert(RECEIPT_NAME, receipt_bytes);
    for (rel, bytes) in custom_recipes {
        ordered.insert(rel.as_str(), bytes.as_slice());
    }
    for (name, bytes) in ordered {
        append_bytes(&mut tar, name, bytes)?;
    }

    let mut tools_file =
        File::open(tools_path).map_err(|e| format!("{}: {e}", tools_path.display()))?;
    let mut header = deterministic_header(tools_size)?;
    tar.append_data(&mut header, TOOLS_ARCHIVE_NAME, &mut tools_file)
        .map_err(|e| e.to_string())?;

    let mut writer = tar.into_inner().map_err(|e| e.to_string())?;
    writer.flush().map_err(|e| e.to_string())?;
    let (bundle_size, bundle_digest) = writer.finish();
    if bundle_size > MAX_BUNDLE_BYTES {
        return Err(format!(
            "bug report bundle exceeds maximum size of {MAX_BUNDLE_BYTES} bytes"
        ));
    }
    tmp.persist_noclobber(output)
        .map_err(|e| format!("{}: {}", output.display(), e.error))?;
    Ok((bundle_size, bundle_digest))
}

fn deterministic_header(size: u64) -> Result<tar::Header, String> {
    let mut header = tar::Header::new_gnu();
    header.set_entry_type(tar::EntryType::Regular);
    header.set_mode(0o644);
    header.set_uid(0);
    header.set_gid(0);
    header.set_mtime(0);
    header.set_size(size);
    header.set_cksum();
    let _ = header.size().map_err(|e| e.to_string())?;
    Ok(header)
}

fn append_bytes<W: Write>(
    tar: &mut tar::Builder<W>,
    path: &str,
    bytes: &[u8],
) -> Result<(), String> {
    let size = u64::try_from(bytes.len()).map_err(|e| e.to_string())?;
    let mut header = deterministic_header(size)?;
    tar.append_data(&mut header, path, bytes)
        .map_err(|e| e.to_string())
}

struct HashWriter<W> {
    inner: W,
    hasher: blake3::Hasher,
    bytes: u64,
}

impl<W: Write> HashWriter<W> {
    fn new(inner: W) -> Self {
        Self {
            inner,
            hasher: blake3::Hasher::new(),
            bytes: 0,
        }
    }

    fn finish(self) -> (u64, String) {
        (self.bytes, blake3_digest(self.hasher.finalize()))
    }
}

impl<W: Write> Write for HashWriter<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let n = self.inner.write(buf)?;
        let chunk = buf
            .get(..n)
            .ok_or_else(|| io::Error::other("invalid write slice"))?;
        self.hasher.update(chunk);
        let added = u64::try_from(n).map_err(io::Error::other)?;
        self.bytes = self
            .bytes
            .checked_add(added)
            .ok_or_else(|| io::Error::other("bundle byte count overflow"))?;
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

#[derive(Clone, Copy)]
enum LoadMode<'a> {
    InspectOnly,
    Run {
        task: Option<&'a str>,
        command: &'a [OsString],
    },
}

/// Verify every byte of a `.lithra` bundle in a single pass.
/// In `LoadMode::Run`, checks host compatibility and tool availability before safely
/// unpacking `tools.tar.gz` into a private `TempDir` and validating the extracted tree.
pub(super) fn load_verified_bundle(
    bundle_path: &Path,
    extract_tools: bool,
) -> Result<VerifiedBundle, String> {
    let mode = if extract_tools {
        LoadMode::Run {
            task: None,
            command: &[],
        }
    } else {
        LoadMode::InspectOnly
    };
    load_verified_bundle_with_mode(bundle_path, mode)
}

struct BundleParts {
    receipt_bytes: Vec<u8>,
    dev_bytes: Vec<u8>,
    recipe_files: BTreeMap<String, Vec<u8>>,
    tools_size: u64,
    tools_blake3: String,
    extracted_tools: Option<TempDir>,
}

fn load_verified_bundle_with_mode(
    bundle_path: &Path,
    mode: LoadMode<'_>,
) -> Result<VerifiedBundle, String> {
    let file = File::open(bundle_path).map_err(|e| format!("{}: {e}", bundle_path.display()))?;
    let meta = file
        .metadata()
        .map_err(|e| format!("{}: {e}", bundle_path.display()))?;
    if !meta.is_file() {
        return Err(format!(
            "{}: expected a regular file",
            bundle_path.display()
        ));
    }
    if meta.len() > MAX_BUNDLE_BYTES {
        return Err(format!(
            "{}: exceeds maximum allowed bundle size of {MAX_BUNDLE_BYTES} bytes",
            bundle_path.display()
        ));
    }

    let bounded = BoundedReader::new(file, MAX_BUNDLE_BYTES, "bundle");
    let mut archive = tar::Archive::new(bounded);
    let mut entries = archive
        .entries()
        .map_err(|e| format!("{}: invalid bundle archive: {e}", bundle_path.display()))?;

    let manifest = read_first_manifest(&mut entries, bundle_path)?;
    check_run_preflight(&manifest, mode)?;
    let parts = read_bundle_members(entries, bundle_path, &manifest, mode)?;

    let (_, receipt, plan) = validate_receipt_bytes(&parts.receipt_bytes)?;
    verify_manifest_matches_receipt(&manifest, &receipt)?;
    let dev = verify_dev_and_recipes(
        &parts.dev_bytes,
        &parts.recipe_files,
        &manifest,
        &receipt,
        &plan,
    )?;

    if let Some(dir) = &parts.extracted_tools {
        verify_extracted_tools(dir.path(), &plan, &manifest.tools)?;
    }

    Ok(VerifiedBundle {
        manifest,
        receipt_bytes: parts.receipt_bytes,
        receipt,
        plan,
        dev,
        custom_recipes: parts.recipe_files.into_keys().collect(),
        tools_size: parts.tools_size,
        tools_blake3: parts.tools_blake3,
        extracted_tools: parts.extracted_tools,
    })
}

fn read_first_manifest<R: Read>(
    entries: &mut tar::Entries<'_, R>,
    bundle_path: &Path,
) -> Result<Manifest, String> {
    let first = entries
        .next()
        .ok_or_else(|| format!("{}: empty bundle archive", bundle_path.display()))?
        .map_err(|e| format!("{}: {e}", bundle_path.display()))?;
    let first_path = clean_relative_path(&first.path().map_err(|e| e.to_string())?)?;
    if !first.header().entry_type().is_file() || first_path != Path::new(MANIFEST_NAME) {
        return Err("bundle must start with regular file manifest.json".into());
    }
    let manifest_bytes = read_stream_bounded(first, MAX_MANIFEST_BYTES, MANIFEST_NAME)?;
    let manifest: Manifest = serde_json::from_slice(&manifest_bytes)
        .map_err(|e| format!("invalid bundle manifest: {e}"))?;
    validate_manifest(&manifest)?;
    Ok(manifest)
}

fn check_run_preflight(manifest: &Manifest, mode: LoadMode<'_>) -> Result<(), String> {
    let LoadMode::Run { task, command } = mode else {
        return Ok(());
    };
    if manifest.os != OS || manifest.arch != ARCH {
        return Err(format!(
            "bundle tools were built for {}/{}, cannot run on {OS}/{ARCH} (inspection works on any host)",
            manifest.os, manifest.arch
        ));
    }
    // When running a direct `-- <tool>`, fail before unpacking if the tool is absent.
    if task.is_none()
        && let Some(first_arg) = command.first()
    {
        let name = first_arg
            .to_str()
            .ok_or("executable name must be valid UTF-8")?;
        if !valid_tool_name(name) {
            return Err(format!(
                "expected a bare included executable name, got {name:?}"
            ));
        }
        ensure_tool_declared(&manifest.tools, name)?;
    }
    Ok(())
}

fn read_bundle_members<R: Read>(
    entries: tar::Entries<'_, R>,
    bundle_path: &Path,
    manifest: &Manifest,
    mode: LoadMode<'_>,
) -> Result<BundleParts, String> {
    let declared: BTreeMap<&str, &ManifestEntry> = manifest
        .entries
        .iter()
        .map(|entry| (entry.path.as_str(), entry))
        .collect();

    let mut seen = BTreeSet::new();
    let mut receipt_bytes = None;
    let mut dev_bytes = None;
    let mut recipe_files: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    let mut extracted_tools = None;
    let mut tools_meta = None;
    let mut entry_count = 1usize;

    for item in entries {
        entry_count = entry_count
            .checked_add(1)
            .ok_or("bundle entry count overflow")?;
        if entry_count > MAX_BUNDLE_ENTRIES {
            return Err(format!("bundle exceeds {MAX_BUNDLE_ENTRIES} entries"));
        }
        let entry = item.map_err(|e| format!("{}: {e}", bundle_path.display()))?;
        if !entry.header().entry_type().is_file() {
            return Err("bundle may only contain regular files".into());
        }
        let clean = clean_relative_path(&entry.path().map_err(|e| e.to_string())?)?;
        let path_str = clean
            .to_str()
            .ok_or("bundle contains non-UTF-8 entry path")?
            .to_owned();
        validate_bundle_entry_path(&path_str, manifest.custom_recipes)?;
        let expected = declared
            .get(path_str.as_str())
            .ok_or_else(|| format!("undeclared bundle entry {path_str:?}"))?;
        if !seen.insert(path_str.clone()) {
            return Err(format!("duplicate bundle entry {path_str:?}"));
        }
        let limit = entry_size_limit(&path_str)?;
        if path_str == TOOLS_ARCHIVE_NAME {
            let (actual_size, actual_digest, maybe_dir) = if matches!(mode, LoadMode::Run { .. }) {
                let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
                let (size, digest) =
                    extract_and_hash_tools(entry, dir.path(), expected.size.min(limit))?;
                (size, digest, Some(dir))
            } else {
                let (size, digest) = hash_stream_only(entry, expected.size.min(limit))?;
                (size, digest, None)
            };
            if actual_size != expected.size || actual_digest != expected.blake3 {
                return Err(format!(
                    "integrity check failed for {TOOLS_ARCHIVE_NAME} (expected {}, got {actual_digest})",
                    expected.blake3
                ));
            }
            extracted_tools = maybe_dir;
            tools_meta = Some((actual_size, actual_digest));
        } else {
            let bytes = read_stream_bounded(entry, limit, &path_str)?;
            let actual_size = u64::try_from(bytes.len()).map_err(|e| e.to_string())?;
            let actual_digest = blake3_bytes(&bytes);
            if actual_size != expected.size || actual_digest != expected.blake3 {
                return Err(format!(
                    "integrity check failed for {path_str} (expected {}, got {actual_digest})",
                    expected.blake3
                ));
            }
            match path_str.as_str() {
                RECEIPT_NAME => receipt_bytes = Some(bytes),
                DEV_FILE_NAME => dev_bytes = Some(bytes),
                _ => {
                    recipe_files.insert(path_str, bytes);
                }
            }
        }
    }

    if seen.len() != declared.len() {
        let missing: Vec<&str> = declared
            .keys()
            .copied()
            .filter(|k| !seen.contains(*k))
            .collect();
        return Err(format!("missing bundle entries: {}", missing.join(", ")));
    }
    let (tools_size, tools_blake3) = tools_meta.ok_or("bundle missing tools.tar.gz")?;
    Ok(BundleParts {
        receipt_bytes: receipt_bytes.ok_or("bundle missing receipt.json")?,
        dev_bytes: dev_bytes.ok_or("bundle missing dev.mr")?,
        recipe_files,
        tools_size,
        tools_blake3,
        extracted_tools,
    })
}

fn ensure_tool_declared(tools: &[String], program: &str) -> Result<(), String> {
    if tools.iter().any(|t| t == program) {
        return Ok(());
    }
    Err(format!(
        "tool {program:?} is not included in this bundle (available tools: {})",
        if tools.is_empty() {
            "none".to_owned()
        } else {
            tools.join(", ")
        }
    ))
}

fn hash_stream_only<R: Read>(mut reader: R, limit: u64) -> Result<(u64, String), String> {
    let mut hasher = blake3::Hasher::new();
    let mut buf = vec![0u8; STREAM_BUF_LEN];
    let mut total = 0u64;
    loop {
        let n = reader.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        let added = u64::try_from(n).map_err(|e| e.to_string())?;
        total = total
            .checked_add(added)
            .ok_or("tools archive size overflow")?;
        if total > limit {
            return Err(format!(
                "{TOOLS_ARCHIVE_NAME}: exceeds expected size limit of {limit} bytes"
            ));
        }
        let chunk = buf.get(..n).ok_or("invalid read slice")?;
        hasher.update(chunk);
    }
    Ok((total, blake3_digest(hasher.finalize())))
}

fn extract_and_hash_tools<R: Read>(
    reader: R,
    dest_root: &Path,
    compressed_limit: u64,
) -> Result<(u64, String), String> {
    let hashed = HashReader::new(reader, compressed_limit, TOOLS_ARCHIVE_NAME);
    let decoder = GzDecoder::new(hashed);
    let bounded = BoundedReader::new(decoder, MAX_UNPACKED_BYTES, TOOLS_ARCHIVE_NAME);
    let mut archive = tar::Archive::new(bounded);

    let mut seen_paths = BTreeSet::new();
    let mut symlinks = Vec::new();
    let mut total_unpacked = 0u64;
    let mut entry_count = 0usize;

    let entries = archive
        .entries()
        .map_err(|e| format!("invalid tools.tar.gz: {e}"))?;
    for item in entries {
        entry_count = entry_count
            .checked_add(1)
            .ok_or("tools archive entry count overflow")?;
        if entry_count > MAX_TOOL_ENTRIES {
            return Err(format!("tools archive exceeds {MAX_TOOL_ENTRIES} entries"));
        }
        let mut entry = item.map_err(|e| format!("invalid tools.tar.gz entry: {e}"))?;
        let rel = clean_relative_path(&entry.path().map_err(|e| e.to_string())?)?;
        if !seen_paths.insert(rel.clone()) {
            return Err(format!(
                "duplicate entry in tools.tar.gz: {}",
                rel.display()
            ));
        }
        extract_tool_entry(
            &mut entry,
            dest_root,
            &rel,
            &mut total_unpacked,
            &mut symlinks,
        )?;
    }

    verify_extracted_symlinks(dest_root, &symlinks)?;
    let decoder = archive.into_inner().into_inner();
    let hashed = decoder.into_inner();
    hashed.drain_and_finish().map_err(|e| e.to_string())
}

fn extract_tool_entry<R: Read>(
    entry: &mut tar::Entry<'_, R>,
    dest_root: &Path,
    rel: &Path,
    total_unpacked: &mut u64,
    symlinks: &mut Vec<(std::path::PathBuf, std::path::PathBuf)>,
) -> Result<(), String> {
    let target = dest_root.join(rel);
    ensure_safe_parent_dirs(dest_root, rel)?;
    let kind = entry.header().entry_type();
    let mode = entry.header().mode().map_err(|e| e.to_string())? & 0o777;

    if kind.is_dir() {
        if let Ok(meta) = fs::symlink_metadata(&target) {
            if !meta.is_dir() {
                return Err(format!("path conflict extracting {}", rel.display()));
            }
        } else {
            fs::create_dir(&target).map_err(|e| e.to_string())?;
        }
        return fs::set_permissions(&target, fs::Permissions::from_mode(0o755))
            .map_err(|e| e.to_string());
    }
    if kind.is_file() {
        if entry.size() > MAX_TOOL_FILE_BYTES {
            return Err(format!(
                "file {} exceeds maximum size of {MAX_TOOL_FILE_BYTES} bytes",
                rel.display()
            ));
        }
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&target)
            .map_err(|e| format!("extract {}: {e}", rel.display()))?;
        let written = copy_bounded(entry, &mut file, MAX_TOOL_FILE_BYTES)?;
        *total_unpacked = total_unpacked
            .checked_add(written)
            .ok_or("unpacked size overflow")?;
        if *total_unpacked > MAX_UNPACKED_BYTES {
            return Err(format!(
                "tools archive exceeds maximum unpacked size of {MAX_UNPACKED_BYTES} bytes"
            ));
        }
        return fs::set_permissions(&target, fs::Permissions::from_mode(mode))
            .map_err(|e| e.to_string());
    }
    if kind.is_symlink() {
        let link_target = entry
            .link_name()
            .map_err(|e| e.to_string())?
            .ok_or_else(|| format!("missing symlink target for {}", rel.display()))?
            .into_owned();
        if !lexical_symlink_within_root(rel, &link_target) {
            return Err(format!(
                "unsafe symlink in tools.tar.gz: {} -> {}",
                rel.display(),
                link_target.display()
            ));
        }
        symlink(&link_target, &target)
            .map_err(|e| format!("extract symlink {}: {e}", rel.display()))?;
        symlinks.push((rel.to_path_buf(), target));
        return Ok(());
    }
    Err(format!(
        "unsupported entry type in tools.tar.gz: {}",
        rel.display()
    ))
}

fn verify_extracted_symlinks(
    dest_root: &Path,
    symlinks: &[(std::path::PathBuf, std::path::PathBuf)],
) -> Result<(), String> {
    if symlinks.is_empty() {
        return Ok(());
    }
    let canon_root = dest_root.canonicalize().map_err(|e| e.to_string())?;
    for (rel, path) in symlinks {
        let resolved = path
            .canonicalize()
            .map_err(|e| format!("broken symlink {}: {e}", rel.display()))?;
        if !resolved.starts_with(&canon_root) {
            return Err(format!(
                "symlink escapes extraction root: {}",
                rel.display()
            ));
        }
    }
    Ok(())
}

fn ensure_safe_parent_dirs(root: &Path, rel: &Path) -> Result<(), String> {
    let Some(parent) = rel.parent() else {
        return Ok(());
    };
    let mut current = root.to_path_buf();
    for comp in parent.components() {
        let Component::Normal(part) = comp else {
            return Err(format!("unsafe archive path: {}", rel.display()));
        };
        current.push(part);
        match fs::symlink_metadata(&current) {
            Ok(meta) => {
                if !meta.is_dir() {
                    return Err(format!(
                        "non-directory parent in tools.tar.gz: {}",
                        rel.display()
                    ));
                }
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                fs::create_dir(&current).map_err(|e| e.to_string())?;
                fs::set_permissions(&current, fs::Permissions::from_mode(0o755))
                    .map_err(|e| e.to_string())?;
            }
            Err(err) => return Err(err.to_string()),
        }
    }
    Ok(())
}

fn copy_bounded<R: Read, W: Write>(
    reader: &mut R,
    writer: &mut W,
    limit: u64,
) -> Result<u64, String> {
    let mut buf = vec![0u8; STREAM_BUF_LEN];
    let mut total = 0u64;
    loop {
        let n = reader.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        let added = u64::try_from(n).map_err(|e| e.to_string())?;
        total = total.checked_add(added).ok_or("file size overflow")?;
        if total > limit {
            return Err(format!("file exceeds maximum size of {limit} bytes"));
        }
        let chunk = buf.get(..n).ok_or("invalid read slice")?;
        writer.write_all(chunk).map_err(|e| e.to_string())?;
    }
    Ok(total)
}

fn lexical_symlink_within_root(rel: &Path, target: &Path) -> bool {
    if target.is_absolute() {
        return false;
    }
    let mut depth = 0usize;
    if let Some(parent) = rel.parent() {
        for comp in parent.components() {
            if matches!(comp, Component::Normal(_)) {
                depth = depth.saturating_add(1);
            }
        }
    }
    for comp in target.components() {
        match comp {
            Component::CurDir => {}
            Component::Normal(_) => depth = depth.saturating_add(1),
            Component::ParentDir => {
                let Some(next) = depth.checked_sub(1) else {
                    return false;
                };
                depth = next;
            }
            Component::RootDir | Component::Prefix(_) => return false,
        }
    }
    true
}

fn verify_manifest_matches_receipt(
    manifest: &Manifest,
    receipt: &ReceiptView,
) -> Result<(), String> {
    if receipt.plan.root != "dev" || receipt.development.is_none() {
        return Err("bug report receipt must describe a native dev.mr project".into());
    }
    if manifest.os != receipt.os || manifest.arch != receipt.arch || manifest.sdk != receipt.sdk {
        return Err("bundle manifest platform or SDK disagrees with receipt.json".into());
    }
    let root_output = receipt
        .outputs
        .get(&receipt.plan.root)
        .ok_or("receipt missing root output")?;
    if manifest.root_output != *root_output {
        return Err("bundle manifest root output digest disagrees with receipt.json".into());
    }
    Ok(())
}

fn verify_dev_and_recipes(
    dev_bytes: &[u8],
    recipe_files: &BTreeMap<String, Vec<u8>>,
    manifest: &Manifest,
    receipt: &ReceiptView,
    receipt_plan: &Plan,
) -> Result<Dev, String> {
    let dev_source = String::from_utf8(dev_bytes.to_vec())
        .map_err(|e| format!("bundled dev.mr is not valid UTF-8: {e}"))?;
    let dev =
        Dev::parse(dev_source).map_err(|e| format!("bundled dev.mr failed evaluation: {e}"))?;

    let expected_dev_json = serde_json::to_value(
        receipt
            .development
            .as_ref()
            .ok_or("receipt missing development section")?,
    )
    .map_err(|e| e.to_string())?;
    let actual_dev_json = serde_json::to_value(&dev).map_err(|e| e.to_string())?;
    if actual_dev_json != expected_dev_json {
        return Err("bundled dev.mr does not evaluate to receipt.json".into());
    }

    let temp_recipes = if manifest.custom_recipes {
        let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
        let expected_pkgs: BTreeSet<&str> = receipt
            .plan
            .packages
            .iter()
            .filter(|p| p.name != receipt.plan.root)
            .map(|p| p.name.as_str())
            .collect();
        if recipe_files.len() != expected_pkgs.len() {
            return Err("bundled custom recipes do not match receipt packages".into());
        }
        for (rel, bytes) in recipe_files {
            let file_name = rel
                .strip_prefix("recipes/")
                .ok_or_else(|| format!("invalid recipe entry {rel:?}"))?;
            let pkg_name = file_name
                .strip_suffix(".mr")
                .ok_or_else(|| format!("invalid recipe entry {rel:?}"))?;
            if !expected_pkgs.contains(pkg_name) {
                return Err(format!("unrelated recipe {rel:?} in bundle"));
            }
            fs::write(dir.path().join(file_name), bytes).map_err(|e| e.to_string())?;
        }
        Some(dir)
    } else {
        if !recipe_files.is_empty() {
            return Err("unexpected custom recipes in bundle".into());
        }
        None
    };

    let actual_plan = dev
        .plan(temp_recipes.as_ref().map(TempDir::path))
        .map_err(|e| format!("bundled recipes failed plan resolution: {e}"))?;
    if actual_plan != *receipt_plan {
        return Err("bundled recipes do not resolve to the plan in receipt.json".into());
    }
    Ok(dev)
}

fn verify_extracted_tools(
    root: &Path,
    expected_plan: &Plan,
    expected_tools: &[String],
) -> Result<(), String> {
    let plan_bytes = read_bounded(&root.join("share/lithra/plan.json"), MAX_RECEIPT_BYTES)
        .map_err(|e| format!("extracted tools missing share/lithra/plan.json: {e}"))?;
    let inner_plan: Plan =
        serde_json::from_slice(&plan_bytes).map_err(|e| format!("invalid tools plan.json: {e}"))?;
    if inner_plan != *expected_plan {
        return Err("extracted tools archive plan.json differs from receipt.json".into());
    }

    let bin_dir = root.join("bin");
    if !bin_dir.is_dir() {
        return Err("extracted tools archive has no bin/ directory".into());
    }
    let canon_root = root.canonicalize().map_err(|e| e.to_string())?;
    let mut found = BTreeSet::new();
    for item in fs::read_dir(&bin_dir).map_err(|e| e.to_string())? {
        let item = item.map_err(|e| e.to_string())?;
        let name = item
            .file_name()
            .into_string()
            .map_err(|_| "non-UTF-8 executable name in bin/".to_owned())?;
        let canon = item.path().canonicalize().map_err(|e| e.to_string())?;
        if !canon.starts_with(&canon_root) {
            return Err(format!("tool {name:?} escapes extracted bundle root"));
        }
        let meta = fs::metadata(&canon).map_err(|e| e.to_string())?;
        if meta.is_file() && (meta.permissions().mode() & 0o111) != 0 {
            found.insert(name);
        }
    }
    let expected_set: BTreeSet<String> = expected_tools.iter().cloned().collect();
    if found != expected_set {
        return Err("extracted tools in bin/ do not match bundle manifest".into());
    }
    Ok(())
}

pub(super) fn inspect(
    bundle_path: &Path,
    receipt_only: bool,
    mut out: impl Write,
) -> Result<(), String> {
    let verified = load_verified_bundle(bundle_path, false)?;
    if receipt_only {
        out.write_all(&verified.receipt_bytes)
            .map_err(|e| e.to_string())?;
        if !verified.receipt_bytes.ends_with(b"\n") {
            writeln!(out).map_err(|e| e.to_string())?;
        }
        return Ok(());
    }
    write_inspection_summary(bundle_path, &verified, &mut out)
}

fn write_inspection_summary(
    bundle_path: &Path,
    verified: &VerifiedBundle,
    out: &mut impl Write,
) -> Result<(), String> {
    let compatible = verified.receipt.os == OS && verified.receipt.arch == ARCH;
    writeln!(out, "Verified {}", bundle_path.display()).map_err(|e| e.to_string())?;
    writeln!(out, "  lithra:   {}", verified.manifest.lithra_version).map_err(|e| e.to_string())?;
    writeln!(
        out,
        "  platform: {}/{} ({})",
        verified.receipt.os,
        verified.receipt.arch,
        if compatible {
            "compatible with this host"
        } else {
            "incompatible with this host; inspect only"
        }
    )
    .map_err(|e| e.to_string())?;
    writeln!(
        out,
        "  sdk:      {}",
        verified
            .receipt
            .sdk
            .as_deref()
            .unwrap_or("none (host tools)")
    )
    .map_err(|e| e.to_string())?;
    writeln!(
        out,
        "  tools:    {} ({} bytes, {})",
        if verified.manifest.tools.is_empty() {
            "(none)".to_owned()
        } else {
            verified.manifest.tools.join(", ")
        },
        verified.tools_size,
        verified.tools_blake3
    )
    .map_err(|e| e.to_string())?;
    if !verified.custom_recipes.is_empty() {
        writeln!(out, "  recipes:  {}", verified.custom_recipes.join(", "))
            .map_err(|e| e.to_string())?;
    }
    writeln!(out, "\nPackages:").map_err(|e| e.to_string())?;
    writeln!(out, "{}", verified.plan.tree()).map_err(|e| e.to_string())?;
    writeln!(out, "\nOutputs:").map_err(|e| e.to_string())?;
    for pkg in &verified.receipt.plan.packages {
        if let Some(hash) = verified.receipt.outputs.get(&pkg.name) {
            writeln!(out, "  {:<16} {hash}", pkg.name).map_err(|e| e.to_string())?;
        }
    }
    if let Some(dev) = &verified.receipt.development
        && !dev.tasks.is_empty()
    {
        writeln!(out, "\nTasks (not executed):").map_err(|e| e.to_string())?;
        for task in &dev.tasks {
            let cmd = serde_json::to_string(&task.command).map_err(|e| e.to_string())?;
            writeln!(out, "  {:<16} {cmd}", task.name).map_err(|e| e.to_string())?;
        }
    }
    writeln!(
        out,
        "\nNo commands were executed. Pass --task <name> or -- <tool> [args...] to run verified included tools."
    )
    .map_err(|e| e.to_string())
}

pub(super) fn run_tool(
    bundle_path: &Path,
    task: Option<&str>,
    command: &[OsString],
) -> Result<(), String> {
    let (mut cmd, _guard) = prepare_tool_command(bundle_path, task, command)?;
    let program = cmd.get_program().to_os_string();
    let status = cmd
        .status()
        .map_err(|e| format!("cannot run {}: {e}", Path::new(&program).display()))?;
    if !status.success() {
        return Err(format!(
            "{} exited with {status}",
            Path::new(&program).display()
        ));
    }
    Ok(())
}

fn prepare_tool_command(
    bundle_path: &Path,
    task: Option<&str>,
    command: &[OsString],
) -> Result<(Command, TempDir), String> {
    let mut verified =
        load_verified_bundle_with_mode(bundle_path, LoadMode::Run { task, command })?;
    if verified.receipt.os != OS || verified.receipt.arch != ARCH {
        return Err(format!(
            "bundle tools were built for {}/{}, cannot run on {OS}/{ARCH} (inspection works on any host)",
            verified.receipt.os, verified.receipt.arch
        ));
    }
    let (program, args) = resolve_requested_command(&verified.dev, task, command)?;
    ensure_tool_declared(&verified.manifest.tools, &program)?;

    let temp = verified
        .extracted_tools
        .take()
        .ok_or("failed to unpack verified tools")?;
    let root = temp.path().canonicalize().map_err(|e| e.to_string())?;
    let bin = root.join("bin");
    let executable = bin
        .join(&program)
        .canonicalize()
        .map_err(|e| format!("tool {program:?} missing from verified bundle bin/: {e}"))?;
    if !executable.starts_with(&root) || !executable.is_file() {
        return Err(format!(
            "tool {program:?} does not resolve to a file inside the verified bundle"
        ));
    }
    let path_env = env::join_paths(
        std::iter::once(bin).chain(env::var_os("PATH").iter().flat_map(env::split_paths)),
    )
    .map_err(|e| e.to_string())?;

    let mut cmd = Command::new(executable);
    cmd.args(args)
        .env("PATH", path_env)
        .env("LITHRA_ROOT", &root);
    Ok((cmd, temp))
}

fn resolve_requested_command(
    dev: &Dev,
    task: Option<&str>,
    command: &[OsString],
) -> Result<(String, Vec<OsString>), String> {
    let mut argv = Vec::new();
    if let Some(name) = task {
        argv.extend(dev.task(name)?.iter().map(OsString::from));
    }
    argv.extend(command.iter().cloned());
    let (first, rest) = argv.split_first().ok_or("no tool or task requested")?;
    let program = first
        .to_str()
        .ok_or("executable name must be valid UTF-8")?;
    if !valid_tool_name(program) {
        return Err(format!(
            "expected a bare included executable name, got {program:?}"
        ));
    }
    Ok((program.to_owned(), rest.to_vec()))
}
