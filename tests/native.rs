//! Exercise the real CLI with a local, verified release archive.
use base64::{Engine, engine::general_purpose::STANDARD};
use flate2::{Compression, read::GzDecoder, write::GzEncoder};
use sha2::{Digest, Sha256};
use std::{
    fs, io,
    path::PathBuf,
    process::{Command, Output},
};
use tempfile::TempDir;

struct Project(TempDir);

impl Project {
    fn new() -> io::Result<Self> {
        let project = Self(tempfile::tempdir()?);
        let mut tar = tar::Builder::new(GzEncoder::new(Vec::new(), Compression::fast()));
        let mut header = tar::Header::new_gnu();
        let configure = br#"#!/bin/sh
set -eu
if [ "$1" = fail ]; then echo "intentional failure" >&2; exit 42; fi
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
	printf '%s\n' '#!/bin/sh' 'cat "$$LITHRA_ROOT/bin/message"' > "$(DESTDIR)$(prefix)/bin/demo"
	chmod +x "$(DESTDIR)$(prefix)/bin/demo"
	cp message "$(DESTDIR)$(prefix)/bin/message"
MAKE
"#;
        header.set_mode(0o755);
        header.set_size(u64::try_from(configure.len()).map_err(io::Error::other)?);
        header.set_cksum();
        tar.append_data(&mut header, "demo/configure", configure.as_slice())?;
        let notice = b"demo terms";
        header.set_size(u64::try_from(notice.len()).map_err(io::Error::other)?);
        header.set_mode(0o644);
        header.set_cksum();
        tar.append_data(&mut header, "demo/LICENSE", notice.as_slice())?;
        let data = tar.into_inner()?.finish()?;
        let hash = STANDARD.encode(Sha256::digest(&data));
        let dir = project.path(".lithra/downloads");
        fs::create_dir_all(&dir)?;
        let key = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .encode(Sha256::digest(format!("sha256-{hash}")));
        fs::write(dir.join(key), data)?;
        fs::write(
            project.path("archive.mr"),
            include_str!("fixtures/archive.mr")
                .replace("AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=", &hash),
        )?;
        fs::write(
            project.path("kit.mr"),
            r#"import lithra
pub pure fn package() -> lithra.Package {
    lithra.Package(name: "kit", version: "1", build: lithra.Build::Toolkit, dependencies: ["archive"])
}"#,
        )?;
        Ok(project)
    }
    fn path(&self, name: &str) -> PathBuf {
        self.0.path().join(name)
    }
    fn command(&self, args: &[&str]) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_lithra"));
        cmd.current_dir(self.0.path())
            .env_remove("LITHRA_SDK")
            .env("LITHRA_HOST_TOOLS", "1")
            .env("HOME", self.0.path())
            .env("PATH", "/usr/bin:/bin");
        if let Some((action, rest)) = args.split_first() {
            cmd.arg(action);
            if matches!(*action, "install" | "export" | "restore" | "run")
                && !rest.contains(&"--offline")
            {
                cmd.arg("--offline");
            }
            cmd.args(rest);
        }
        cmd
    }
    fn ok(&self, args: &[&str]) -> io::Result<Output> {
        let o = self.command(args).output()?;
        if !o.status.success() {
            return Err(io::Error::other(format!(
                "{args:?}: {}",
                String::from_utf8_lossy(&o.stderr)
            )));
        }
        Ok(o)
    }
    fn fails(&self, args: &[&str], reason: &str) -> io::Result<()> {
        let o = self.command(args).output()?;
        let err = String::from_utf8_lossy(&o.stderr);
        if o.status.success() || !err.contains(reason) {
            return Err(io::Error::other(format!(
                "{args:?}: expected failure containing {reason:?}, got {err}"
            )));
        }
        Ok(())
    }
}

const INSTALL: &[&str] = &["install", "kit", "--recipes", "."];

