//! Offline end-to-end CLI tests for portable native bug reports (`capture`, `open`, `compare`).

use base64::{Engine as _, engine::general_purpose::STANDARD};
use flate2::{Compression, write::GzEncoder};
use sha2::{Digest, Sha256};
use std::{
    env::consts::{ARCH, OS},
    fs, io,
    path::{Path, PathBuf},
    process::{Command, Output},
};
use tempfile::TempDir;

struct Project {
    dir: TempDir,
    hash: String,
}

impl Project {
    fn new() -> io::Result<Self> {
        let dir = tempfile::tempdir()?;
        let mut tar = tar::Builder::new(GzEncoder::new(Vec::new(), Compression::fast()));
        let configure = br#"#!/bin/sh
set -eu
printf '%s\n' "$1" > message
for option in "$@"; do
  case "$option" in --prefix=*) prefix=${option#--prefix=} ;; esac
done
printf 'prefix := %s\n' "$prefix" > Makefile
cat >> Makefile <<'MAKE'
all:
	@echo built
install:
	mkdir -p "$(DESTDIR)$(prefix)/bin"
	printf '%s\n' '#!/bin/sh' 'cat "$$LITHRA_ROOT/bin/message"' 'if [ "$$#" -gt 0 ]; then printf "args:%s\n" "$$*"; fi' > "$(DESTDIR)$(prefix)/bin/demo"
	chmod +x "$(DESTDIR)$(prefix)/bin/demo"
	cp message "$(DESTDIR)$(prefix)/bin/message"
MAKE
"#;
        let mut header = tar::Header::new_gnu();
        header.set_mode(0o755);
        header.set_size(u64::try_from(configure.len()).map_err(io::Error::other)?);
        header.set_cksum();
        tar.append_data(&mut header, "demo/configure", configure.as_slice())?;

        let license = b"MIT demo license";
        header.set_mode(0o644);
        header.set_size(u64::try_from(license.len()).map_err(io::Error::other)?);
        header.set_cksum();
        tar.append_data(&mut header, "demo/LICENSE", license.as_slice())?;

        let data = tar.into_inner()?.finish()?;
        let hash = STANDARD.encode(Sha256::digest(&data));
        let downloads = dir.path().join(".lithra/downloads");
        fs::create_dir_all(&downloads)?;
        let key = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .encode(Sha256::digest(format!("sha256-{hash}")));
        fs::write(downloads.join(key), data)?;

        let recipes = dir.path().join("recipes");
        fs::create_dir_all(&recipes)?;
        let archive_mr = include_str!("fixtures/archive.mr")
            .replace("AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=", &hash);
        fs::write(recipes.join("archive.mr"), &archive_mr)?;

        // Unrelated recipe & secret file must never be read or bundled.
        fs::write(recipes.join("secret.mr"), "SECRET_RECIPE_SHOULD_NOT_APPEAR")?;
        fs::write(dir.path().join(".env"), "TOP_SECRET_TOKEN=hunter2\n")?;

        let dev_mr = r#"import lithra
pub pure fn dev() -> lithra.Dev {
    lithra.Dev(packages: ["archive"], tasks: [
        lithra.Task(name: "check", command: ["demo"]),
        lithra.Task(name: "marker", command: ["demo", "from-task"]),
    ])
}"#;
        fs::write(dir.path().join("dev.mr"), dev_mr)?;

        Ok(Self { dir, hash })
    }

    fn path(&self, rel: &str) -> PathBuf {
        self.dir.path().join(rel)
    }

