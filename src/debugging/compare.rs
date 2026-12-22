//! Compare two native receipts (or a receipt against the local dev.mr project).

use super::bundle::load_verified_bundle;
use super::model::{
    BuildView, DevView, MAX_RECEIPT_BYTES, MAX_RECIPE_BYTES, PackageView, PlanView, ReceiptView,
    read_bounded, valid_blake3, validate_receipt_bytes,
};
use lithra::{Dev, Store};
use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    env::{
        self,
        consts::{ARCH, OS},
    },
    fs,
    io::Write,
    path::{Path, PathBuf},
};

pub(super) struct CompareRequest<'a> {
    pub baseline: &'a Path,
    pub target: Option<&'a Path>,
    pub file: &'a Path,
    pub recipes: Option<&'a Path>,
    pub store: &'a Path,
    pub offline: bool,
    pub json: bool,
}

struct ComparableReceipt {
    os: String,
    arch: String,
    sdk: Option<String>,
    sdk_known: bool,
    plan: PlanView,
    development: Option<DevView>,
    outputs: Option<BTreeMap<String, String>>,
    outputs_note: Option<String>,
}

#[derive(Debug, Serialize)]
struct ComparisonReport {
    identical: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    platform: Option<ValueChange>,
    #[serde(skip_serializing_if = "Option::is_none")]
    sdk: Option<ValueChange>,
    packages: Vec<PackageDiff>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    project_packages: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    tasks: Vec<TaskDiff>,
    #[serde(skip_serializing_if = "Option::is_none")]
    outputs_note: Option<String>,
    summary: DiffSummary,
}

#[derive(Debug, Serialize)]
struct ValueChange {
    before: String,
    after: String,
}

#[derive(Debug, Serialize)]
struct PackageDiff {
    name: String,
    status: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    version: Option<ValueChange>,
    #[serde(skip_serializing_if = "Option::is_none")]
    build_kind: Option<ValueChange>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    dependencies: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    options: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    sources: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    output: Option<OutputChange>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    via: Vec<String>,
}

#[derive(Debug, Serialize)]
struct OutputChange {
    before: String,
    after: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    cause: Option<String>,
}

#[derive(Debug, Serialize)]
struct TaskDiff {
    name: String,
    status: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    before: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    after: Option<Vec<String>>,
}

#[derive(Debug, Default, Serialize)]
struct DiffSummary {
    packages_added: usize,
    packages_removed: usize,
    packages_changed: usize,
    dependencies_changed: usize,
    options_changed: usize,
    outputs_changed: usize,
    tasks_changed: usize,
}

pub(super) fn compare(req: &CompareRequest<'_>, mut out: impl Write) -> Result<(), String> {
    let baseline = load_receipt_source(req.baseline)?;
    let target = match req.target {
        Some(path) => load_receipt_source(path)?,
        None => load_local_project(req.file, req.recipes, req.store, req.offline)?,
    };

    let report = diff_receipts(&baseline, &target);
    if req.json {
        let json = serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?;
        writeln!(out, "{json}").map_err(|e| e.to_string())
    } else {
        write_text_report(&report, &mut out)
    }
}

fn load_receipt_source(path: &Path) -> Result<ComparableReceipt, String> {
    if is_json_file(path)? {
        let bytes = read_bounded(path, MAX_RECEIPT_BYTES)?;
        let (_, view, _) = validate_receipt_bytes(&bytes)?;
        return Ok(from_receipt_view(view));
    }
    let verified = load_verified_bundle(path, false)?;
    Ok(from_receipt_view(verified.receipt))
}

fn is_json_file(path: &Path) -> Result<bool, String> {
    let mut file = fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let meta = file
        .metadata()
        .map_err(|e| format!("{}: {e}", path.display()))?;
    if !meta.is_file() {
        return Err(format!("{}: expected a regular file", path.display()));
    }
    let mut probe = [0u8; 64];
    let n = std::io::Read::read(&mut file, &mut probe)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    let head = probe.get(..n).unwrap_or_default();
    Ok(head
        .iter()
        .copied()
        .find(|b| !b.is_ascii_whitespace())
        .is_some_and(|b| b == b'{'))
}

