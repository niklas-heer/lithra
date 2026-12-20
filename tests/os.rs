use serde_json::Value;
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};
use tempfile::tempdir;

const EXAMPLE: &str = include_str!("../examples/studio.mr");
const LOCK: &str = include_str!("../examples/studio.lock");

#[allow(
    clippy::expect_used,
    reason = "a failure to launch the CLI fails this test"
)]
fn os(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_lithra"))
        .current_dir(dir)
        .env("PATH", "")
        .arg("os")
        .args(args)
        .output()
        .expect("launch lithra")
}

#[test]
fn edit_and_merge_morrow_without_using_a_store() {
    let tmp = tempdir().unwrap();
    let dir = tmp.path();
    assert!(os(dir, &["init"]).status.success());
    assert!(!os(dir, &["init"]).status.success());
    assert!(os(dir, &["fork", "other.mr"]).status.success());
    let ours = EXAMPLE.replace("studio", "mine");
    fs::write(dir.join("system.mr"), &ours).unwrap();
    fs::write(dir.join("other.mr"), EXAMPLE.replace("8080", "8081")).unwrap();
    let change = os(dir, &["diff", "other.mr"]);
    assert!(String::from_utf8_lossy(&change.stdout).contains("~ service site"));
    let merge = os(dir, &["merge", "other.mr", "-o", "both.mr"]);
    assert!(merge.status.success(), "{merge:?}");
    let plan = os(dir, &["-f", "both.mr", "plan"]);
    let json: Value = serde_json::from_slice(&plan.stdout).unwrap();
    assert_eq!(json["hostname"], "mine");
    assert!(
        json["services"][0]["run"]
            .as_str()
            .unwrap()
            .contains("8081")
    );
    fs::write(dir.join("other.mr"), EXAMPLE.replace("studio", "theirs")).unwrap();
    let bad = os(dir, &["merge", "other.mr", "-o", "conflict.mr"]);
    assert!(!bad.status.success());
    assert!(String::from_utf8_lossy(&bad.stderr).contains("merge conflict in hostname"));
    assert!(!dir.join("conflict.mr").exists());
    assert!(!dir.join(".lithra").exists());
    assert_eq!(fs::read_to_string(dir.join("system.mr")).unwrap(), ours);
}

#[test]
fn bindings_explain_real_dependencies_and_lock_drift() {
    let tmp = tempdir().unwrap();
    let dir = tmp.path();
    fs::write(dir.join("system.mr"), EXAMPLE).unwrap();
    fs::write(dir.join("system.lock"), LOCK).unwrap();
    let before = os(dir, &["plan"]);
    assert!(before.status.success());
    assert!(os(dir, &["bindings"]).status.success());
    let bindings = fs::read_to_string(dir.join("pkgs.mr")).unwrap();
    assert!(bindings.contains("pkg_jq"));
    assert!(!bindings.contains("pkg_linux") && !bindings.contains("pkg_oniguruma"));
    let recipe = EXAMPLE
        .replace("import lithra", "import lithra\nimport pkgs")
        .replace("\"jq\"", "pkgs.pkg_jq()");
    fs::write(dir.join("system.mr"), recipe).unwrap();
    assert_eq!(os(dir, &["plan"]).stdout, before.stdout);
    assert_eq!(os(dir, &["why", "oniguruma"]).stdout, b"jq -> oniguruma\n");
    assert_eq!(
        os(dir, &["why", "mbedtls"]).stdout,
        b"git -> curl -> mbedtls\n"
    );
    assert_eq!(
        os(dir, &["why", "ca-certificates"]).stdout,
        b"git -> curl -> ca-certificates\n"
    );
    fs::write(dir.join("system.mr"), EXAMPLE.replace("\"jq\"", "\"sed\"")).unwrap();
    let stale = os(dir, &["--offline", "build"]);
    assert!(!stale.status.success());
    assert!(String::from_utf8_lossy(&stale.stderr).contains("stale system lock"));
    assert!(!dir.join(".lithra").exists());
}