    fn cli(&self, args: &[&str]) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_lithra"));
        cmd.current_dir(self.dir.path())
            .env_remove("LITHRA_SDK")
            .env("LITHRA_HOST_TOOLS", "1")
            .env("LITHRA_TEST_SECRET", "do_not_leak_env_secret")
            .env("HOME", self.dir.path())
            .env("PATH", "/usr/bin:/bin")
            .args(args);
        cmd
    }

    fn ok(&self, args: &[&str]) -> io::Result<Output> {
        let out = self.cli(args).output()?;
        if !out.status.success() {
            return Err(io::Error::other(format!(
                "{args:?} failed ({}):\nstdout: {}\nstderr: {}",
                out.status,
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr),
            )));
        }
        Ok(out)
    }

    fn fails(&self, args: &[&str], expected: &str) -> io::Result<()> {
        let out = self.cli(args).output()?;
        let stderr = String::from_utf8_lossy(&out.stderr);
        if out.status.success() || !stderr.contains(expected) {
            return Err(io::Error::other(format!(
                "{args:?}: expected failure containing {expected:?}, got status={} stderr={stderr:?}",
                out.status
            )));
        }
        Ok(())
    }
}

fn rewrite_bundle_member(
    src: &Path,
    dest: &Path,
    mut transform: impl FnMut(&str, Vec<u8>) -> Option<(String, Vec<u8>)>,
    extra: Option<(&str, &[u8])>,
) -> io::Result<()> {
    let file = fs::File::open(src)?;
    let mut reader = tar::Archive::new(file);
    let mut out = tar::Builder::new(fs::File::create(dest)?);
    out.mode(tar::HeaderMode::Deterministic);
    for item in reader.entries()? {
        let mut entry = item?;
        let name = entry.path()?.to_string_lossy().into_owned();
        let mut bytes = Vec::new();
        io::Read::read_to_end(&mut entry, &mut bytes)?;
        if let Some((new_name, new_bytes)) = transform(&name, bytes) {
            let mut header = tar::Header::new_gnu();
            header.set_mode(0o644);
            header.set_size(u64::try_from(new_bytes.len()).map_err(io::Error::other)?);
            header.set_cksum();
            out.append_data(&mut header, new_name, new_bytes.as_slice())?;
        }
    }
    if let Some((extra_name, extra_bytes)) = extra {
        let mut header = tar::Header::new_gnu();
        header.set_mode(0o644);
        header.set_size(u64::try_from(extra_bytes.len()).map_err(io::Error::other)?);
        header.set_cksum();
        out.append_data(&mut header, extra_name, extra_bytes)?;
    }
    out.finish()
}

fn update_manifest_entry_hash(manifest_bytes: &[u8], path: &str, content: &[u8]) -> Vec<u8> {
    let mut val: serde_json::Value =
        serde_json::from_slice(manifest_bytes).unwrap_or(serde_json::Value::Null);
    let digest = format!(
        "blake3-{}",
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(blake3::hash(content).as_bytes())
    );
    if let Some(entries) = val.get_mut("entries").and_then(|e| e.as_array_mut()) {
        for entry in entries {
            if entry.get("path").and_then(|p| p.as_str()) == Some(path) {
                entry["size"] = serde_json::json!(content.len());
                entry["blake3"] = serde_json::json!(digest);
            }
        }
    }
    serde_json::to_vec_pretty(&val).unwrap_or_default()
}