fn from_receipt_view(view: ReceiptView) -> ComparableReceipt {
    ComparableReceipt {
        os: view.os,
        arch: view.arch,
        sdk: view.sdk,
        sdk_known: true,
        plan: view.plan,
        development: view.development,
        outputs: Some(view.outputs),
        outputs_note: None,
    }
}

/// Evaluate the local `dev.mr` project without ever running build scripts or downloading.
/// When every package and source archive is already cached in `store`, delegates to the
/// public `Store::cached_receipt` API to verify every byte and include full output digests.
fn load_local_project(
    file: &Path,
    recipes: Option<&Path>,
    store_path: &Path,
    _offline: bool,
) -> Result<ComparableReceipt, String> {
    let dev_bytes = read_bounded(file, MAX_RECIPE_BYTES).map_err(|e| {
        if file.exists() {
            e
        } else {
            format!("{e}. Pass a second receipt file or run in a dev.mr project")
        }
    })?;
    let dev_source = String::from_utf8(dev_bytes)
        .map_err(|e| format!("{}: invalid UTF-8: {e}", file.display()))?;
    let dev = Dev::parse(dev_source).map_err(|e| format!("{}: {e}", file.display()))?;
    let plan = dev.plan(recipes)?;

    let plan_bytes = serde_json::to_vec(&plan).map_err(|e| e.to_string())?;
    let plan_view: PlanView = serde_json::from_slice(&plan_bytes).map_err(|e| e.to_string())?;
    let dev_bytes_json = serde_json::to_vec(&dev).map_err(|e| e.to_string())?;
    let dev_view: DevView = serde_json::from_slice(&dev_bytes_json).map_err(|e| e.to_string())?;

    let sdk_state = detect_local_sdk(store_path)?;
    if matches!(sdk_state, SdkState::Ready(_)) && store_path.join("store").is_dir() {
        let store = Store::open(store_path, true).map_err(|e| e.to_string())?;
        match store.cached_receipt(plan, dev) {
            Ok(receipt) => {
                let bytes = serde_json::to_vec(&receipt).map_err(|e| e.to_string())?;
                let (_, view, _) = validate_receipt_bytes(&bytes)?;
                return Ok(from_receipt_view(view));
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.to_string()),
        }
    }

    let (sdk, sdk_known, note) = match sdk_state {
        SdkState::Ready(id) => (
            id,
            true,
            format!(
                "local store {} has unbuilt packages; output hashes not compared (build first or pass a receipt file)",
                store_path.display()
            ),
        ),
        SdkState::Unavailable(reason) => (
            None,
            false,
            format!(
                "local outputs not compared ({reason}); showing package, dependency, option and task differences"
            ),
        ),
    };

    Ok(ComparableReceipt {
        os: OS.into(),
        arch: ARCH.into(),
        sdk,
        sdk_known,
        plan: plan_view,
        development: Some(dev_view),
        outputs: None,
        outputs_note: Some(note),
    })
}

enum SdkState {
    Ready(Option<String>),
    Unavailable(String),
}

fn detect_local_sdk(store_path: &Path) -> Result<SdkState, String> {
    let env_sdk = env::var_os("LITHRA_SDK").map(PathBuf::from);
    if env::var_os("LITHRA_HOST_TOOLS").is_some_and(|v| v == "1") {
        if env_sdk.is_some() {
            return Err("choose either LITHRA_SDK or LITHRA_HOST_TOOLS".into());
        }
        return Ok(SdkState::Ready(None));
    }
    let dir = env_sdk.unwrap_or_else(|| store_path.join("sdk"));
    let Ok(digest) = fs::read_to_string(dir.join("digest")) else {
        return Ok(SdkState::Unavailable(format!(
            "no native SDK at {}",
            dir.display()
        )));
    };
    let id = digest.trim().to_owned();
    if !valid_blake3(&id) || !dir.join("root").is_dir() {
        return Ok(SdkState::Unavailable(format!(
            "invalid native SDK at {}",
            dir.display()
        )));
    }
    Ok(SdkState::Ready(Some(id)))
}

