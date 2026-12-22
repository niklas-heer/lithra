//! Fork, preview and editor workflows. Stand-ins replace QEMU and the VNC viewer.
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::Path,
    process::{Command, Output},
};
use tempfile::{TempDir, tempdir};

const EXAMPLE: &str = include_str!("../examples/studio.mr");
const DESKTOP: &str = include_str!("../examples/desktop.mr");
const LOCK: &str = include_str!("../examples/studio.lock");

#[allow(
    clippy::expect_used,
    reason = "a failure to launch the CLI fails this test"
)]
fn run(dir: &Path, path: &str, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_lithra"))
        .current_dir(dir)
        .env("PATH", path)
        .env_remove("DISPLAY")
        .env_remove("WAYLAND_DISPLAY")
        .arg("os")
        .args(args)
        .output()
        .expect("launch lithra")
}

fn os(dir: &Path, args: &[&str]) -> Output {
    run(dir, "", args)
}

#[track_caller]
fn stdout(output: &Output) -> String {
    assert!(output.status.success(), "{output:?}");
    String::from_utf8_lossy(&output.stdout).into_owned()
}

#[track_caller]
fn stderr(output: &Output) -> String {
    assert!(!output.status.success(), "{output:?}");
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[allow(clippy::unwrap_used, reason = "a failed fixture fails this test")]
fn project(recipe: &str) -> TempDir {
    let tmp = tempdir().unwrap();
    fs::write(tmp.path().join("system.mr"), recipe).unwrap();
    tmp
}

#[test]
fn preview_a_fork_without_a_store_then_discard_only_that_fork() {
    let tmp = project(EXAMPLE);
    let dir = tmp.path();
    fs::write(dir.join("system.lock"), LOCK).unwrap();
    assert!(stdout(&os(dir, &["fork", "trial"])).contains("lithra os preview trial.mr"));
    let edited = EXAMPLE
        .replace("\"jq\", \"ripgrep\"", "\"fd\", \"ripgrep\"")
        .replace("8080 -h", "8081 -h");
    fs::write(dir.join("trial.mr"), &edited).unwrap();

    let text = stdout(&os(dir, &["preview", "trial", "--dry-run"]));
    for expected in [
        "trial.mr compared with its fork point",
        "- package jq",
        "+ package fd",
        "- pin oniguruma",
        "+ pin fd",
        "~ service site",
        "    run  ",
        "Lock: needs an update",
    ] {
        assert!(text.contains(expected), "missing {expected:?} in {text}");
    }
    assert_eq!(
        stdout(&os(dir, &["-f", "trial.mr", "preview", "--dry-run"])),
        text
    );
    assert!(stdout(&os(dir, &["preview", "--dry-run"])).contains("system.mr describes studio"));
    assert!(
        stderr(&os(dir, &["-f", "system.mr", "preview", "trial.mr"]))
            .contains("name the recipe once")
    );

    // A broken fork must still be easy to throw away.
    fs::write(dir.join("trial.mr"), "broken").unwrap();
    assert!(stdout(&os(dir, &["discard", "trial.mr"])).contains("Removed trial.mr"));
    for name in ["trial.mr", "trial.base", "trial.lock"] {
        assert!(!dir.join(name).exists(), "{name}");
    }
    assert!(stderr(&os(dir, &["discard", "system.mr"])).contains("not a fork"));
    assert_eq!(fs::read_to_string(dir.join("system.mr")).unwrap(), EXAMPLE);
    assert_eq!(fs::read_to_string(dir.join("system.lock")).unwrap(), LOCK);
    assert!(!dir.join(".lithra").exists());
}

#[test]
fn discard_refuses_unrelated_files_before_removing_anything() {
    let tmp = project(EXAMPLE);
    let dir = tmp.path();
    stdout(&os(dir, &["fork", "trial.mr"]));
    fs::write(dir.join("trial.lock"), "my notes").unwrap();
    assert!(stderr(&os(dir, &["discard", "trial.mr"])).contains("unrelated trial.lock"));
    fs::remove_file(dir.join("trial.lock")).unwrap();
    fs::remove_file(dir.join("trial.mr")).unwrap();
    std::os::unix::fs::symlink("system.mr", dir.join("trial.mr")).unwrap();
    assert!(stderr(&os(dir, &["discard", "trial.mr"])).contains("Expected a regular file"));
    assert!(dir.join("trial.base").exists());
    fs::remove_file(dir.join("trial.mr")).unwrap();
    // Finish a discard that stopped after removing the recipe.
    stdout(&os(dir, &["discard", "trial.mr"]));
    assert!(!dir.join("trial.base").exists());
}

#[test]
fn merge_keeps_the_only_edited_source_and_lists_every_conflict() {
    let tmp = project(EXAMPLE);
    let dir = tmp.path();
    stdout(&os(dir, &["fork", "trial.mr"]));
    let commented = EXAMPLE.replace(
        "        hostname: \"studio\"",
        "        // Shown at the prompt.\n        hostname: \"trial\"",
    );
    fs::write(dir.join("trial.mr"), &commented).unwrap();
    assert!(stdout(&os(dir, &["merge", "trial"])).contains("Saved merged.mr"));
    assert_eq!(
        fs::read_to_string(dir.join("merged.mr")).unwrap(),
        commented
    );
    assert!(stderr(&os(dir, &["merge", "trial"])).contains("merged.mr is not available"));
    assert!(stderr(&os(dir, &["merge", "merged.mr", "-o", "x.mr"])).contains("merged.base"));

    let ours = EXAMPLE
        .replace("\"studio\"", "\"ours\"")
        .replace("8080 -h", "8081 -h");
    fs::write(dir.join("system.mr"), &ours).unwrap();
    fs::write(
        dir.join("trial.mr"),
        commented.replace("8080 -h", "8082 -h"),
    )
    .unwrap();
    let text = stderr(&os(dir, &["merge", "trial.mr", "-o", "both.mr"]));
    for expected in [
        "merge conflict in hostname",
        "fork point: \"studio\"",
        "system.mr: \"ours\"",
        "trial.mr: \"trial\"",
        "merge conflict in service site",
    ] {
        assert!(text.contains(expected), "missing {expected:?} in {text}");
    }
    assert!(!dir.join("both.mr").exists());
}

#[test]
fn failed_forks_leave_no_files_behind() {
    let tmp = project(&EXAMPLE.replace("hostname:", "sources: [\"index.html\"], hostname:"));
    let dir = tmp.path();
    fs::create_dir(dir.join("other")).unwrap();
    assert!(stderr(&os(dir, &["fork", "other/trial.mr"])).contains("create the fork beside"));
    fs::write(
        dir.join("system.mr"),
        EXAMPLE
            .replace("import lithra", "import lithra\nimport pkgs")
            .replace("\"jq\"", "pkgs.pkg_jq()"),
    )
    .unwrap();
    assert!(stderr(&os(dir, &["plan"])).contains("Run lithra os bindings"));
    stdout(&os(dir, &["bindings"]));
    assert!(stderr(&os(dir, &["fork", "other/trial.mr"])).contains("pkgs.mr"));
    assert_eq!(fs::read_dir(dir.join("other")).unwrap().count(), 0);
}

#[test]
fn point_at_bad_packages_and_settings_before_opening_a_store() {
    let tmp = project(&EXAMPLE.replace("\"ripgrep\"", "\"rg\", \"oniguruma\", \"firefox\""));
    let dir = tmp.path();
    for args in [&["plan"][..], &["lock"], &["update"], &["preview"]] {
        let text = stderr(&os(dir, args));
        for expected in [
            "error[L0001]: unknown source package \"rg\"",
            "--> system.mr:6:26",
            "Did you mean \"ripgrep\"?",
            "Lithra adds oniguruma to a lock",
            "Run lithra os search",
        ] {
            assert!(text.contains(expected), "missing {expected:?} in {text}");
        }
    }
    for (from, to, expected) in [
        ("hostname:", "memory: 64, hostname:", "got 64"),
        ("user: \"dev\"", "user: \"web\"", "Add \"web\" to users"),
        ("\"jq\"", "\"git\"", "duplicate package \"git\""),
    ] {
        fs::write(dir.join("system.mr"), EXAMPLE.replace(from, to)).unwrap();
        let text = stderr(&os(dir, &["plan"]));
        assert!(
            text.contains(expected) && text.contains("--> system.mr:"),
            "{text}"
        );
    }
    fs::write(dir.join("system.mr"), EXAMPLE.replace("\"studio\"", "42")).unwrap();
    assert!(stderr(&os(dir, &["plan"])).contains("--> system.mr:5:19"));
    assert!(!dir.join(".lithra").exists());
}

#[test]
fn search_and_bindings_work_offline_and_preserve_user_code() {
    let tmp = project(EXAMPLE);
    let dir = tmp.path();
    assert_eq!(stdout(&os(dir, &["search", "rg"])), "ripgrep 15.2.0\n");
    assert!(stdout(&os(dir, &["search"])).contains("Query and edit JSON"));
    let none = os(dir, &["search", "ripgerp"]);
    assert!(none.status.success() && none.stdout.is_empty());
    assert!(String::from_utf8_lossy(&none.stderr).contains("Did you mean ripgrep?"));

    // Refresh modules generated by earlier releases.
    fs::write(
        dir.join("pkgs.mr"),
        "// Package names from a Lithra lock. Versions are resolved by the lock.\n/// jq 1\npub pure fn pkg_jq() -> String { \"jq\" }\n",
    )
    .unwrap();
    stdout(&os(dir, &["bindings"]));
    let bindings = fs::read_to_string(dir.join("pkgs.mr")).unwrap();
    assert!(bindings.contains("/// ripgrep 15.2.0. Search file contents"));
    assert!(
        fs::read_to_string(dir.join("morrow.toml"))
            .unwrap()
            .contains("pkgs = \"pkgs.mr\"")
    );
    let mine = format!("{bindings}pub pure fn mine() -> Int {{ 1 }}\n");
    fs::write(dir.join("pkgs.mr"), &mine).unwrap();
    assert!(stderr(&os(dir, &["bindings"])).contains("has your own code"));
    assert_eq!(fs::read_to_string(dir.join("pkgs.mr")).unwrap(), mine);
    assert!(!dir.join(".lithra").exists());
}

#[allow(clippy::unwrap_used, reason = "a failed fixture fails this test")]
fn script(path: &Path, body: &str) {
    fs::write(path, format!("#!/bin/sh\n{body}\n")).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

/// Publish a placeholder image through the signed cache so preview has nothing to compile.
#[allow(clippy::unwrap_used, reason = "a failed fixture fails this test")]
fn cache_image(dir: &Path, name: &str) {
    use lithra::{
        Store,
        os::{Lock, Project, System},
    };
    use ring::signature::{Ed25519KeyPair, KeyPair};
    use sha2::{Digest, Sha256};

    let recipe = dir.join(name);
    let sys = System::read(&recipe).unwrap();
    fs::write(
        recipe.with_extension("lock"),
        serde_json::to_vec(&Lock::resolve(&sys).unwrap()).unwrap(),
    )
    .unwrap();
    let project = Project::open(&recipe, sys).unwrap();
    let key = Ed25519KeyPair::from_seed_unchecked(&[7; 32]).unwrap();
    let public = dir.join("verify.pub");
    fs::write(&public, key.public_key().as_ref()).unwrap();
    let image = dir.join("shared").join(project.key());
    fs::create_dir_all(&image).unwrap();
    let mut message = format!("lithra boot cache v1\n{}\n", project.key()).into_bytes();
    for file in ["vmlinuz", "initramfs.gz"] {
        fs::write(image.join(file), file).unwrap();
        message.extend_from_slice(&Sha256::digest(file.as_bytes()));
    }
    fs::write(image.join("signature"), key.sign(&message).as_ref()).unwrap();
    let store = Store::open(&dir.join(".lithra"), true).unwrap();
    project
        .pull(&store, dir.join("shared").to_str().unwrap(), &public)
        .unwrap();
}

#[test]
fn preview_boots_a_fork_without_selecting_a_profile() {
    let tmp = project(EXAMPLE);
    let dir = tmp.path();
    stdout(&os(dir, &["fork", "trial.mr"]));
    fs::write(
        dir.join("trial.mr"),
        EXAMPLE.replace("\"studio\"", "\"trial\""),
    )
    .unwrap();
    assert!(
        stderr(&os(dir, &["--offline", "preview", "trial.mr"])).contains("Install QEMU"),
        "missing QEMU must stop the preview before a build"
    );
    assert!(!dir.join(".lithra").exists());

    cache_image(dir, "trial.mr");
    let bin = dir.join("bin");
    fs::create_dir(&bin).unwrap();
    let path = format!("{}:/usr/bin:/bin", bin.display());
    script(
        &bin.join("qemu-system-x86_64"),
        "echo \"$@\" >qemu.args; echo LITHRA CHECK PASSED",
    );
    // Top-level shortcuts forward flags after the subcommand.
    let args = ["preview", "trial.mr", "--check", "--offline"];
    let text = stdout(&run(dir, &path, &args));
    assert!(text.contains("Your boot profile is unchanged"));
    assert!(text.contains("lithra os discard trial.mr"));
    let qemu = fs::read_to_string(dir.join("qemu.args")).unwrap();
    assert!(qemu.contains("lithra.check") && qemu.contains("-nic none"));
    assert!(!dir.join("current").exists());

    script(&bin.join("qemu-system-x86_64"), "echo LITHRA CHECK FAILED");
    assert!(stderr(&run(dir, &path, &args)).contains("guest check failed"));
    assert!(
        stderr(&run(dir, &path, &["preview", "trial.mr", "--port", "5900"]))
            .contains("desktop: true")
    );
    // Switch takes the same recipe argument.
    script(&bin.join("qemu-system-x86_64"), "echo LITHRA CHECK PASSED");
    stdout(&run(dir, &path, &["--offline", "switch", "trial.mr"]));
    assert!(dir.join("current/system.json").is_file());
}

#[test]
fn preview_opens_a_viewer_when_the_desktop_answers() {
    use std::{
        io::Write,
        net::{Ipv4Addr, TcpListener},
        thread,
        time::{Duration, Instant},
    };
    let tmp = project(DESKTOP);
    let dir = tmp.path();
    cache_image(dir, "system.mr");
    let bin = dir.join("bin");
    fs::create_dir(&bin).unwrap();
    // QEMU stays up until the viewer has connected.
    script(
        &bin.join("qemu-system-x86_64"),
        "echo \"$@\" >qemu.args; n=0; until test -s viewer.args || test $n -ge 100; do n=$((n+1)); sleep 0.1; done",
    );
    script(
        &bin.join("viewer"),
        "echo \"$@\" >viewer.new; mv viewer.new viewer.args; exec sleep 30",
    );
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let port = listener.local_addr().unwrap().port().to_string();
    thread::spawn(move || {
        // The first connection closes early, like a guest that is still starting.
        drop(listener.accept());
        while let Ok((mut client, _)) = listener.accept() {
            let _ = client.write_all(b"RFB 003.008\n");
        }
    });
    let path = format!("{}:/usr/bin:/bin", bin.display());
    let started = Instant::now();
    let args = [
        "--offline",
        "preview",
        "--port",
        &port,
        "--viewer",
        "viewer",
    ];
    let output = run(dir, &path, &args);
    stdout(&output);
    // The viewer sleeps for 30 seconds unless preview closes it with the guest.
    assert!(started.elapsed() < Duration::from_secs(20));
    assert_eq!(
        fs::read_to_string(dir.join("viewer.args")).unwrap().trim(),
        format!("127.0.0.1::{port}")
    );
    let qemu = fs::read_to_string(dir.join("qemu.args")).unwrap();
    assert!(qemu.contains(&format!("restrict=on,hostfwd=tcp:127.0.0.1:{port}-:5900")));
    assert!(qemu.contains("lithra.display"));

    let console = ["--offline", "preview", "--console"];
    stdout(&run(dir, &path, &console));
    let qemu = fs::read_to_string(dir.join("qemu.args")).unwrap();
    assert!(!qemu.contains("hostfwd") && !qemu.contains("lithra.display"));
}

/// Send framed messages to the language server and collect its replies.
#[cfg(feature = "editor")]
#[allow(clippy::unwrap_used, reason = "a failed exchange fails this test")]
fn converse(
    dir: &Path,
    messages: impl IntoIterator<Item = serde_json::Value>,
) -> Vec<serde_json::Value> {
    use std::{io::Write, process::Stdio};
    let mut server = Command::new(env!("CARGO_BIN_EXE_lithra"))
        .args(["os", "lsp"])
        .current_dir(dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stream = server.stdin.take().unwrap();
    for mut message in messages {
        message
            .as_object_mut()
            .unwrap()
            .insert("jsonrpc".into(), "2.0".into());
        let body = message.to_string();
        write!(stream, "Content-Length: {}\r\n\r\n{body}", body.len()).unwrap();
    }
    drop(stream);
    let output = server.wait_with_output().unwrap();
    assert!(output.status.success());
    let raw = String::from_utf8(output.stdout).unwrap();
    let mut replies: Vec<serde_json::Value> = Vec::new();
    let mut rest = raw.as_str();
    while let Some((header, tail)) = rest.split_once("\r\n\r\n") {
        let size: usize = header.rsplit(' ').next().unwrap().parse().unwrap();
        replies.push(serde_json::from_str(tail.get(..size).unwrap()).unwrap());
        rest = tail.get(size..).unwrap();
    }
    replies
}

#[test]
#[cfg(feature = "editor")]
fn editor_completes_documents_and_corrects_packages() {
    use serde_json::{Value, json};

    let tmp = tempdir().unwrap();
    let dir = tmp.path();
    stdout(&os(dir, &["init"]));
    let uri = format!("file://{}", dir.join("system.mr").display());
    // A character outside the basic plane checks UTF-16 columns.
    let text = r#"import lithra

pub pure fn system() -> lithra.System {
    lithra.System(
        checks: ["echo 🦀"], packages: ["jq", "rg"],
        hostname: "studio",
    )
}
"#;
    let locate = |needle: &str, inside: usize| {
        let at = text.find(needle).unwrap() + inside;
        let before = text.get(..at).unwrap();
        let start = before.rfind('\n').map_or(0, |i| i + 1);
        json!({
            "line": before.matches('\n').count(),
            "character": before.get(start..).unwrap().encode_utf16().count(),
        })
    };
    let ask = |id: u32, method: &str, position: &Value| {
        json!({"id": id, "method": format!("textDocument/{method}"),
            "params": {"textDocument": {"uri": uri}, "position": position}})
    };
    let cursor = locate("\"rg\"", 3);
    let messages = [
        json!({"id": 1, "method": "initialize", "params": {"capabilities": {}}}),
        json!({"method": "initialized", "params": {}}),
        json!({"method": "textDocument/didOpen", "params": {"textDocument":
            {"uri": uri, "languageId": "morrow", "version": 1, "text": text}}}),
        ask(2, "completion", &cursor),
        ask(3, "hover", &locate("\"jq\"", 2)),
        json!({"id": 4, "method": "textDocument/codeAction", "params": {
            "textDocument": {"uri": uri}, "range": {"start": cursor, "end": cursor},
            "context": {"diagnostics": []}}}),
        ask(5, "completion", &locate("hostname:", 0)),
        ask(6, "hover", &locate("hostname:", 2)),
        json!({"method": "textDocument/didChange", "params": {
            "textDocument": {"uri": uri, "version": 2},
            "contentChanges": [{"text": EXAMPLE.replace("hostname:", "cpus: 99, hostname:")}]}}),
        json!({"method": "textDocument/didChange", "params": {
            "textDocument": {"uri": uri, "version": 3}, "contentChanges": [{"text": EXAMPLE}]}}),
        json!({"id": 7, "method": "shutdown", "params": null}),
        json!({"method": "exit", "params": null}),
    ];
    let replies = converse(dir, messages);
    let reply = |id: u32| &replies.iter().find(|r| r["id"] == id).unwrap()["result"];
    let diagnostics: Vec<_> = replies
        .iter()
        .filter(|r| r["method"] == "textDocument/publishDiagnostics")
        .map(|r| &r["params"]["diagnostics"])
        .collect();

    let trigger = &reply(1)["capabilities"]["completionProvider"]["triggerCharacters"];
    assert!(trigger.as_array().unwrap().contains(&"\"".into()));
    let items = reply(2)["items"].as_array().unwrap();
    let item = items.iter().find(|i| i["label"] == "ripgrep").unwrap();
    assert_eq!(item["detail"], "15.2.0");
    assert!(item["filterText"].as_str().unwrap().contains("rg"));
    assert_eq!(item["textEdit"]["range"]["start"], locate("\"rg\"", 1));
    assert_eq!(item["textEdit"]["range"]["end"], cursor);
    assert!(!items.iter().any(|i| i["label"] == "jq"));
    let hover = reply(3)["contents"]["value"].as_str().unwrap();
    assert!(hover.contains("**jq** 1.8.2") && hover.contains("oniguruma"));
    let action = &reply(4)[0];
    assert_eq!(action["title"], "Use ripgrep");
    assert_eq!(action["edit"]["changes"][&uri][0]["newText"], "\"ripgrep\"");
    let settings = reply(5)["items"].as_array().unwrap();
    let memory = settings.iter().find(|i| i["label"] == "memory").unwrap();
    assert!(memory["documentation"].as_str().unwrap().contains("MiB"));
    assert!(reply(6).to_string().contains("Host name of the guest"));

    assert_eq!(diagnostics[0][0]["code"], "L0001", "{diagnostics:?}");
    assert_eq!(diagnostics[0][0]["range"]["start"], locate("\"rg\"", 0));
    assert!(
        diagnostics[1][0]["message"]
            .as_str()
            .unwrap()
            .contains("cpus")
    );
    assert_eq!(diagnostics[2].as_array().unwrap().len(), 0);
}