#[test]
fn reject_invalid_settings_and_external_build_sources_before_assembly() {
    let tmp = tempdir().unwrap();
    let dir = tmp.path();
    for invalid in [
        EXAMPLE.replace("user: \"dev\"", "user: \"missing\""),
        EXAMPLE.replace("\"jq\"", "\"--bad\""),
        EXAMPLE.replace("hostname:", "cpus: 0, hostname:"),
        EXAMPLE.replace("hostname:", "network: 42, hostname:"),
    ] {
        fs::write(dir.join("system.mr"), invalid).unwrap();
        assert!(!os(dir, &["plan"]).status.success());
    }
    fs::write(dir.join("system.lock"), LOCK).unwrap();
    std::os::unix::fs::symlink("system.lock", dir.join("alias")).unwrap();
    for source in ["../outside", "alias", "/etc/passwd"] {
        fs::write(
            dir.join("system.mr"),
            EXAMPLE.replace("hostname:", &format!("sources: [\"{source}\"], hostname:")),
        )
        .unwrap();
        assert!(!os(dir, &["--offline", "build"]).status.success());
        assert!(!dir.join(".lithra").exists());
    }
}

#[test]
fn offline_is_strict_and_keys_do_not_overwrite_files() {
    let tmp = tempdir().unwrap();
    let dir = tmp.path();
    fs::write(dir.join("system.mr"), EXAMPLE).unwrap();
    fs::write(dir.join("system.lock"), LOCK).unwrap();
    let lock = os(dir, &["--offline", "lock"]);
    assert!(!lock.status.success());
    assert!(String::from_utf8_lossy(&lock.stderr).contains("offline: missing source"));
    let args = ["keygen", "--public", "verify.pub", "--secret", "sign.key"];
    assert!(os(dir, &args).status.success());
    let key = fs::read(dir.join("sign.key")).unwrap();
    assert!(!os(dir, &args).status.success());
    assert_eq!(fs::read(dir.join("sign.key")).unwrap(), key);
    let pull = os(
        dir,
        &[
            "--offline",
            "pull",
            "https://invalid.example",
            "--public",
            "verify.pub",
        ],
    );
    assert!(String::from_utf8_lossy(&pull.stderr).contains("offline: cannot use a remote cache"));
    assert_eq!(fs::read_dir(dir.join(".lithra/store")).unwrap().count(), 0);
}