fn diff_receipts(before: &ComparableReceipt, after: &ComparableReceipt) -> ComparisonReport {
    let mut summary = DiffSummary::default();

    let platform = (before.os != after.os || before.arch != after.arch).then(|| ValueChange {
        before: format!("{}/{}", before.os, before.arch),
        after: format!("{}/{}", after.os, after.arch),
    });

    let sdk = (after.sdk_known && before.sdk != after.sdk).then(|| ValueChange {
        before: before
            .sdk
            .clone()
            .unwrap_or_else(|| "none (host tools)".into()),
        after: after
            .sdk
            .clone()
            .unwrap_or_else(|| "none (host tools)".into()),
    });

    let packages = diff_packages(
        before,
        after,
        platform.is_some() || sdk.is_some(),
        &mut summary,
    );
    let project_packages =
        diff_project_packages(before.development.as_ref(), after.development.as_ref());
    let tasks = diff_tasks(before.development.as_ref(), after.development.as_ref());
    summary.tasks_changed = tasks.len();

    let identical = platform.is_none()
        && sdk.is_none()
        && packages.is_empty()
        && project_packages.is_empty()
        && tasks.is_empty()
        && after.outputs_note.is_none();

    ComparisonReport {
        identical,
        platform,
        sdk,
        packages,
        project_packages,
        tasks,
        outputs_note: after.outputs_note.clone(),
        summary,
    }
}

fn diff_packages(
    before: &ComparableReceipt,
    after: &ComparableReceipt,
    toolchain_changed: bool,
    summary: &mut DiffSummary,
) -> Vec<PackageDiff> {
    let mut packages = Vec::new();
    for old in &before.plan.packages {
        if after.plan.find(&old.name).is_none() {
            summary.packages_removed = summary.packages_removed.saturating_add(1);
            packages.push(removed_package_diff(old, before.outputs.as_ref()));
        }
    }

    let mut changed_pkgs = BTreeSet::new();
    let mut output_changed_pkgs = BTreeSet::new();
    for new in &after.plan.packages {
        match before.plan.find(&new.name) {
            None => {
                summary.packages_added = summary.packages_added.saturating_add(1);
                changed_pkgs.insert(new.name.as_str());
                packages.push(added_package_diff(new, after.outputs.as_ref()));
            }
            Some(old) => {
                if let Some(pkg_diff) = compare_existing_package(
                    old,
                    new,
                    before.outputs.as_ref(),
                    after.outputs.as_ref(),
                    &changed_pkgs,
                    &output_changed_pkgs,
                    toolchain_changed,
                    summary,
                ) {
                    if pkg_diff.output.is_some() {
                        output_changed_pkgs.insert(new.name.as_str());
                    }
                    changed_pkgs.insert(new.name.as_str());
                    packages.push(pkg_diff);
                }
            }
        }
    }
    packages
}

fn removed_package_diff(
    old: &PackageView,
    before_outputs: Option<&BTreeMap<String, String>>,
) -> PackageDiff {
    let output = before_outputs
        .and_then(|map| map.get(&old.name))
        .map(|hash| OutputChange {
            before: hash.clone(),
            after: "(removed)".into(),
            cause: None,
        });
    PackageDiff {
        name: old.name.clone(),
        status: "removed",
        version: Some(ValueChange {
            before: old.version.clone(),
            after: "(removed)".into(),
        }),
        build_kind: Some(ValueChange {
            before: old.build.kind().into(),
            after: "(removed)".into(),
        }),
        dependencies: Vec::new(),
        options: Vec::new(),
        sources: Vec::new(),
        output,
        via: Vec::new(),
    }
}

fn added_package_diff(
    new: &PackageView,
    after_outputs: Option<&BTreeMap<String, String>>,
) -> PackageDiff {
    let output = after_outputs
        .and_then(|map| map.get(&new.name))
        .map(|hash| OutputChange {
            before: "(absent)".into(),
            after: hash.clone(),
            cause: None,
        });
    PackageDiff {
        name: new.name.clone(),
        status: "added",
        version: Some(ValueChange {
            before: "(absent)".into(),
            after: new.version.clone(),
        }),
        build_kind: Some(ValueChange {
            before: "(absent)".into(),
            after: new.build.kind().into(),
        }),
        dependencies: new.dependencies.iter().map(|d| format!("+ {d}")).collect(),
        options: describe_initial_options(&new.build),
        sources: Vec::new(),
        output,
        via: Vec::new(),
    }
}