#[test]
fn capture_is_deterministic_secret_free_and_protects_destinations() {
    let p = Project::new().unwrap();
    let cap1 = p
        .ok(&[
            "capture",
            "--recipes",
            "recipes",
            "--offline",
            "--store",
            ".lithra",
            "-o",
            "bug.lithra",
        ])
        .unwrap();
    let stdout = String::from_utf8_lossy(&cap1.stdout);
    assert!(stdout.contains("Captured bug.lithra"), "{stdout}");
    assert!(stdout.contains("2 packages"), "{stdout}");

    // Deterministic capture produces byte-for-byte identical bundles.
    p.ok(&[
        "capture",
        "--recipes",
        "recipes",
        "--offline",
        "--store",
        ".lithra",
        "-o",
        "bug2.lithra",
    ])
    .unwrap();
    let raw1 = fs::read(p.path("bug.lithra")).unwrap();
    let raw2 = fs::read(p.path("bug2.lithra")).unwrap();
    assert_eq!(raw1, raw2);

    // Refuses overwrite and refuses writing inside the package store.
    p.fails(
        &[
            "capture",
            "--recipes",
            "recipes",
            "--offline",
            "-o",
            "bug.lithra",
        ],
        "refusing to overwrite",
    )
    .unwrap();
    p.fails(
        &[
            "capture",
            "--recipes",
            "recipes",
            "--offline",
            "-o",
            ".lithra/store/leak.lithra",
        ],
        "inside the package store",
    )
    .unwrap();

    // Never leaks project secrets, unrelated recipes, environment variables or host paths.
    let raw_text = String::from_utf8_lossy(&raw1);
    for forbidden in [
        "TOP_SECRET_TOKEN",
        "hunter2",
        ".env",
        "SECRET_RECIPE_SHOULD_NOT_APPEAR",
        "secret.mr",
        "LITHRA_TEST_SECRET",
        "do_not_leak_env_secret",
    ] {
        assert!(!raw_text.contains(forbidden), "leaked {forbidden:?}");
    }
    assert!(
        !raw_text.contains(p.dir.path().to_string_lossy().as_ref()),
        "leaked host directory path"
    );
}

#[test]
fn open_inspects_by_default_and_explicitly_runs_tools_without_sdk_or_store() {
    let p = Project::new().unwrap();
    p.ok(&[
        "capture",
        "--recipes",
        "recipes",
        "--offline",
        "--store",
        ".lithra",
        "-o",
        "bug.lithra",
    ])
    .unwrap();

    // Move bundle to a clean empty directory with NO SDK, NO LITHRA_HOST_TOOLS, NO store.
    let empty = tempfile::tempdir().unwrap();
    let portable = empty.path().join("bug.lithra");
    fs::copy(p.path("bug.lithra"), &portable).unwrap();
    let clean_cmd = |args: &[&str]| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_lithra"));
        cmd.current_dir(empty.path())
            .env_remove("LITHRA_SDK")
            .env_remove("LITHRA_HOST_TOOLS")
            .env("HOME", empty.path())
            .env("PATH", "/usr/bin:/bin")
            .args(args);
        cmd.output().unwrap()
    };

    // Inspect by default: verified summary, zero execution.
    let inspect = clean_cmd(&["open", "bug.lithra"]);
    assert!(inspect.status.success(), "{inspect:?}");
    let inspect_text = String::from_utf8(inspect.stdout).unwrap();
    assert!(
        inspect_text.contains("Verified bug.lithra"),
        "{inspect_text}"
    );
    assert!(
        inspect_text.contains("compatible with this host"),
        "{inspect_text}"
    );
    assert!(inspect_text.contains("tools:    demo"), "{inspect_text}");
    assert!(
        inspect_text.contains("No commands were executed"),
        "{inspect_text}"
    );

    // --receipt prints verified lithra::Receipt JSON.
    let receipt_out = clean_cmd(&["open", "bug.lithra", "--receipt"]);
    assert!(receipt_out.status.success(), "{receipt_out:?}");
    let _parsed: lithra::Receipt = serde_json::from_slice(&receipt_out.stdout).unwrap();

    // Explicit execution via `-- <tool>` and `--task <name>` works without SDK or store.
    let direct = clean_cmd(&["open", "bug.lithra", "--", "demo", "hi"]);
    assert!(direct.status.success(), "{direct:?}");
    assert_eq!(direct.stdout, b"--disable-doc\nargs:hi\n");

    let task = clean_cmd(&["open", "bug.lithra", "--task", "marker", "--", "extra"]);
    assert!(task.status.success(), "{task:?}");
    assert_eq!(task.stdout, b"--disable-doc\nargs:from-task extra\n");

    // Rejects unbundled host tools and path traversal in tool names.
    for bad in [
        &["--", "sh"][..],
        &["--", "/bin/sh"][..],
        &["--", "../demo"][..],
    ] {
        let mut args = vec!["open", "bug.lithra"];
        args.extend_from_slice(bad);
        let out = clean_cmd(&args);
        assert!(!out.status.success(), "{bad:?} should fail");
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(
            err.contains("not included") || err.contains("bare included executable"),
            "{bad:?}: {err}"
        );
    }
}