#[test]
#[cfg(feature = "editor")]
fn language_server_resolves_generated_modules() {
    use std::{io::Write, process::Stdio};
    let temp = tempdir().unwrap();
    let dir = temp.path();
    assert!(os(dir, &["init"]).status.success());
    fs::write(dir.join("system.lock"), LOCK).unwrap();
    assert!(os(dir, &["bindings"]).status.success());
    let text = EXAMPLE
        .replace("import lithra", "import lithra\nimport pkgs")
        .replace("\"jq\"", "pkgs.pkg_jq()");
    let uri = format!("file://{}", dir.join("system.mr").display());
    let (line, character) = text
        .lines()
        .enumerate()
        .find_map(|(i, s)| s.find("pkgs.").map(|offset| (i, offset.saturating_add(5))))
        .unwrap();
    let mut server = Command::new(env!("CARGO_BIN_EXE_lithra"))
        .args(["os", "lsp"])
        .current_dir(dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stream = server.stdin.take().unwrap();
    for message in [
        serde_json::json!({"id":1,"method":"initialize","params":{"capabilities":{}}}),
        serde_json::json!({"method":"initialized","params":{}}),
        serde_json::json!({"method":"textDocument/didOpen","params":{"textDocument":{"uri":uri,"languageId":"morrow","version":1,"text":text}}}),
        serde_json::json!({"id":2,"method":"textDocument/completion","params":{"textDocument":{"uri":uri},"position":{"line":line,"character":character}}}),
        serde_json::json!({"method":"textDocument/didChange","params":{"textDocument":{"uri":uri,"version":2},"contentChanges":[{"text":text.replace("hostname: \"studio\"","hostname: 42")}]}}),
        serde_json::json!({"id":3,"method":"shutdown","params":null}),
        serde_json::json!({"method":"exit","params":null}),
    ] {
        let mut frame = message;
        frame["jsonrpc"] = "2.0".into();
        let data = frame.to_string();
        write!(stream, "Content-Length: {}\r\n\r\n{data}", data.len()).unwrap();
    }
    drop(stream);
    let response = String::from_utf8(server.wait_with_output().unwrap().stdout).unwrap();
    assert!(response.contains("pkg_jq"), "{response}");
    assert!(response.contains("E0200"));
    assert!(!response.contains("E0100"));
}

#[test]
fn existing_disks_and_ephemeral_checks_are_protected() {
    let dir = tempdir().unwrap();
    let file = dir.path().join("data.img");
    fs::write(&file, b"important").unwrap();
    let create = os(dir.path(), &["state", "data.img"]);
    assert!(!create.status.success());
    assert!(String::from_utf8_lossy(&create.stderr).contains("already exists"));
    for args in [
        &["boot", "--check", "--state", "data.img"][..],
        &["boot", "--vnc", "5900", "--state", "data.img"],
        &["boot", "--nvme"],
        &["state", "new.img", "--mib", "1"],
    ] {
        assert_eq!(os(dir.path(), args).status.code(), Some(2));
    }
    assert_eq!(fs::read(&file).unwrap(), b"important");
    assert!(!dir.path().join(".lithra").exists());
}

#[test]
fn rejects_stale_archive_locks_and_invalid_restart_limits() {
    let dir = tempdir().unwrap();
    let recipe = dir.path().join("system.mr");
    fs::write(&recipe, EXAMPLE.replace("retries: 2", "retries: 11")).unwrap();
    assert!(!os(dir.path(), &["plan"]).status.success());
    fs::write(&recipe, EXAMPLE).unwrap();
    let mut lock: Value = serde_json::from_str(LOCK).unwrap();
    lock["format"] = 1.into();
    fs::write(recipe.with_extension("lock"), lock.to_string()).unwrap();
    let output = os(dir.path(), &["--offline", "build"]);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("stale system lock"));
    assert!(!dir.path().join(".lithra").exists());
}

#[test]
fn studio_pins_complete_sources_and_rejects_replaced_or_missing_inputs() {
    let tmp = tempdir().unwrap();
    let dir = tmp.path();
    fs::write(dir.join("system.mr"), EXAMPLE).unwrap();
    let original: Value = serde_json::from_str(LOCK).unwrap();
    let packages = original["packages"].as_array().unwrap();
    for expected in [
        "gcc",
        "binutils",
        "musl",
        "linux",
        "busybox",
        "jq",
        "oniguruma",
        "ripgrep",
        "git",
    ] {
        assert!(packages.iter().any(|p| p["name"] == expected), "{expected}");
    }
    for p in packages {
        let url = p["url"].as_str().unwrap();
        assert!(!["deb", "apk", "rpm"].iter().any(|suffix| {
            std::path::Path::new(url)
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case(suffix))
        }));
    }
    fs::write(dir.join("system.lock"), LOCK).unwrap();
    assert_eq!(os(dir, &["why", "linux"]).stdout, b"forge -> linux\n");
    assert_eq!(
        os(dir, &["--offline", "search", "ripgrep"]).stdout,
        b"ripgrep 15.2.0\n"
    );
    for key in ["name", "url", "version", "sha256", "dependencies", "remove"] {
        let mut bad = original.clone();
        let pins = bad["packages"].as_array_mut().unwrap();
        match key {
            "remove" => {
                pins.pop();
            }
            "dependencies" => pins[0][key] = serde_json::json!(["git"]),
            _ => pins[0][key] = "changed".into(),
        }
        fs::write(dir.join("system.lock"), bad.to_string()).unwrap();
        let output = os(dir, &["--offline", "build"]);
        assert!(!output.status.success());
        assert!(String::from_utf8_lossy(&output.stderr).contains("stale system lock"));
    }
}