#[allow(
    clippy::too_many_arguments,
    reason = "package comparison binds both receipts, upstream propagation sets, and summary counters"
)]
fn compare_existing_package(
    old: &PackageView,
    new: &PackageView,
    before_outputs: Option<&BTreeMap<String, String>>,
    after_outputs: Option<&BTreeMap<String, String>>,
    changed_pkgs: &BTreeSet<&str>,
    output_changed_pkgs: &BTreeSet<&str>,
    toolchain_changed: bool,
    summary: &mut DiffSummary,
) -> Option<PackageDiff> {
    let version = (old.version != new.version).then(|| ValueChange {
        before: old.version.clone(),
        after: new.version.clone(),
    });
    let build_kind = (old.build.kind() != new.build.kind()).then(|| ValueChange {
        before: old.build.kind().into(),
        after: new.build.kind().into(),
    });
    let dependencies = diff_string_list(&old.dependencies, &new.dependencies, "dependency");
    let (options, sources) = diff_build(&old.build, &new.build);

    let via: Vec<String> = new
        .dependencies
        .iter()
        .filter(|dep| changed_pkgs.contains(dep.as_str()))
        .cloned()
        .collect();
    let output_via: Vec<String> = new
        .dependencies
        .iter()
        .filter(|dep| output_changed_pkgs.contains(dep.as_str()))
        .cloned()
        .collect();

    let recipe_changed = version.is_some()
        || build_kind.is_some()
        || !dependencies.is_empty()
        || !options.is_empty()
        || !sources.is_empty();

    let output = match (
        before_outputs.and_then(|m| m.get(&old.name)),
        after_outputs.and_then(|m| m.get(&new.name)),
    ) {
        (Some(a), Some(b)) if a != b => {
            let cause = if recipe_changed {
                Some("recipe or option changed".into())
            } else if !output_via.is_empty() {
                Some(format!(
                    "dependency output changed: {}",
                    output_via.join(", ")
                ))
            } else if toolchain_changed {
                Some("platform or SDK changed".into())
            } else {
                Some("reproducibility drift: recipe, dependencies and toolchain match".into())
            };
            Some(OutputChange {
                before: a.clone(),
                after: b.clone(),
                cause,
            })
        }
        (Some(a), None) => Some(OutputChange {
            before: a.clone(),
            after: "(not built locally)".into(),
            cause: None,
        }),
        _ => None,
    };

    let has_diff = recipe_changed || output.is_some() || !via.is_empty();
    if !has_diff {
        return None;
    }

    summary.packages_changed = summary.packages_changed.saturating_add(1);
    if !dependencies.is_empty() {
        summary.dependencies_changed = summary.dependencies_changed.saturating_add(1);
    }
    if !options.is_empty() {
        summary.options_changed = summary.options_changed.saturating_add(1);
    }
    if output
        .as_ref()
        .is_some_and(|o| o.after != "(not built locally)")
    {
        summary.outputs_changed = summary.outputs_changed.saturating_add(1);
    }

    Some(PackageDiff {
        name: new.name.clone(),
        status: "changed",
        version,
        build_kind,
        dependencies,
        options,
        sources,
        output,
        via,
    })
}