#[test]
fn build_run_export_and_restore_offline() {
    let p = Project::new().unwrap();
    p.fails(
        &[INSTALL, &["--offline", "--store", "empty"]].concat(),
        "offline: missing source",
    )
    .unwrap();
    let result = p
        .ok(&["run", "kit", "--recipes", ".", "--", "demo"])
        .unwrap();
    assert_eq!(result.stdout, b"--disable-doc\n");
    assert!(!p.path("result").is_symlink());

    let exported = p
        .ok(&[
            "export",
            "kit",
            "--recipes",
            ".",
            "--offline",
            "-o",
            "kit.tar.gz",
        ])
        .unwrap();
    assert!(String::from_utf8_lossy(&exported.stderr).contains("reuse  kit"));
    let file = fs::File::open(p.path("kit.tar.gz")).unwrap();
    tar::Archive::new(GzDecoder::new(file))
        .unpack(p.path("unpacked"))
        .unwrap();
    assert_eq!(
        fs::read(p.path("unpacked/share/lithra/licenses/archive/LICENSE")).unwrap(),
        b"demo terms"
    );
    let status = Command::new(p.path("unpacked/bin/demo"))
        .env("LITHRA_ROOT", p.path("unpacked"))
        .output()
        .unwrap();
    assert_eq!(status.stdout, result.stdout);
    let planned = p.ok(&["plan", "kit", "--recipes", "."]).unwrap();
    let saved = "unpacked/share/lithra/plan.json";
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&fs::read(p.path(saved)).unwrap()).unwrap(),
        serde_json::from_slice::<serde_json::Value>(&planned.stdout).unwrap()
    );
    fs::remove_file(p.path("archive.mr")).unwrap();
    let restored = p
        .command(&["restore", saved, "--offline"])
        .env("PATH", "")
        .output()
        .unwrap();
    assert!(restored.status.success(), "{restored:?}");
    assert_eq!(
        fs::read(p.path("result/bin/message")).unwrap(),
        result.stdout
    );
}