#[test]
fn open_rejects_tampered_and_malformed_bundles() {
    let p = Project::new().unwrap();
    p.ok(&[
        "capture",
        "--recipes",
        "recipes",
        "--offline",
        "-o",
        "clean.lithra",
    ])
    .unwrap();
    let clean = p.path("clean.lithra");

    // 1. Tamper 1 byte in tools.tar.gz -> BLAKE3 mismatch on inspect.
    let bad_tools = p.path("bad-tools.lithra");
    rewrite_bundle_member(
        &clean,
        &bad_tools,
        |name, mut bytes| {
            if name == "tools.tar.gz"
                && let Some(last) = bytes.last_mut()
            {
                *last ^= 0xff;
            }
            Some((name.to_owned(), bytes))
        },
        None,
    )
    .unwrap();
    p.fails(&["open", "bad-tools.lithra"], "integrity check failed")
        .unwrap();

    // 2. Add undeclared extra entry (.env) -> rejected.
    rewrite_bundle_member(
        &clean,
        &p.path("extra.lithra"),
        |name, bytes| Some((name.to_owned(), bytes)),
        Some((".env", b"SECRET=1")),
    )
    .unwrap();
    p.fails(&["open", "extra.lithra"], "unexpected bundle entry")
        .unwrap();

    // 3. Drop declared dev.mr -> rejected.
    rewrite_bundle_member(
        &clean,
        &p.path("missing.lithra"),
        |name, bytes| (name != "dev.mr").then(|| (name.to_owned(), bytes)),
        None,
    )
    .unwrap();
    p.fails(&["open", "missing.lithra"], "missing bundle entries")
        .unwrap();

    // 4. Forged dev.mr with updated manifest hash -> rejected by Morrow re-evaluation!
    let fake_dev = b"import lithra\npub pure fn dev() -> lithra.Dev { lithra.Dev(packages: [\"archive\"], tasks: []) }\n";
    rewrite_bundle_member(
        &clean,
        &p.path("forged-dev.lithra"),
        |name, bytes| match name {
            "manifest.json" => Some((
                name.to_owned(),
                update_manifest_entry_hash(&bytes, "dev.mr", fake_dev),
            )),
            "dev.mr" => Some((name.to_owned(), fake_dev.to_vec())),
            _ => Some((name.to_owned(), bytes)),
        },
        None,
    )
    .unwrap();
    p.fails(
        &["open", "forged-dev.lithra"],
        "does not evaluate to receipt.json",
    )
    .unwrap();

    // 5. Outer tar containing a symlink -> rejected.
    {
        let mut out = tar::Builder::new(fs::File::create(p.path("outer-sym.lithra")).unwrap());
        let mut reader = tar::Archive::new(fs::File::open(&clean).unwrap());
        for item in reader.entries().unwrap() {
            let mut entry = item.unwrap();
            let name = entry.path().unwrap().to_string_lossy().into_owned();
            let mut bytes = Vec::new();
            io::Read::read_to_end(&mut entry, &mut bytes).unwrap();
            let mut header = tar::Header::new_gnu();
            header.set_mode(0o644);
            header.set_size(u64::try_from(bytes.len()).unwrap());
            header.set_cksum();
            out.append_data(&mut header, name, bytes.as_slice())
                .unwrap();
        }
        let mut sym = tar::Header::new_gnu();
        sym.set_entry_type(tar::EntryType::Symlink);
        sym.set_mode(0o777);
        sym.set_size(0);
        sym.set_cksum();
        out.append_link(&mut sym, "recipes/link.mr", "/etc/passwd")
            .unwrap();
        out.finish().unwrap();
    }
    p.fails(&["open", "outer-sym.lithra"], "only contain regular files")
        .unwrap();
}