fn describe_initial_options(build: &BuildView) -> Vec<String> {
    let mut out = Vec::new();
    match build {
        BuildView::Make(src) => {
            if !src.prepare.is_empty() {
                out.push(format!("prepare: {:?}", src.prepare));
            }
            out.push(format!("configure: {:?}", src.configure));
            out.push(format!("args: {:?}", src.args));
            if !src.finish.is_empty() {
                out.push(format!("finish: {:?}", src.finish));
            }
            out.push(format!("files: {:?}", src.files));
        }
        BuildView::Python(src) | BuildView::Node(src) => {
            out.push(format!("binary: {}", src.binary));
            out.push(format!("entry: {}", src.entry));
            if !src.npm_lock.is_empty() {
                out.push(format!("npm_lock: {}", src.npm_lock));
            }
            if !src.files.is_empty() {
                out.push(format!("files: {:?}", src.files));
            }
        }
        BuildView::CMake(src) | BuildView::Meson(src) | BuildView::Configure(src) => {
            if !src.configure.is_empty() {
                out.push(format!("configure: {:?}", src.configure));
            }
            if src.fixed_prefix {
                out.push("fixed_prefix: true".into());
            }
        }
        BuildView::Cargo(src) => {
            out.push(format!("binary: {}", src.binary));
            if !src.features.is_empty() {
                out.push(format!("features: {:?}", src.features));
            }
        }
        BuildView::Go(src) => {
            out.push(format!("binary: {}", src.binary));
            if !src.directory.is_empty() {
                out.push(format!("directory: {}", src.directory));
            }
            if !src.proxy.is_empty() {
                out.push(format!("Go proxy: {} files", src.proxy.len()));
            }
            if !src.ldflags.is_empty() {
                out.push(format!("ldflags: {:?}", src.ldflags));
            }
        }
        BuildView::Toolkit => {}
    }
    out
}

fn diff_build(before: &BuildView, after: &BuildView) -> (Vec<String>, Vec<String>) {
    let mut options = Vec::new();
    let mut sources = Vec::new();
    match (before, after) {
        (BuildView::Make(a), BuildView::Make(b)) => {
            if a.url != b.url {
                sources.push(format!("url: {} -> {}", a.url, b.url));
            }
            if a.sha256 != b.sha256 {
                sources.push(format!("sha256: {} -> {}", a.sha256, b.sha256));
            }
            if a.configure != b.configure {
                options.push(format!("configure: {:?} -> {:?}", a.configure, b.configure));
            }
            if a.prepare != b.prepare {
                options.push(format!("prepare: {:?} -> {:?}", a.prepare, b.prepare));
            }
            if a.args != b.args {
                options.push(format!("args: {:?} -> {:?}", a.args, b.args));
            }
            if a.finish != b.finish {
                options.push(format!("finish: {:?} -> {:?}", a.finish, b.finish));
            }
            if a.files != b.files {
                options.push(format!("files: {:?} -> {:?}", a.files, b.files));
            }
        }
        (BuildView::Python(a), BuildView::Python(b)) | (BuildView::Node(a), BuildView::Node(b)) => {
            if a.url != b.url {
                sources.push(format!("url: {} -> {}", a.url, b.url));
            }
            if a.sha256 != b.sha256 {
                sources.push(format!("sha256: {} -> {}", a.sha256, b.sha256));
            }
            if a.binary != b.binary {
                options.push(format!("binary: {} -> {}", a.binary, b.binary));
            }
            if a.files != b.files {
                options.push(format!("files: {:?} -> {:?}", a.files, b.files));
            }
            if a.npm_lock != b.npm_lock {
                sources.push(format!("npm_lock: {} -> {}", a.npm_lock, b.npm_lock));
            }
            if a.entry != b.entry {
                options.push(format!("entry: {} -> {}", a.entry, b.entry));
            }
        }
        (BuildView::CMake(a), BuildView::CMake(b))
        | (BuildView::Meson(a), BuildView::Meson(b))
        | (BuildView::Configure(a), BuildView::Configure(b)) => {
            if a.url != b.url {
                sources.push(format!("url: {} -> {}", a.url, b.url));
            }
            if a.sha256 != b.sha256 {
                sources.push(format!("sha256: {} -> {}", a.sha256, b.sha256));
            }
            if a.configure != b.configure {
                options.push(format!("configure: {:?} -> {:?}", a.configure, b.configure));
            }
            if a.fixed_prefix != b.fixed_prefix {
                options.push(format!(
                    "fixed_prefix: {} -> {}",
                    a.fixed_prefix, b.fixed_prefix
                ));
            }
        }
        (BuildView::Cargo(a), BuildView::Cargo(b)) => {
            if a.url != b.url {
                sources.push(format!("url: {} -> {}", a.url, b.url));
            }
            if a.sha256 != b.sha256 {
                sources.push(format!("sha256: {} -> {}", a.sha256, b.sha256));
            }
            if a.binary != b.binary {
                options.push(format!("binary: {} -> {}", a.binary, b.binary));
            }
            if a.features != b.features {
                options.push(format!("features: {:?} -> {:?}", a.features, b.features));
            }
        }
        (BuildView::Go(a), BuildView::Go(b)) => diff_go(a, b, &mut options, &mut sources),
        (BuildView::Toolkit, BuildView::Toolkit) => {}
        _ => {
            options.push(format!("build: {} -> {}", before.kind(), after.kind()));
        }
    }
    (options, sources)
}