#[test]
fn failed_changes_preserve_active_and_previous_outputs() {
    let p = Project::new().unwrap();
    p.ok(INSTALL).unwrap();
    let first = fs::read_link(p.path("result")).unwrap();
    let edit = [
        INSTALL,
        &["--offline", "--set", r#"archive.flag="--two words""#],
    ]
    .concat();
    p.ok(&edit).unwrap();
    let second = fs::read_link(p.path("result")).unwrap();
    assert_ne!(first, second);
    assert_eq!(
        fs::read(second.join("bin/message")).unwrap(),
        b"--two words\n"
    );
    p.ok(&edit).unwrap();
    p.fails(
        &[INSTALL, &["--set", r#"archive.flag="fail""#]].concat(),
        "intentional failure",
    )
    .unwrap();
    assert_eq!(fs::read_link(p.path("result")).unwrap(), second);
    p.ok(&["rollback"]).unwrap();
    assert_eq!(fs::read_link(p.path("result")).unwrap(), first);
    p.ok(&["rollback"]).unwrap();
    assert_eq!(fs::read_link(p.path("result")).unwrap(), second);
    fs::write(first.join("bin/demo"), "tampered").unwrap();
    p.fails(&["rollback"], "damaged").unwrap();
    p.fails(INSTALL, "damaged").unwrap();
    assert_eq!(fs::read_link(p.path("result")).unwrap(), second);
}

#[test]
fn rejects_bad_hashes_and_preserves_unmanaged_files() {
    let p = Project::new().unwrap();
    fs::write(p.path("result"), "mine").unwrap();
    let wrong = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(Sha256::digest(
        "sha256-AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=",
    ));
    fs::write(p.path(".lithra/downloads").join(wrong), b"bad").unwrap();
    p.fails(
        &[
            INSTALL,
            &[
                "--set",
                r#"archive.hash="sha256-AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=""#,
            ],
        ]
        .concat(),
        "SHA-256 mismatch",
    )
    .unwrap();
    assert_eq!(fs::read_dir(p.path(".lithra/store")).unwrap().count(), 0);
    p.fails(INSTALL, "refusing to replace").unwrap();
    assert_eq!(fs::read(p.path("result")).unwrap(), b"mine");
    p.fails(
        &["export", "kit", "--recipes", ".", "-o", "result"],
        "exist",
    )
    .unwrap();
    assert_eq!(fs::read(p.path("result")).unwrap(), b"mine");
}

#[test]
fn rejects_unreachable_and_unsafe_plan_entries_before_building() {
    let p = Project::new().unwrap();
    let json = p.ok(&["plan", "kit", "--recipes", "."]).unwrap();
    let mut plan: serde_json::Value = serde_json::from_slice(&json.stdout).unwrap();
    plan["root"] = "archive".into();
    let save = |plan: &serde_json::Value| fs::write(p.path("bad.json"), plan.to_string());
    save(&plan).unwrap();
    p.fails(&["restore", "bad.json"], "unreachable").unwrap();
    plan["packages"][0]["name"] = "../outside".into();
    save(&plan).unwrap();
    p.fails(&["restore", "bad.json"], "invalid package name")
        .unwrap();
    assert_eq!(
        fs::read_dir(p.path(".lithra/downloads")).unwrap().count(),
        1
    );
    assert!(!p.path("result").exists());
}

#[test]
fn concurrent_installs_publish_one_output_and_detect_archive_damage() {
    use std::process::Stdio;
    let p = Project::new().unwrap();
    let a = p
        .command(INSTALL)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let b = p.ok(INSTALL).unwrap();
    let a = a.wait_with_output().unwrap();
    assert!(a.status.success(), "{a:?}");
    assert_eq!(a.stdout, b.stdout);
    assert_eq!(fs::read_dir(p.path(".lithra/store")).unwrap().count(), 2);
    let downloads = fs::read_dir(p.path(".lithra/downloads"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    fs::write(downloads, b"corrupt").unwrap();
    p.fails(
        &[INSTALL, &["--offline", "--set", r#"archive.flag="--new""#]].concat(),
        "SHA-256 mismatch",
    )
    .unwrap();
    assert_eq!(
        fs::read(p.path("result/bin/message")).unwrap(),
        b"--disable-doc\n"
    );
}

#[test]
fn toolkit_rejects_duplicate_executables() {
    let p = Project::new().unwrap();
    let json = p.ok(&["plan", "kit", "--recipes", "."]).unwrap();
    let mut plan: serde_json::Value = serde_json::from_slice(&json.stdout).unwrap();
    let mut other = plan["packages"][0].clone();
    other["name"] = "other".into();
    plan["packages"][1]["dependencies"] = serde_json::json!(["archive", "other"]);
    plan["packages"].as_array_mut().unwrap().insert(1, other);
    fs::write(p.path("collision.json"), plan.to_string()).unwrap();
    p.fails(&["restore", "collision.json"], "toolkit collision")
        .unwrap();
    assert!(!p.path("result").is_symlink());
}

#[test]
fn refuses_writes_through_an_active_link() {
    let p = Project::new().unwrap();
    p.ok(INSTALL).unwrap();
    p.fails(
        &[INSTALL, &["-o", "result/nested"]].concat(),
        "inside the package store",
    )
    .unwrap();
    p.fails(
        &[
            "export",
            "kit",
            "--recipes",
            ".",
            "-o",
            "result/bin/kit.tar.gz",
        ],
        "inside the package store",
    )
    .unwrap();
    p.ok(INSTALL).unwrap();
}

#[test]
fn dev_tasks_receipts_and_rebuilds_are_offline_and_do_not_activate() {
    let p = Project::new().unwrap();
    p.ok(&["dev", "--init"]).unwrap();
    p.fails(&["dev", "--init"], "exists").unwrap();
    let preview = p.ok(&["dev", "--plan"]).unwrap();
    assert!(String::from_utf8_lossy(&preview.stdout).contains("task  hello"));

    let recipe = r#"import lithra
pub pure fn dev() -> lithra.Dev {
    lithra.Dev(packages: ["archive"], tasks: [
        lithra.Task(name: "check", command: ["demo"]),
    ])
}"#;
    fs::write(p.path("dev.mr"), recipe).unwrap();
    let dev = ["dev", "--offline", "--recipes", "."];
    let record = p.ok(&[&dev[..], &["--receipt"]].concat()).unwrap().stdout;
    fs::write(p.path("dev.json"), &record).unwrap();
    let standalone = p
        .ok(&["receipt", "archive", "--offline", "--recipes", "."])
        .unwrap();
    fs::write(p.path("archive.json"), standalone.stdout).unwrap();
    p.ok(&["verify", "archive.json"]).unwrap();
    p.fails(
        &[&dev[..], &["--locked", "archive.json", "--task", "check"]].concat(),
        "differs from receipt",
    )
    .unwrap();
    let run = [&dev[..], &["--locked", "dev.json", "--task", "check"]].concat();
    assert_eq!(p.ok(&run).unwrap().stdout, b"--disable-doc\n");
    p.ok(&["verify", "dev.json"]).unwrap();
    p.ok(&["verify", "dev.json", "--rebuild"]).unwrap();
    assert!(!p.path("result").is_symlink());
    assert_eq!(
        p.ok(&[&dev[..], &["--receipt"]].concat()).unwrap().stdout,
        record
    );

    fs::write(p.path("dev.mr"), recipe.replace("\"demo\"", "\"false\"")).unwrap();
    p.fails(&run, "differs from receipt").unwrap();
    fs::write(p.path("dev.mr"), recipe).unwrap();
    let mut altered: serde_json::Value = serde_json::from_slice(&record).unwrap();
    altered["outputs"]["archive"] = "tampered".into();
    fs::write(p.path("broken.json"), altered.to_string()).unwrap();
    p.fails(&["verify", "broken.json"], "mismatch for archive")
        .unwrap();

    // A locked launch must never fall back to executing a build script.
    fs::rename(p.path(".lithra/store"), p.path("saved-store")).unwrap();
    p.fails(&run, "missing cached package archive").unwrap();
    p.fails(&["verify", "dev.json"], "missing cached package archive")
        .unwrap();
    p.ok(&["verify", "dev.json", "--rebuild"]).unwrap();
    assert_eq!(fs::read_dir(p.path(".lithra/store")).unwrap().count(), 0);

    let archive = fs::read_dir(p.path(".lithra/downloads"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    fs::write(archive, b"tampered").unwrap();
    p.fails(&run, "source hash mismatch").unwrap();
    p.fails(&["verify", "dev.json", "--rebuild"], "source hash mismatch")
        .unwrap();
}

#[test]
fn numbered_history_survives_recipe_loss_and_is_scoped_to_the_link() {
    let p = Project::new().unwrap();
    p.ok(INSTALL).unwrap();
    let first = fs::read_link(p.path("result")).unwrap();
    for flag in ["second", "third", "third"] {
        p.ok(&[INSTALL, &["--set", &format!("archive.flag=\"{flag}\"")]].concat())
            .unwrap();
    }
    let last = fs::read_link(p.path("result")).unwrap();
    fs::remove_file(p.path("kit.mr")).unwrap();
    let history = String::from_utf8(p.ok(&["history"]).unwrap().stdout).unwrap();
    assert_eq!(history.lines().count(), 3);
    assert!(history.contains("* 3"));
    let changes = p.ok(&["changes", "1", "3"]).unwrap();
    assert!(String::from_utf8_lossy(&changes.stdout).contains("~ archive"));
    p.fails(
        &["rollback", "--to", "1", "-o", "other"],
        "unknown generation",
    )
    .unwrap();
    p.fails(&["rollback", "--to", "0"], "unknown generation")
        .unwrap();
    p.ok(&["rollback", "--to", "1"]).unwrap();
    assert_eq!(fs::read_link(p.path("result")).unwrap(), first);
    p.ok(&["rollback"]).unwrap();
    assert_eq!(fs::read_link(p.path("result")).unwrap(), last);
    fs::write(first.join("bin/message"), "damaged").unwrap();
    p.fails(&["rollback", "--to", "1"], "damaged output")
        .unwrap();
    assert_eq!(fs::read_link(p.path("result")).unwrap(), last);
}

#[test]
fn new_native_tools_resolve_together_without_building_an_os() {
    let p = Project::new().unwrap();
    let tools = [
        "bash", "gawk", "grep", "gzip", "make", "rsync", "sed", "sqlite3", "tar",
    ];
    let file = p.path("dev.mr");
    let recipe = include_str!("../examples/dev.mr").replacen(
        "[\"jq\"]",
        &serde_json::to_string(&tools).unwrap(),
        1,
    );
    fs::write(&file, &recipe).unwrap();
    let plan = String::from_utf8(p.ok(&["dev", "--plan"]).unwrap().stdout).unwrap();
    for name in tools {
        assert!(plan.contains(&format!(" {name} ")));
    }
    assert!(!plan.contains("forge"));
    for (packages, reason) in [
        ("[\"system\"]", "native packages"),
        ("[\"jq\",\"jq\"]", "duplicate package"),
        ("[]", "empty toolkit"),
    ] {
        fs::write(
            &file,
            include_str!("../examples/dev.mr").replacen("[\"jq\"]", packages, 1),
        )
        .unwrap();
        p.fails(&["dev", "--plan"], reason).unwrap();
    }
}

#[test]
fn history_imports_two_link_profiles_before_an_upgrade() {
    let p = Project::new().unwrap();
    p.ok(INSTALL).unwrap();
    let first = fs::read_link(p.path("result")).unwrap();
    p.ok(&[INSTALL, &["--set", "archive.flag=\"next\""]].concat())
        .unwrap();
    for file in fs::read_dir(p.path(".lithra/previous")).unwrap() {
        let path = file.unwrap().path();
        if path.extension().is_some_and(|ext| ext == "json") {
            fs::remove_file(path).unwrap();
        }
    }
    let history = String::from_utf8(p.ok(&["history"]).unwrap().stdout).unwrap();
    assert_eq!(history.lines().count(), 2);
    assert!(history.contains("* 2"));
    p.ok(&["rollback", "--to", "1"]).unwrap();
    assert_eq!(fs::read_link(p.path("result")).unwrap(), first);
}

#[test]
fn native_builds_require_an_intact_sdk_or_explicit_host_mode() {
    let p = Project::new().unwrap();
    let command = || {
        let mut cmd = p.command(INSTALL);
        cmd.env_remove("LITHRA_HOST_TOOLS").env("PATH", "");
        cmd
    };
    let missing = command().output().unwrap();
    assert!(!missing.status.success());
    assert!(String::from_utf8_lossy(&missing.stderr).contains("native SDK unavailable"));
    p.ok(INSTALL).unwrap();
    let original = fs::read_link(p.path("result")).unwrap();
    let root = p.path(".lithra/sdk/root");
    for name in [
        "out/modern/bin/gcc",
        "out/rust/bin/rustc",
        "out/rust/bin/cargo",
        "go/bin/go",
        "sdk/bin/make",
    ] {
        let file = root.join(name);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, "placeholder").unwrap();
    }
    let id = p.ok(&["sdk-id", ".lithra/sdk/root"]).unwrap().stdout;
    fs::write(p.path(".lithra/sdk/digest"), &id).unwrap();
    fs::write(root.join("out/modern/bin/gcc"), "changed").unwrap();
    assert_ne!(id, p.ok(&["sdk-id", ".lithra/sdk/root"]).unwrap().stdout);
    // Even an existing host build of the exact recipe cannot satisfy this request.
    let bad = command().output().unwrap();
    assert!(!bad.status.success());
    assert!(
        String::from_utf8_lossy(&bad.stderr).contains("SDK digest mismatch"),
        "{bad:?}"
    );
    assert_eq!(fs::read_link(p.path("result")).unwrap(), original);
    let conflict = p
        .command(INSTALL)
        .env("LITHRA_SDK", p.path(".lithra/sdk"))
        .output()
        .unwrap();
    assert!(!conflict.status.success());
    assert!(String::from_utf8_lossy(&conflict.stderr).contains("choose either"));
}

#[test]
#[cfg(target_os = "linux")]
fn sdk_preparation_checks_arguments_and_preserves_destinations() {
    let p = Project::new().unwrap();
    p.fails(&["sdk", "machine", "--offline"], "--from-rustc")
        .unwrap();
    p.fails(
        &["sdk", "machine", "--fetch-only", "-o", "out"],
        "cannot be used",
    )
    .unwrap();
    let verify = [
        "sdk",
        "machine",
        "--offline",
        "--fetch-only",
        "--cache",
        "absent",
    ];
    p.fails(&verify, "expected a build machine").unwrap();
    fs::create_dir_all(p.path("machine/root/sdk/bin")).unwrap();
    fs::write(p.path("machine/root/sdk/bin/make"), "").unwrap();
    p.fails(&verify, "missing offline cache").unwrap();
    assert!(!p.path("absent").exists());

    let build = [
        "sdk",
        "machine",
        "--from-rustc",
        "compiler",
        "--offline",
        "-o",
        "out",
    ];
    p.fails(&build, "expected GCC and Rust").unwrap();
    assert!(!p.path("out").exists());
    fs::create_dir(p.path("out")).unwrap();
    fs::write(p.path("out/keep"), "original").unwrap();
    p.fails(&build, "destination already exists").unwrap();
    assert_eq!(fs::read_to_string(p.path("out/keep")).unwrap(), "original");
    fs::remove_dir_all(p.path("out")).unwrap();
    std::os::unix::fs::symlink("missing", p.path("out")).unwrap();
    p.fails(&build, "destination already exists").unwrap();
    assert!(p.path("out").is_symlink());
}

#[test]
fn from_source_bypasses_existing_outputs_without_switching() {
    let p = Project::new().unwrap();
    p.ok(INSTALL).unwrap();
    let active = fs::canonicalize(p.path("result")).unwrap();
    let mut previous = active.clone();
    for _ in 0..2 {
        let run = p
            .ok(&[
                "build",
                "kit",
                "--offline",
                "--recipes",
                ".",
                "--from-source",
            ])
            .unwrap();
        let out = PathBuf::from(String::from_utf8(run.stdout).unwrap().trim());
        assert_ne!(out, previous);
        assert!(out.join("bin/demo").is_file());
        assert!(String::from_utf8_lossy(&run.stderr).contains("build  archive"));
        assert_eq!(fs::canonicalize(p.path("result")).unwrap(), active);
        previous = out;
    }
}