#[test]
fn unknown_source_recipe_leaves_an_existing_lock_untouched() {
    let tmp = tempdir().unwrap();
    let dir = tmp.path();
    fs::write(
        dir.join("system.mr"),
        EXAMPLE.replace("\"jq\"", "\"missing-tool\""),
    )
    .unwrap();
    fs::write(dir.join("system.lock"), LOCK).unwrap();
    let output = os(dir, &["lock"]);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("unknown source package"));
    assert_eq!(fs::read_to_string(dir.join("system.lock")).unwrap(), LOCK);
}

#[test]
fn compare_and_restore_verified_boot_profiles_without_a_working_recipe() {
    use lithra::{
        Store,
        os::{Project, System},
    };
    use ring::signature::{Ed25519KeyPair, KeyPair};
    use sha2::{Digest, Sha256};

    let tmp = tempdir().unwrap();
    let dir = tmp.path();
    let recipe = dir.join("system.mr");
    let public = dir.join("verify.pub");
    let key = Ed25519KeyPair::from_seed_unchecked(&[7; 32]).unwrap();
    fs::write(&public, key.public_key().as_ref()).unwrap();
    fs::write(dir.join("system.lock"), LOCK).unwrap();
    let store = Store::open(&dir.join(".lithra"), true).unwrap();
    for host in ["alpha", "beta", "gamma"] {
        fs::write(&recipe, EXAMPLE.replace("studio", host)).unwrap();
        let project = Project::open(&recipe, System::read(&recipe).unwrap()).unwrap();
        let image = dir.join(project.key());
        fs::create_dir(&image).unwrap();
        let mut message = format!("lithra boot cache v1\n{}\n", project.key()).into_bytes();
        for name in ["vmlinuz", "initramfs.gz"] {
            let bytes = format!("{name} for {host}");
            fs::write(image.join(name), &bytes).unwrap();
            message.extend_from_slice(&Sha256::digest(bytes.as_bytes()));
        }
        fs::write(image.join("signature"), key.sign(&message).as_ref()).unwrap();
        project
            .pull(&store, dir.to_str().unwrap(), &public)
            .unwrap();
        project.activate(&store, &dir.join("current")).unwrap();
    }
    drop(store);
    fs::remove_file(recipe).unwrap();
    fs::remove_file(dir.join("system.lock")).unwrap();
    let list = os(dir, &["history"]);
    assert!(
        String::from_utf8_lossy(&list.stdout).contains("* 3  gamma"),
        "{list:?}"
    );
    let diff = os(dir, &["changes", "1", "3"]);
    assert!(
        String::from_utf8_lossy(&diff.stdout).contains("hostname"),
        "{diff:?}"
    );
    let record = os(dir, &["receipt", "1"]);
    assert!(record.status.success(), "{record:?}");
    fs::write(dir.join("one.json"), record.stdout).unwrap();
    assert!(!os(dir, &["verify", "one.json"]).status.success());
    assert!(os(dir, &["verify", "one.json", "1"]).status.success());
    assert!(
        !os(dir, &["verify", "one.json", "1", "--sources"])
            .status
            .success()
    );
    assert!(os(dir, &["rollback", "--to", "1"]).status.success());
    assert!(os(dir, &["verify", "one.json"]).status.success());
    let first = fs::read_link(dir.join("current")).unwrap();
    assert!(os(dir, &["rollback"]).status.success());
    fs::write(first.join("vmlinuz"), b"changed").unwrap();
    assert!(!os(dir, &["rollback", "--to", "1"]).status.success());
    assert!(!os(dir, &["verify", "one.json", "1"]).status.success());
    assert_eq!(
        fs::read_to_string(dir.join("current/vmlinuz")).unwrap(),
        "vmlinuz for gamma"
    );
}