fn diff_string_list(before: &[String], after: &[String], label: &str) -> Vec<String> {
    if before == after {
        return Vec::new();
    }
    let mut lines = Vec::new();
    for item in before {
        if !after.contains(item) {
            lines.push(format!("- {item}"));
        }
    }
    for item in after {
        if !before.contains(item) {
            lines.push(format!("+ {item}"));
        }
    }
    if lines.is_empty() {
        lines.push(format!("{label} order: {before:?} -> {after:?}"));
    }
    lines
}

fn diff_project_packages(before: Option<&DevView>, after: Option<&DevView>) -> Vec<String> {
    match (before, after) {
        (Some(a), Some(b)) => diff_string_list(&a.packages, &b.packages, "project package"),
        _ => Vec::new(),
    }
}

fn diff_tasks(before: Option<&DevView>, after: Option<&DevView>) -> Vec<TaskDiff> {
    let (Some(a), Some(b)) = (before, after) else {
        return Vec::new();
    };
    let map_a: BTreeMap<&str, &[String]> = a
        .tasks
        .iter()
        .map(|t| (t.name.as_str(), t.command.as_slice()))
        .collect();
    let map_b: BTreeMap<&str, &[String]> = b
        .tasks
        .iter()
        .map(|t| (t.name.as_str(), t.command.as_slice()))
        .collect();
    let mut diffs = Vec::new();
    let mut seen = BTreeSet::new();
    for name in map_a.keys().chain(map_b.keys()).copied() {
        if !seen.insert(name) {
            continue;
        }
        match (map_a.get(name), map_b.get(name)) {
            (Some(old), None) => diffs.push(TaskDiff {
                name: name.into(),
                status: "removed",
                before: Some((*old).to_vec()),
                after: None,
            }),
            (None, Some(new)) => diffs.push(TaskDiff {
                name: name.into(),
                status: "added",
                before: None,
                after: Some((*new).to_vec()),
            }),
            (Some(old), Some(new)) if old != new => diffs.push(TaskDiff {
                name: name.into(),
                status: "changed",
                before: Some((*old).to_vec()),
                after: Some((*new).to_vec()),
            }),
            _ => {}
        }
    }
    diffs
}

fn write_text_report(report: &ComparisonReport, out: &mut impl Write) -> Result<(), String> {
    if report.identical {
        return writeln!(out, "No differences.").map_err(|e| e.to_string());
    }
    if let Some(p) = &report.platform {
        writeln!(out, "~ platform: {} -> {}", p.before, p.after).map_err(|e| e.to_string())?;
    }
    if let Some(s) = &report.sdk {
        writeln!(out, "~ sdk: {} -> {}", s.before, s.after).map_err(|e| e.to_string())?;
    }
    if !report.project_packages.is_empty() {
        writeln!(out, "~ project packages:").map_err(|e| e.to_string())?;
        for line in &report.project_packages {
            writeln!(out, "  {line}").map_err(|e| e.to_string())?;
        }
    }
    for pkg in &report.packages {
        write_package_diff(pkg, out)?;
    }
    for task in &report.tasks {
        match task.status {
            "added" => writeln!(
                out,
                "+ task {}: {:?}",
                task.name,
                task.after.as_deref().unwrap_or_default()
            ),
            "removed" => writeln!(
                out,
                "- task {}: {:?}",
                task.name,
                task.before.as_deref().unwrap_or_default()
            ),
            _ => writeln!(
                out,
                "~ task {}: {:?} -> {:?}",
                task.name,
                task.before.as_deref().unwrap_or_default(),
                task.after.as_deref().unwrap_or_default()
            ),
        }
        .map_err(|e| e.to_string())?;
    }
    if let Some(note) = &report.outputs_note {
        writeln!(out, "Note: {note}").map_err(|e| e.to_string())?;
    }
    let s = &report.summary;
    writeln!(
        out,
        "Summary: +{} -{} ~{} packages, {} dependency, {} option, {} output, {} task differences",
        s.packages_added,
        s.packages_removed,
        s.packages_changed,
        s.dependencies_changed,
        s.options_changed,
        s.outputs_changed,
        s.tasks_changed,
    )
    .map_err(|e| e.to_string())
}