#[test]
fn open_rejects_escaping_symlinks_and_foreign_host_execution() {
    let p = Project::new().unwrap();
    p.ok(&[
        "capture",
        "--recipes",
        "recipes",
        "--offline",
        "-o",
        "clean.lithra",
    ])
    .unwrap();
    let clean = p.path("clean.lithra");

    // 1. Escaping symlink inside tools.tar.gz -> rejected on run.
    let evil_tools_gz = {
        let mut inner = tar::Builder::new(GzEncoder::new(Vec::new(), Compression::fast()));
        let mut hdr = tar::Header::new_gnu();
        hdr.set_entry_type(tar::EntryType::Symlink);
        hdr.set_mode(0o777);
        hdr.set_size(0);
        hdr.set_cksum();
        inner
            .append_link(&mut hdr, "bin/demo", "../../etc/passwd")
            .unwrap();
        inner.into_inner().unwrap().finish().unwrap()
    };
    rewrite_bundle_member(
        &clean,
        &p.path("evil-symlink.lithra"),
        |name, bytes| match name {
            "manifest.json" => Some((
                name.to_owned(),
                update_manifest_entry_hash(&bytes, "tools.tar.gz", &evil_tools_gz),
            )),
            "tools.tar.gz" => Some((name.to_owned(), evil_tools_gz.clone())),
            _ => Some((name.to_owned(), bytes)),
        },
        None,
    )
    .unwrap();
    p.fails(
        &["open", "evil-symlink.lithra", "--", "demo"],
        "unsafe symlink",
    )
    .unwrap();

    // 2. Foreign OS/arch bundle -> inspect succeeds, run fails before unpacking.
    let other_os = if OS == "linux" { "darwin" } else { "linux" };
    let other_arch = if ARCH == "x86_64" {
        "aarch64"
    } else {
        "x86_64"
    };
    let receipt_raw = p.ok(&["open", "clean.lithra", "--receipt"]).unwrap().stdout;
    let mut rval: serde_json::Value = serde_json::from_slice(&receipt_raw).unwrap();
    rval["os"] = serde_json::json!(other_os);
    rval["arch"] = serde_json::json!(other_arch);
    let new_receipt = serde_json::to_vec_pretty(&rval).unwrap();
    rewrite_bundle_member(
        &clean,
        &p.path("foreign.lithra"),
        |name, bytes| match name {
            "manifest.json" => {
                let patched = update_manifest_entry_hash(&bytes, "receipt.json", &new_receipt);
                let mut mval: serde_json::Value =
                    serde_json::from_slice(&patched).unwrap_or_default();
                mval["os"] = serde_json::json!(other_os);
                mval["arch"] = serde_json::json!(other_arch);
                Some((
                    name.to_owned(),
                    serde_json::to_vec_pretty(&mval).unwrap_or_default(),
                ))
            }
            "receipt.json" => Some((name.to_owned(), new_receipt.clone())),
            _ => Some((name.to_owned(), bytes)),
        },
        None,
    )
    .unwrap();

    let inspect = p.ok(&["open", "foreign.lithra"]).unwrap();
    assert!(
        String::from_utf8_lossy(&inspect.stdout)
            .contains("incompatible with this host; inspect only")
    );
    p.fails(&["open", "foreign.lithra", "--", "demo"], "cannot run on")
        .unwrap();
}

