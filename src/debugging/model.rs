//! Shared data types, limits and validation helpers for portable bug reports.

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD as ID};
use lithra::{Plan, Receipt};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    io::{self, Read},
    path::{Component, Path, PathBuf},
};

pub(super) const BUNDLE_FORMAT: u32 = 1;
pub(super) const BUNDLE_KIND: &str = "lithra-bug-report";
pub(super) const MANIFEST_NAME: &str = "manifest.json";
pub(super) const RECEIPT_NAME: &str = "receipt.json";
pub(super) const DEV_FILE_NAME: &str = "dev.mr";
pub(super) const TOOLS_ARCHIVE_NAME: &str = "tools.tar.gz";

pub(super) const MAX_MANIFEST_BYTES: u64 = 64 * 1024;
pub(super) const MAX_RECEIPT_BYTES: u64 = 4 * 1024 * 1024;
pub(super) const MAX_RECIPE_BYTES: u64 = 256 * 1024;
pub(super) const MAX_PACKAGES: usize = 256;
pub(super) const MAX_BUNDLE_ENTRIES: usize = 512;
pub(super) const MAX_TOOLS_ARCHIVE_BYTES: u64 = 512 * 1024 * 1024;
pub(super) const MAX_BUNDLE_BYTES: u64 = 528 * 1024 * 1024;
pub(super) const MAX_UNPACKED_BYTES: u64 = 1024 * 1024 * 1024;
pub(super) const MAX_TOOL_FILE_BYTES: u64 = 256 * 1024 * 1024;
pub(super) const MAX_TOOL_ENTRIES: usize = 16_384;
pub(super) const STREAM_BUF_LEN: usize = 64 * 1024;

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Manifest {
    pub format: u32,
    pub kind: String,
    pub lithra_version: String,
    pub os: String,
    pub arch: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sdk: Option<String>,
    pub root_output: String,
    pub custom_recipes: bool,
    pub tools: Vec<String>,
    pub entries: Vec<ManifestEntry>,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct ManifestEntry {
    pub path: String,
    pub size: u64,
    pub blake3: String,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct ReceiptView {
    pub format: u32,
    pub os: String,
    pub arch: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sdk: Option<String>,
    pub plan: PlanView,
    pub development: Option<DevView>,
    pub outputs: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct PlanView {
    pub format: u32,
    pub root: String,
    pub packages: Vec<PackageView>,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct PackageView {
    pub name: String,
    pub version: String,
    pub dependencies: Vec<String>,
    pub build: BuildView,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub(super) enum BuildView {
    Configure(SourceView),
    CMake(SourceView),
    Meson(SourceView),
    Python(ScriptView),
    Node(ScriptView),
    Make(MakeView),
    Cargo(CrateView),
    Go(ModuleView),
    Toolkit,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct ScriptView {
    pub url: String,
    pub sha256: String,
    pub binary: String,
    pub entry: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub npm_lock: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct MakeView {
    pub url: String,
    pub sha256: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub prepare: Vec<String>,
    pub configure: Vec<String>,
    pub args: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub finish: Vec<String>,
    pub files: std::collections::BTreeMap<String, String>,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct SourceView {
    pub url: String,
    pub sha256: String,
    pub configure: Vec<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub fixed_prefix: bool,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct CrateView {
    pub url: String,
    pub sha256: String,
    pub binary: String,
    pub features: Vec<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct ModuleView {
    pub url: String,
    pub sha256: String,
    pub binary: String,
    pub ldflags: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub directory: String,
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub proxy: std::collections::BTreeMap<String, String>,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct DevView {
    pub packages: Vec<String>,
    pub tasks: Vec<TaskView>,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct TaskView {
    pub name: String,
    pub command: Vec<String>,
}

impl BuildView {
    #[must_use]
    pub(super) const fn kind(&self) -> &'static str {
        match self {
            Self::CMake(_) => "cmake",
            Self::Meson(_) => "meson",
            Self::Python(_) => "python",
            Self::Node(_) => "node",
            Self::Make(_) => "make",
            Self::Configure(_) => "source",
            Self::Cargo(_) => "cargo",
            Self::Go(_) => "go",
            Self::Toolkit => "toolkit",
        }
    }
}

impl PlanView {
    #[must_use]
    pub(super) fn find(&self, name: &str) -> Option<&PackageView> {
        self.packages.iter().find(|pkg| pkg.name == name)
    }
}

#[must_use]
pub(super) fn blake3_bytes(bytes: &[u8]) -> String {
    format!("blake3-{}", ID.encode(blake3::hash(bytes).as_bytes()))
}

#[must_use]
pub(super) fn blake3_digest(hash: blake3::Hash) -> String {
    format!("blake3-{}", ID.encode(hash.as_bytes()))
}

#[must_use]
pub(super) fn valid_name(name: &str) -> bool {
    name.starts_with(|c: char| c.is_ascii_alphanumeric())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

#[must_use]
pub(super) fn valid_blake3(digest: &str) -> bool {
    digest.strip_prefix("blake3-").is_some_and(|encoded| {
        encoded.len() == 43
            && ID
                .decode(encoded)
                .is_ok_and(|bytes| bytes.len() == blake3::OUT_LEN)
    })
}

pub(super) fn read_bounded(path: &Path, limit: u64) -> Result<Vec<u8>, String> {
    let file = File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let meta = file
        .metadata()
        .map_err(|e| format!("{}: {e}", path.display()))?;
    if !meta.is_file() {
        return Err(format!("{}: expected a regular file", path.display()));
    }
    if meta.len() > limit {
        return Err(format!(
            "{}: exceeds maximum allowed size of {limit} bytes",
            path.display()
        ));
    }
    let mut bytes = Vec::new();
    let max_read = limit.saturating_add(1);
    file.take(max_read)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    let read_len = u64::try_from(bytes.len()).map_err(|e| e.to_string())?;
    if read_len > limit {
        return Err(format!(
            "{}: exceeds maximum allowed size of {limit} bytes",
            path.display()
        ));
    }
    Ok(bytes)
}

pub(super) fn read_stream_bounded<R: Read>(
    reader: R,
    limit: u64,
    label: &str,
) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    let max_read = limit.saturating_add(1);
    reader
        .take(max_read)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("{label}: {e}"))?;
    let read_len = u64::try_from(bytes.len()).map_err(|e| e.to_string())?;
    if read_len > limit {
        return Err(format!(
            "{label}: exceeds maximum allowed size of {limit} bytes"
        ));
    }
    Ok(bytes)
}

/// Validate a relative archive path and normalize away leading `./` segments.
pub(super) fn clean_relative_path(raw: &Path) -> Result<PathBuf, String> {
    let mut out = PathBuf::new();
    for component in raw.components() {
        match component {
            Component::Normal(part) => {
                if part.as_encoded_bytes().contains(&0) {
                    return Err(format!("invalid archive path: {}", raw.display()));
                }
                out.push(part);
            }
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(format!("unsafe archive path: {}", raw.display()));
            }
        }
    }
    if out.as_os_str().is_empty() {
        return Err(format!("empty archive path: {}", raw.display()));
    }
    Ok(out)
}

pub(super) fn validate_receipt_bytes(bytes: &[u8]) -> Result<(Receipt, ReceiptView, Plan), String> {
    let receipt: Receipt =
        serde_json::from_slice(bytes).map_err(|e| format!("invalid receipt: {e}"))?;
    let view: ReceiptView =
        serde_json::from_slice(bytes).map_err(|e| format!("unsupported native receipt: {e}"))?;
    validate_receipt_view(&view)?;
    let plan_bytes = serde_json::to_vec(&view.plan).map_err(|e| e.to_string())?;
    let plan: Plan =
        serde_json::from_slice(&plan_bytes).map_err(|e| format!("invalid plan in receipt: {e}"))?;
    Ok((receipt, view, plan))
}

pub(super) fn validate_receipt_view(view: &ReceiptView) -> Result<(), String> {
    if view.format != 1 {
        return Err(format!("unsupported receipt format {}", view.format));
    }
    if view.os.is_empty()
        || view.arch.is_empty()
        || view.os.chars().any(char::is_control)
        || view.arch.chars().any(char::is_control)
    {
        return Err("invalid platform fields in receipt".into());
    }
    if let Some(sdk) = &view.sdk
        && !valid_blake3(sdk)
    {
        return Err("invalid SDK digest in receipt".into());
    }
    if view.plan.format != 1
        || view.plan.packages.is_empty()
        || view.plan.packages.len() > MAX_PACKAGES
    {
        return Err("invalid plan format or package count in receipt".into());
    }
    let mut seen = BTreeSet::new();
    for pkg in &view.plan.packages {
        if !valid_name(&pkg.name) || pkg.version.is_empty() || !seen.insert(pkg.name.as_str()) {
            return Err(format!("invalid or duplicate package {:?}", pkg.name));
        }
        for dep in &pkg.dependencies {
            if !seen.contains(dep.as_str()) {
                return Err(format!(
                    "missing or out-of-order dependency {dep:?} for {}",
                    pkg.name
                ));
            }
        }
        let Some(output) = view.outputs.get(&pkg.name) else {
            return Err(format!("missing output digest for {}", pkg.name));
        };
        if output.is_empty() || output.chars().any(char::is_control) {
            return Err(format!("invalid output digest for {}", pkg.name));
        }
    }
    if view.outputs.len() != view.plan.packages.len() {
        return Err("receipt outputs do not match package set".into());
    }
    if !seen.contains(view.plan.root.as_str()) {
        return Err(format!(
            "receipt root {:?} missing from plan",
            view.plan.root
        ));
    }
    Ok(())
}

pub(super) fn validate_manifest(manifest: &Manifest) -> Result<(), String> {
    if manifest.format != BUNDLE_FORMAT || manifest.kind != BUNDLE_KIND {
        return Err(format!(
            "unsupported bug report format {} ({})",
            manifest.format, manifest.kind
        ));
    }
    if manifest.lithra_version.is_empty()
        || manifest.lithra_version.chars().any(char::is_control)
        || manifest.os.is_empty()
        || manifest.arch.is_empty()
        || manifest.os.chars().any(char::is_control)
        || manifest.arch.chars().any(char::is_control)
    {
        return Err("invalid metadata in bundle manifest".into());
    }
    if let Some(sdk) = &manifest.sdk
        && !valid_blake3(sdk)
    {
        return Err("invalid SDK digest in bundle manifest".into());
    }
    if manifest.root_output.is_empty() || manifest.root_output.chars().any(char::is_control) {
        return Err("invalid root output digest in bundle manifest".into());
    }
    let mut seen_tools = BTreeSet::new();
    for tool in &manifest.tools {
        if !valid_tool_name(tool) || !seen_tools.insert(tool.as_str()) {
            return Err(format!(
                "invalid or duplicate tool name {tool:?} in manifest"
            ));
        }
    }
    if manifest.entries.is_empty() || manifest.entries.len() >= MAX_BUNDLE_ENTRIES {
        return Err("invalid entry count in bundle manifest".into());
    }
    let mut seen_paths = BTreeSet::new();
    let mut has_receipt = false;
    let mut has_dev = false;
    let mut has_tools = false;
    for entry in &manifest.entries {
        if !seen_paths.insert(entry.path.as_str()) {
            return Err(format!("duplicate manifest entry {:?}", entry.path));
        }
        if !valid_blake3(&entry.blake3) {
            return Err(format!("invalid BLAKE3 digest for {:?}", entry.path));
        }
        validate_bundle_entry_path(&entry.path, manifest.custom_recipes)?;
        let limit = entry_size_limit(&entry.path)?;
        if entry.size > limit {
            return Err(format!(
                "manifest entry {:?} exceeds size limit of {limit} bytes",
                entry.path
            ));
        }
        match entry.path.as_str() {
            RECEIPT_NAME => has_receipt = true,
            DEV_FILE_NAME => has_dev = true,
            TOOLS_ARCHIVE_NAME => has_tools = true,
            _ => {}
        }
    }
    if !has_receipt || !has_dev || !has_tools {
        return Err(
            "incomplete bundle manifest (requires receipt.json, dev.mr, tools.tar.gz)".into(),
        );
    }
    Ok(())
}

pub(super) fn valid_tool_name(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && !name.contains(['/', '\\', '\0'])
        && !name.chars().any(char::is_control)
}

pub(super) fn validate_bundle_entry_path(path: &str, allow_recipes: bool) -> Result<(), String> {
    if matches!(path, RECEIPT_NAME | DEV_FILE_NAME | TOOLS_ARCHIVE_NAME) {
        return Ok(());
    }
    if allow_recipes
        && let Some(rest) = path.strip_prefix("recipes/")
        && let Some(pkg) = rest.strip_suffix(".mr")
        && valid_name(pkg)
        && pkg != "dev"
    {
        return Ok(());
    }
    Err(format!("unexpected bundle entry {path:?}"))
}

pub(super) fn entry_size_limit(path: &str) -> Result<u64, String> {
    match path {
        RECEIPT_NAME => Ok(MAX_RECEIPT_BYTES),
        DEV_FILE_NAME => Ok(MAX_RECIPE_BYTES),
        TOOLS_ARCHIVE_NAME => Ok(MAX_TOOLS_ARCHIVE_BYTES),
        other
            if other
                .strip_prefix("recipes/")
                .and_then(|rest| rest.strip_suffix(".mr"))
                .is_some_and(valid_name) =>
        {
            Ok(MAX_RECIPE_BYTES)
        }
        other => Err(format!("unexpected bundle entry {other:?}")),
    }
}

pub(super) fn parent_dir(path: &Path) -> &Path {
    path.parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
}

pub(super) fn check_output_destination(
    output: &Path,
    store_root: Option<&Path>,
) -> Result<(), String> {
    if std::fs::symlink_metadata(output).is_ok() {
        return Err(format!(
            "refusing to overwrite existing path {}",
            output.display()
        ));
    }
    let dir = parent_dir(output)
        .canonicalize()
        .map_err(|e| format!("{}: {e}", parent_dir(output).display()))?;
    if let Some(store) = store_root
        && let Ok(canon_store) = store.canonicalize()
        && ["store", "downloads", "previous", "sdk"]
            .iter()
            .any(|sub| dir.starts_with(canon_store.join(sub)))
    {
        return Err("refusing to write inside the package store".into());
    }
    Ok(())
}

/// Streaming reader that hashes every read byte with BLAKE3 and enforces a byte limit.
pub(super) struct HashReader<R> {
    inner: R,
    hasher: blake3::Hasher,
    bytes: u64,
    limit: u64,
    label: String,
}

impl<R: Read> HashReader<R> {
    pub(super) fn new(inner: R, limit: u64, label: impl Into<String>) -> Self {
        Self {
            inner,
            hasher: blake3::Hasher::new(),
            bytes: 0,
            limit,
            label: label.into(),
        }
    }

    pub(super) fn drain_and_finish(mut self) -> io::Result<(u64, String)> {
        let mut discard = [0u8; 4096];
        while self.read(&mut discard)? > 0 {}
        Ok((self.bytes, blake3_digest(self.hasher.finalize())))
    }
}

impl<R: Read> Read for HashReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buf)?;
        if n == 0 {
            return Ok(0);
        }
        let added = u64::try_from(n).map_err(io::Error::other)?;
        let next = self
            .bytes
            .checked_add(added)
            .ok_or_else(|| io::Error::other(format!("{}: byte count overflow", self.label)))?;
        if next > self.limit {
            return Err(io::Error::other(format!(
                "{}: exceeds maximum allowed size of {} bytes",
                self.label, self.limit
            )));
        }
        let chunk = buf
            .get(..n)
            .ok_or_else(|| io::Error::other("invalid read slice"))?;
        self.hasher.update(chunk);
        self.bytes = next;
        Ok(n)
    }
}

/// Streaming reader enforcing a hard upper bound on read bytes (e.g. decompressed gzip output).
pub(super) struct BoundedReader<R> {
    inner: R,
    bytes: u64,
    limit: u64,
    label: String,
}

impl<R: Read> BoundedReader<R> {
    pub(super) fn into_inner(self) -> R {
        self.inner
    }

    pub(super) fn new(inner: R, limit: u64, label: impl Into<String>) -> Self {
        Self {
            inner,
            bytes: 0,
            limit,
            label: label.into(),
        }
    }
}

impl<R: Read> Read for BoundedReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buf)?;
        if n == 0 {
            return Ok(0);
        }
        let added = u64::try_from(n).map_err(io::Error::other)?;
        let next = self
            .bytes
            .checked_add(added)
            .ok_or_else(|| io::Error::other(format!("{}: byte count overflow", self.label)))?;
        if next > self.limit {
            return Err(io::Error::other(format!(
                "{}: exceeds maximum allowed uncompressed size of {} bytes",
                self.label, self.limit
            )));
        }
        self.bytes = next;
        Ok(n)
    }
}