fn write_package_diff(pkg: &PackageDiff, out: &mut impl Write) -> Result<(), String> {
    match pkg.status {
        "added" => {
            let ver = pkg.version.as_ref().map_or("", |v| v.after.as_str());
            let kind = pkg.build_kind.as_ref().map_or("", |k| k.after.as_str());
            writeln!(out, "+ package {} {ver}  [{kind}]", pkg.name).map_err(|e| e.to_string())?;
        }
        "removed" => {
            let ver = pkg.version.as_ref().map_or("", |v| v.before.as_str());
            let kind = pkg.build_kind.as_ref().map_or("", |k| k.before.as_str());
            writeln!(out, "- package {} {ver}  [{kind}]", pkg.name).map_err(|e| e.to_string())?;
        }
        _ => {
            if pkg.via.is_empty() {
                writeln!(out, "~ package {}", pkg.name).map_err(|e| e.to_string())?;
            } else {
                writeln!(out, "~ package {} (via {})", pkg.name, pkg.via.join(", "))
                    .map_err(|e| e.to_string())?;
            }
            if let Some(ver) = &pkg.version {
                writeln!(out, "  version: {} -> {}", ver.before, ver.after)
                    .map_err(|e| e.to_string())?;
            }
            if let Some(kind) = &pkg.build_kind {
                writeln!(out, "  build: {} -> {}", kind.before, kind.after)
                    .map_err(|e| e.to_string())?;
            }
        }
    }
    for dep in &pkg.dependencies {
        writeln!(out, "  dependency: {dep}").map_err(|e| e.to_string())?;
    }
    for opt in &pkg.options {
        writeln!(out, "  option: {opt}").map_err(|e| e.to_string())?;
    }
    for src in &pkg.sources {
        writeln!(out, "  source: {src}").map_err(|e| e.to_string())?;
    }
    if let Some(output) = &pkg.output {
        if let Some(cause) = &output.cause {
            writeln!(
                out,
                "  output: {} -> {} ({cause})",
                output.before, output.after
            )
            .map_err(|e| e.to_string())?;
        } else {
            writeln!(out, "  output: {} -> {}", output.before, output.after)
                .map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

fn diff_go(
    a: &super::model::ModuleView,
    b: &super::model::ModuleView,
    options: &mut Vec<String>,
    sources: &mut Vec<String>,
) {
    if a.url != b.url {
        sources.push(format!("url: {} -> {}", a.url, b.url));
    }
    if a.sha256 != b.sha256 {
        sources.push(format!("sha256: {} -> {}", a.sha256, b.sha256));
    }
    for (path, hash) in &a.proxy {
        match b.proxy.get(path) {
            None => sources.push(format!("Go proxy: removed {path}")),
            Some(new) if new != hash => sources.push(format!("Go proxy: {path} {hash} -> {new}")),
            Some(_) => {}
        }
    }
    for path in b.proxy.keys().filter(|path| !a.proxy.contains_key(*path)) {
        sources.push(format!("Go proxy: added {path}"));
    }
    if a.binary != b.binary {
        options.push(format!("binary: {} -> {}", a.binary, b.binary));
    }
    if a.directory != b.directory {
        options.push(format!("directory: {} -> {}", a.directory, b.directory));
    }
    if a.ldflags != b.ldflags {
        options.push(format!("ldflags: {:?} -> {:?}", a.ldflags, b.ldflags));
    }
}