#[test]
fn compare_reports_option_and_output_diffs_in_text_and_json() {
    let p = Project::new().unwrap();
    p.ok(&[
        "capture",
        "--recipes",
        "recipes",
        "--offline",
        "-o",
        "a.lithra",
    ])
    .unwrap();
    let baseline_raw = p.ok(&["open", "a.lithra", "--receipt"]).unwrap().stdout;
    fs::write(p.path("colleague.json"), &baseline_raw).unwrap();

    // Identical: json vs json, bundle vs json, single-arg against built local dev.mr.
    assert_eq!(
        p.ok(&["compare", "colleague.json", "colleague.json"])
            .unwrap()
            .stdout,
        b"No differences.\n"
    );
    assert_eq!(
        p.ok(&["compare", "a.lithra", "colleague.json"])
            .unwrap()
            .stdout,
        b"No differences.\n"
    );
    assert_eq!(
        p.ok(&[
            "compare",
            "colleague.json",
            "--recipes",
            "recipes",
            "--offline"
        ])
        .unwrap()
        .stdout,
        b"No differences.\n"
    );

    // Option change -> rebuild -> compare two receipts + --json.
    let updated_archive = include_str!("fixtures/archive.mr")
        .replace("AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=", &p.hash)
        .replace("--disable-doc", "--enable-fast");
    fs::write(p.path("recipes/archive.mr"), updated_archive).unwrap();
    p.ok(&[
        "capture",
        "--recipes",
        "recipes",
        "--offline",
        "-o",
        "b.lithra",
    ])
    .unwrap();
    let local_raw = p.ok(&["open", "b.lithra", "--receipt"]).unwrap().stdout;
    fs::write(p.path("local.json"), &local_raw).unwrap();

    let diff = String::from_utf8(
        p.ok(&["compare", "colleague.json", "local.json"])
            .unwrap()
            .stdout,
    )
    .unwrap();
    assert!(diff.contains("~ package archive"), "{diff}");
    assert!(
        diff.contains("option: configure: [\"--disable-doc\"] -> [\"--enable-fast\"]"),
        "{diff}"
    );
    assert!(diff.contains("(recipe or option changed)"), "{diff}");
    assert!(diff.contains("~ package dev (via archive)"), "{diff}");
    assert!(
        diff.contains("(dependency output changed: archive)"),
        "{diff}"
    );

    let diff_json = p
        .ok(&["compare", "colleague.json", "local.json", "--json"])
        .unwrap()
        .stdout;
    let parsed: serde_json::Value = serde_json::from_slice(&diff_json).unwrap();
    assert_eq!(parsed["identical"], serde_json::json!(false));
    assert_eq!(parsed["summary"]["options_changed"], serde_json::json!(1));
    assert_eq!(parsed["summary"]["outputs_changed"], serde_json::json!(2));
}

#[test]
fn compare_distinguishes_reproducibility_drift_from_sdk_drift() {
    let p = Project::new().unwrap();
    p.ok(&[
        "capture",
        "--recipes",
        "recipes",
        "--offline",
        "-o",
        "a.lithra",
    ])
    .unwrap();
    let baseline_raw = p.ok(&["open", "a.lithra", "--receipt"]).unwrap().stdout;
    fs::write(p.path("colleague.json"), &baseline_raw).unwrap();

    // Reproducibility drift (same recipe/options/deps/toolchain, altered output hash).
    let mut drift: serde_json::Value = serde_json::from_slice(&baseline_raw).unwrap();
    drift["outputs"]["archive"] =
        serde_json::json!("blake3-AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA");
    fs::write(
        p.path("drift.json"),
        serde_json::to_vec_pretty(&drift).unwrap(),
    )
    .unwrap();
    let drift_out = String::from_utf8(
        p.ok(&["compare", "colleague.json", "drift.json"])
            .unwrap()
            .stdout,
    )
    .unwrap();
    assert!(
        drift_out.contains("reproducibility drift: recipe, dependencies and toolchain match"),
        "{drift_out}"
    );

    // SDK drift attributes output change to platform or SDK.
    let mut sdk_drift = drift;
    let fake_sdk = format!(
        "blake3-{}",
        base64::engine::general_purpose::URL_SAFE_NO_PAD
            .encode(blake3::hash(b"different-sdk").as_bytes())
    );
    sdk_drift["sdk"] = serde_json::json!(fake_sdk);
    fs::write(
        p.path("sdk-drift.json"),
        serde_json::to_vec_pretty(&sdk_drift).unwrap(),
    )
    .unwrap();
    let sdk_out = String::from_utf8(
        p.ok(&["compare", "colleague.json", "sdk-drift.json"])
            .unwrap()
            .stdout,
    )
    .unwrap();
    assert!(sdk_out.contains("~ sdk:"), "{sdk_out}");
    assert!(sdk_out.contains("(platform or SDK changed)"), "{sdk_out}");
}

#[test]
fn compare_single_arg_unbuilt_project_never_builds_and_reports_deps_and_tasks() {
    let p = Project::new().unwrap();
    p.ok(&[
        "capture",
        "--recipes",
        "recipes",
        "--offline",
        "-o",
        "a.lithra",
    ])
    .unwrap();
    let baseline_raw = p.ok(&["open", "a.lithra", "--receipt"]).unwrap().stdout;
    fs::write(p.path("colleague.json"), &baseline_raw).unwrap();

    let helper_mr = format!(
        r#"import lithra
pub pure fn package() -> lithra.Package {{
    let source = lithra.Source(url: "https://example.org/archive.tar.gz", sha256: "sha256-{}", configure: ["--helper"])
    lithra.Package(name: "helper", version: "2", build: lithra.Build::Configure(source))
}}"#,
        p.hash
    );
    fs::write(p.path("recipes/helper.mr"), helper_mr).unwrap();
    let dev2 = r#"import lithra
pub pure fn dev() -> lithra.Dev {
    lithra.Dev(packages: ["archive", "helper"], tasks: [
        lithra.Task(name: "check", command: ["demo", "--strict"]),
    ])
}"#;
    fs::write(p.path("dev.mr"), dev2).unwrap();

    let out = String::from_utf8(
        p.ok(&[
            "compare",
            "colleague.json",
            "--recipes",
            "recipes",
            "--store",
            "empty-store",
            "--offline",
        ])
        .unwrap()
        .stdout,
    )
    .unwrap();
    assert!(out.contains("+ package helper 2  [source]"), "{out}");
    assert!(out.contains("dependency: + helper"), "{out}");
    assert!(out.contains("~ task check:"), "{out}");
    assert!(out.contains("- task marker:"), "{out}");
    assert!(out.contains("unbuilt packages"), "{out}");
    assert!(
        !p.path("empty-store").exists(),
        "compare must never create or populate an unbuilt store"
    );

    // Partially populated existing store: archive is cached, helper is not -> never builds helper.
    let before_entries = fs::read_dir(p.path(".lithra/store")).unwrap().count();
    let partial = String::from_utf8(
        p.ok(&[
            "compare",
            "colleague.json",
            "--recipes",
            "recipes",
            "--offline",
        ])
        .unwrap()
        .stdout,
    )
    .unwrap();
    assert!(
        partial.contains("+ package helper 2  [source]"),
        "{partial}"
    );
    assert!(partial.contains("unbuilt packages"), "{partial}");
    assert_eq!(
        fs::read_dir(p.path(".lithra/store")).unwrap().count(),
        before_entries,
        "compare must never build missing packages into an existing store"
    );
}

#[test]
fn cli_bounds_and_conflicting_flags_fail_cleanly() {
    let p = Project::new().unwrap();
    p.fails(
        &["open", "bug.lithra", "--receipt", "--task", "hello"],
        "cannot be used",
    )
    .unwrap();
    p.fails(
        &["open", "bug.lithra", "--receipt", "--", "jq"],
        "cannot be used",
    )
    .unwrap();
    p.fails(
        &["compare", "a.json", "b.json", "--offline"],
        "cannot be used",
    )
    .unwrap();
    p.fails(
        &["compare", "a.json", "b.json", "--recipes", "."],
        "cannot be used",
    )
    .unwrap();
    p.fails(&["capture", "--offline"], "--output").unwrap();

    // Oversized JSON receipt rejected before parsing.
    let huge = p.path("huge.json");
    let mut data = vec![b'{'];
    data.resize(5 * 1024 * 1024, b' ');
    fs::write(&huge, data).unwrap();
    p.fails(
        &["compare", "huge.json", "huge.json"],
        "exceeds maximum allowed size",
    )
    .unwrap();
}
