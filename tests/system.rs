//! Build a synthetic guest with an empty PATH and no network or VM.
use std::{
    fs,
    io::{self, Read},
    path::Path,
    process::Command,
};

use base64::{
    Engine,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
};
use flate2::{Compression, read::GzDecoder, write::GzEncoder};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

fn cli(dir: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_lithra"));
    command.env_clear().env("PATH", "").current_dir(dir);
    command
}

fn member(name: &str, data: &[u8]) -> io::Result<Vec<u8>> {
    let mut stream = tar::Builder::new(GzEncoder::new(Vec::new(), Compression::fast()));
    let mut header = tar::Header::new_gnu();
    header.set_mode(0o755);
    header.set_size(u64::try_from(data.len()).map_err(io::Error::other)?);
    header.set_cksum();
    stream.append_data(&mut header, name, data)?;
    stream.into_inner()?.finish()
}

fn fixture(dir: &Path) -> io::Result<Value> {
    let mut archive = member("metadata", b"ignored metadata")?;
    archive.extend(member("payload/kernel", b"test kernel")?);
    archive.extend(member("payload/shell", b"test busybox")?);
    let hash = format!("sha256-{}", STANDARD.encode(Sha256::digest(&archive)));
    let cache = dir.join(".lithra/downloads");
    fs::create_dir_all(&cache)?;
    fs::write(
        cache.join(URL_SAFE_NO_PAD.encode(Sha256::digest(&hash))),
        archive,
    )?;
    Ok(json!({"format":1,"root":"demo","packages":[{
        "name":"demo","version":"1","dependencies":[],
        "build":{"Linux":{"hostname":"demo","inputs":[{
            "name":"base","version":"1","url":"https://example.invalid/test.tar.gz","sha256":hash,
            "files":{"payload/kernel":"boot/vmlinuz","payload/shell":"bin/busybox"}
        }]}}
    }]}))
}

#[test]
fn empty_path_assembles_the_same_initramfs_in_two_fresh_stores() {
    let mut images = Vec::new();
    for _ in 0..2 {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let plan = fixture(dir).unwrap();
        fs::write(dir.join("plan.json"), plan.to_string()).unwrap();
        let result = cli(dir)
            .args(["restore", "plan.json", "--offline"])
            .output()
            .unwrap();
        assert!(result.status.success(), "{result:?}");
        assert_eq!(
            fs::read(dir.join("result/boot/vmlinuz")).unwrap(),
            b"test kernel"
        );
        let image = fs::read(dir.join("result/boot/initramfs.gz")).unwrap();
        let mut bytes = Vec::new();
        GzDecoder::new(image.as_slice())
            .read_to_end(&mut bytes)
            .unwrap();
        assert!(bytes.starts_with(b"070701"));
        assert_eq!(bytes.len() % 4, 0);
        for item in [
            "dev/console",
            "etc/hostname",
            "test busybox",
            "#!/bin/busybox sh",
            "TRAILER!!!",
        ] {
            assert!(
                bytes
                    .windows(item.len())
                    .any(|part| part == item.as_bytes()),
                "{item}"
            );
        }
        assert!(!bytes.windows(16).any(|part| part == b"ignored metadata"));
        images.push(image);
    }
    assert_eq!(images[0], images[1]);
}

#[test]
fn image_rejects_bad_names_missing_members_and_duplicate_destinations() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let plan = fixture(dir).unwrap();
    for (field, value, message) in [
        ("hostname", json!("bad\nname"), "invalid Linux hostname"),
        (
            "files",
            json!({"../kernel":"boot/vmlinuz"}),
            "invalid or duplicate",
        ),
        (
            "files",
            json!({"a":"usr/bin/../../etc","b":"boot/vmlinuz"}),
            "invalid or duplicate",
        ),
        (
            "files",
            json!({"a":"bin/busybox","b":"bin/busybox"}),
            "invalid or duplicate",
        ),
        (
            "files",
            json!({"payload/kernel":"boot/vmlinuz","absent":"bin/busybox"}),
            "missing files",
        ),
    ] {
        let mut broken = plan.clone();
        let system = &mut broken["packages"][0]["build"]["Linux"];
        if field == "hostname" {
            system[field] = value;
        } else {
            system["inputs"][0][field] = value;
        }
        fs::write(dir.join("bad.json"), broken.to_string()).unwrap();
        let result = cli(dir)
            .args(["restore", "bad.json", "--offline"])
            .output()
            .unwrap();
        assert!(
            !result.status.success() && String::from_utf8_lossy(&result.stderr).contains(message),
            "{result:?}"
        );
        assert!(!dir.join("result").is_symlink());
    }
}

#[test]
fn minimal_guest_uses_forge_without_any_binary_archives() {
    let dir = tempfile::tempdir().unwrap();
    let output = cli(dir.path())
        .args(["plan", "system", "--set", "system.toolbox=false"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let plan: Value = serde_json::from_slice(&output.stdout).unwrap();
    let system = &plan["packages"][0]["build"]["Linux"];
    assert_eq!(system["inputs"], json!([]));
    assert_eq!(system["packages"], json!([]));
    assert_eq!(system["source"], true);
    assert!(!dir.path().join(".lithra").exists());
}

#[test]
fn forge_distinguishes_sources_from_bootstrap_tools_and_previews_hostname() {
    let dir = tempfile::tempdir().unwrap();
    let output = cli(dir.path()).args(["plan", "forge"]).output().unwrap();
    assert!(output.status.success(), "{output:?}");
    let plan: Value = serde_json::from_slice(&output.stdout).unwrap();
    let build = &plan["packages"][0]["build"]["Forge"];
    let names = |role: &str| {
        build[role]
            .as_array()
            .unwrap()
            .iter()
            .map(|pin| pin["name"].as_str().unwrap())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        names("sources"),
        ["linux", "musl", "busybox", "make", "tinycc"]
    );
    assert!(names("bootstrap").contains(&"gcc"));
    let preview = cli(dir.path())
        .args(["diff", "forge", "--set", "forge.hostname=\"studio\""])
        .output()
        .unwrap();
    assert!(preview.status.success(), "{preview:?}");
    assert_eq!(
        String::from_utf8(preview.stdout).unwrap(),
        "~ forge\n  hostname: \"lithra\" -> \"studio\"\n"
    );
    assert!(!dir.path().join(".lithra").exists());
}

#[test]
fn forge_rejects_bad_archive_sets_before_starting_the_builder() {
    let dir = tempfile::tempdir().unwrap();
    let output = cli(dir.path()).args(["plan", "forge"]).output().unwrap();
    let original: Value = serde_json::from_slice(&output.stdout).unwrap();
    for (role, key, value, expected) in [
        (
            "bootstrap",
            "name",
            "../../escape",
            "invalid or duplicate bootstrap tool",
        ),
        (
            "bootstrap",
            "name",
            "replacement",
            "invalid or duplicate bootstrap tool",
        ),
        ("sources", "name", "make", "unknown or duplicate source"),
        ("sources", "url", "file:///etc/hostname", "HTTPS archive"),
        ("sources", "sha256", "no hash", "SHA-256"),
    ] {
        let mut plan = original.clone();
        plan["packages"][0]["build"]["Forge"][role][0][key] = json!(value);
        fs::write(dir.path().join("plan.json"), plan.to_string()).unwrap();
        let out = cli(dir.path())
            .args(["restore", "plan.json", "--offline"])
            .output()
            .unwrap();
        assert!(
            !out.status.success() && String::from_utf8_lossy(&out.stderr).contains(expected),
            "{out:?}"
        );
        assert!(!dir.path().join("result").is_symlink());
    }
}

#[test]
fn boot_rejects_incompatible_targets_before_creating_a_store() {
    let dir = tempfile::tempdir().unwrap();
    for (args, reason) in [
        (vec!["boot", "jq", "--offline"], "requires a Linux image"),
        (
            vec!["boot", "system", "--rebuild"],
            "requires a source system",
        ),
        (
            vec!["boot", "forge", "--check", "--rebuild"],
            "cannot be used with",
        ),
    ] {
        let output = cli(dir.path()).args(args).output().unwrap();
        assert!(
            !output.status.success() && String::from_utf8_lossy(&output.stderr).contains(reason),
            "{output:?}"
        );
    }
    assert!(!dir.path().join(".lithra").exists());
}

#[test]
fn offline_source_build_checks_downloads_before_invoking_bubblewrap() {
    if !cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let plan = cli(dir.path()).args(["plan", "forge"]).output().unwrap();
    let plan: Value = serde_json::from_slice(&plan.stdout).unwrap();
    let pin = plan["packages"][0]["build"]["Forge"]["sources"][0]["sha256"]
        .as_str()
        .unwrap();
    let downloads = dir.path().join(".lithra/downloads");
    fs::create_dir_all(&downloads).unwrap();
    fs::write(
        downloads.join(URL_SAFE_NO_PAD.encode(Sha256::digest(pin))),
        "damaged",
    )
    .unwrap();
    let output = cli(dir.path())
        .args(["install", "forge", "--offline"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("SHA-256 mismatch"),
        "{output:?}"
    );
    assert!(!dir.path().join("result").is_symlink());
    assert_eq!(
        fs::read_dir(dir.path().join(".lithra/store"))
            .unwrap()
            .count(),
        0
    );
}

#[test]
fn offline_kit_rejects_non_source_guests_without_publishing_a_file() {
    let dir = tempfile::tempdir().unwrap();
    let output = cli(dir.path())
        .args([
            "export",
            "system",
            "--with-inputs",
            "--offline",
            "-o",
            "kit.tar.gz",
        ])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("requires a source system"));
    assert!(!dir.path().join("kit.tar.gz").exists());
}

#[test]
fn boot_checks_the_serial_console_and_emulator_status() {
    use std::os::unix::fs::PermissionsExt;
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let plan = fixture(dir).unwrap();
    let hash = plan["packages"][0]["build"]["Linux"]["inputs"][0]["sha256"]
        .as_str()
        .unwrap();
    fs::write(dir.join("demo.mr"), format!(r#"import lithra
pub pure fn package() -> lithra.Package {{
    let input = lithra.Input(
        name: "base", version: "1", url: "https://example.invalid/test.tar.gz", sha256: "{hash}",
        files: ["payload/kernel": "boot/vmlinuz", "payload/shell": "bin/busybox"],
    )
    lithra.Package(name: "demo", version: "1", build: lithra.Build::Linux(lithra.Linux(hostname: "demo", inputs: [input])))
}}
"#)).unwrap();
    let emulator = dir.join("qemu-system-x86_64");
    fs::write(
        &emulator,
        r#"#!/bin/sh
set -eu
case " $* " in
  *" -nic none "*" -kernel "*" -initrd "*" lithra.check "*) ;;
  *) exit 2 ;;
esac
printf '%s\r\n' "$MESSAGE"
exit "$STATUS"
"#,
    )
    .unwrap();
    fs::set_permissions(&emulator, fs::Permissions::from_mode(0o755)).unwrap();
    for (message, status, ok) in [
        ("LITHRA CHECK PASSED", "0", true),
        ("LITHRA CHECK FAILED", "0", false),
        ("shutting down", "0", false),
        ("LITHRA CHECK PASSED", "1", false),
    ] {
        let out = cli(dir)
            .env("PATH", dir)
            .env("MESSAGE", message)
            .env("STATUS", status)
            .args(["boot", "demo", "--recipes", ".", "--offline", "--check"])
            .output()
            .unwrap();
        assert_eq!(out.status.success(), ok, "{out:?}");
        assert!(
            String::from_utf8_lossy(&out.stdout).contains(message),
            "{out:?}"
        );
    }
}

#[test]
fn toolbox_plan_binds_its_sources_and_rejects_mixed_inputs_before_build() {
    let dir = tempfile::tempdir().unwrap();
    let output = cli(dir.path()).args(["plan", "system"]).output().unwrap();
    let plan: Value = serde_json::from_slice(&output.stdout).unwrap();
    let image = &plan["packages"][0]["build"]["Linux"];
    assert_eq!(
        image["packages"],
        json!(["jq", "ripgrep", "fd", "bat", "fzf"])
    );
    let pins = image["pins"].as_array().unwrap();
    for name in [
        "gcc",
        "linux",
        "oniguruma",
        "ripgrep",
        "bat",
        "fd",
        "fzf",
        "jq",
    ] {
        assert!(pins.iter().any(|p| p["name"] == name), "{name}");
    }
    for (field, value, message) in [
        ("pins", json!([]), "stale source image pins"),
        ("packages", json!(["bat", "bat"]), "invalid source image"),
        ("source", json!(false), "source packages require"),
    ] {
        let mut bad = plan.clone();
        bad["packages"][0]["build"]["Linux"][field] = value;
        fs::write(dir.path().join("plan.json"), bad.to_string()).unwrap();
        let result = cli(dir.path())
            .args(["restore", "plan.json", "--offline", "-o", "result"])
            .output()
            .unwrap();
        assert!(!result.status.success());
        assert!(
            String::from_utf8_lossy(&result.stderr).contains(message),
            "{result:?}"
        );
    }
}

#[test]
fn self_host_rejects_missing_or_damaged_inputs_without_publishing() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let output = cli(root)
        .args([
            "self-host",
            "--project",
            "missing",
            "--offline",
            "-o",
            "seed",
        ])
        .output()
        .unwrap();
    assert!(!output.status.success());
    fs::write(root.join("project.tar.gz"), b"fixture").unwrap();
    let output = cli(root)
        .args([
            "self-host",
            "--project",
            "project.tar.gz",
            "--offline",
            "-o",
            "seed",
        ])
        .output()
        .unwrap();
    assert!(
        String::from_utf8_lossy(&output.stderr)
            .contains("offline: missing source https://static.rust-lang.org/")
    );
    for file in [
        "initramfs.gz",
        "vmlinuz",
        "sdk.tar.gz",
        "busybox",
        "rustc.tar.gz",
    ] {
        fs::write(root.join(file), b"corrupt").unwrap();
    }
    let output = cli(root)
        .args(["self-host", "--from", ".", "-o", "seed"])
        .output()
        .unwrap();
    assert!(String::from_utf8_lossy(&output.stderr).contains("SHA-256 mismatch for rustc.tar.gz"));
    assert!(!root.join("seed").exists());
    fs::write(root.join("seed"), b"existing").unwrap();
    let output = cli(root)
        .args([
            "self-host",
            "--project",
            "project.tar.gz",
            "--offline",
            "-o",
            "seed",
        ])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert_eq!(fs::read(root.join("seed")).unwrap(), b"existing");
}

#[test]
#[cfg(target_os = "linux")]
fn self_host_runner_verifies_the_returned_files_before_publication() {
    use std::os::unix::fs::PermissionsExt as _;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let vm = root.join("qemu-system-x86_64");
    fs::write(
        &vm,
        r#"#!/bin/bash
set -eu
while [[ $1 != -drive ]]; do shift; done
drive=${2#file=}
disk=${drive%%,if=*}
mkdir -p guest
cp parent/* guest/
if [[ $fault == different ]]; then echo changed >guest/lithra; fi
if [[ $fault != missing ]]; then echo 'Linux and initramfs reproduced byte for byte'; fi
(cd guest && sha256sum vmlinuz initramfs.gz lithra)
if [[ $fault == damaged ]]; then echo damage >guest/initramfs.gz; fi
tar cf "$disk" -C guest vmlinuz initramfs.gz lithra
echo 'LITHRA SELF-HOST PASSED'
"#,
    )
    .unwrap();
    fs::set_permissions(vm, fs::Permissions::from_mode(0o755)).unwrap();
    fs::create_dir(root.join("parent")).unwrap();
    let files = ["vmlinuz", "initramfs.gz", "lithra"];
    for name in files {
        fs::write(root.join("parent").join(name), name).unwrap();
    }
    let run = |fault: &str| {
        Command::new(concat!(env!("CARGO_MANIFEST_DIR"), "/scripts/self-host"))
            .current_dir(root)
            .env_clear()
            .env("PATH", format!("{}:/usr/bin:/bin", root.display()))
            .env("fault", fault)
            .args(["rebuild", "parent", "next"])
            .output()
    };
    for fault in ["missing", "damaged", "different"] {
        let result = run(fault).unwrap();
        assert!(!result.status.success(), "{fault}: {result:?}");
        assert!(!root.join("next").exists());
    }
    let result = run("none").unwrap();
    assert!(result.status.success(), "{result:?}");
    for name in files {
        assert_eq!(
            fs::read(root.join("next").join(name)).unwrap(),
            name.as_bytes()
        );
    }
    assert!(!run("none").unwrap().status.success());
}

#[test]
fn explicit_compiler_never_falls_back_to_the_host() {
    if !cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let compiler = dir.path().join("bootstrap");
    fs::create_dir_all(compiler.join("modern/bin")).unwrap();
    for path in [Path::new(""), Path::new("missing"), &compiler] {
        let output = cli(dir.path())
            .env("LITHRA_SOURCE_CC", path)
            .args(["install", "forge", "--offline"])
            .output()
            .unwrap();
        assert!(!output.status.success());
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("LITHRA_SOURCE_CC"),
            "{output:?}"
        );
    }
    assert!(!dir.path().join("result").is_symlink());
}

// The bootstrap scripts verify downloads with GNU sha256sum on the Linux host.
#[test]
#[cfg(target_os = "linux")]
fn bootstrap_checks_pins_before_execution_and_preserves_destinations() {
    let dir = tempfile::tempdir().unwrap();
    let run = || {
        Command::new(concat!(env!("CARGO_MANIFEST_DIR"), "/scripts/bootstrap"))
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .current_dir(dir.path())
            .args(["--offline", "--tinycc", "--cache", "sources", "-o", "tools"])
            .output()
            .unwrap()
    };
    let missing = run();
    assert!(!missing.status.success());
    assert!(String::from_utf8_lossy(&missing.stderr).contains("Missing offline input alt"));
    fs::write(dir.path().join("sources/alt"), "corrupt").unwrap();
    let damaged = run();
    assert!(!damaged.status.success());
    assert!(String::from_utf8_lossy(&damaged.stdout).contains("FAILED"));
    assert!(!dir.path().join("tools").exists());
    fs::write(dir.path().join("tools"), "original").unwrap();
    assert_eq!(run().status.code(), Some(2));
    assert_eq!(fs::read(dir.path().join("tools")).unwrap(), b"original");
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2);
}

#[test]
fn compiler_free_bootstrap_matches_the_morrow_forge_recipe() {
    use std::fmt::Write as _;
    let dir = tempfile::tempdir().unwrap();
    let plan = cli(dir.path()).args(["plan", "forge"]).output().unwrap();
    let plan: Value = serde_json::from_slice(&plan.stdout).unwrap();
    let forge = &plan["packages"][0]["build"]["Forge"];
    assert_eq!(forge["hostname"], "lithra");
    let mut pins = String::new();
    for field in ["sources", "bootstrap"] {
        for pin in forge[field].as_array().unwrap() {
            let hash = pin["sha256"]
                .as_str()
                .unwrap()
                .strip_prefix("sha256-")
                .unwrap();
            let hash = STANDARD.decode(hash).unwrap();
            for byte in hash {
                write!(pins, "{byte:02x}").unwrap();
            }
            writeln!(
                pins,
                " {} {}",
                pin["name"].as_str().unwrap(),
                pin["url"].as_str().unwrap()
            )
            .unwrap();
        }
    }
    assert_eq!(pins, include_str!("../scripts/seed/forge-sources"));
}

#[test]
fn disconnected_builders_reject_incomplete_inputs_before_launch() {
    let dir = tempfile::tempdir().unwrap();
    let run = |program: &str, args: &[&str]| {
        Command::new(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("scripts")
                .join(program),
        )
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .current_dir(dir.path())
        .args(args)
        .output()
        .unwrap()
    };
    fs::create_dir_all(dir.path().join("machine/boot")).unwrap();
    for file in [
        "machine/boot/vmlinuz",
        "machine/boot/initramfs.gz",
        "existing",
    ] {
        fs::write(dir.path().join(file), "original").unwrap();
    }
    for (script, args) in [
        ("toolroot", &["--seed", "machine", "-o", "result"][..]),
        (
            "rebuild",
            &["machine", "--rust", "--resume", "absent", "-o", "result"],
        ),
        ("renew", &["machine", "-o", "existing"]),
        (
            "renew",
            &["machine", "--from-gcc", "absent", "-o", "result"],
        ),
        ("boot-builder", &["machine", "--renew"]),
        ("boot-builder", &["machine", "--rust"]),
        ("boot-builder", &["machine", "--run", "absent"]),
        (
            "boot-builder",
            &["machine", "--run", "existing", "--disk", "result"],
        ),
        ("boot-builder", &["machine", "--disk", "existing"]),
        ("bootstrap", &["--tinycc", "--fetch-only", "-o", "result"]),
    ] {
        let output = run(script, args);
        assert_eq!(output.status.code(), Some(2), "{script} {output:?}");
    }
    fs::create_dir_all(dir.path().join("machine/root/recipe")).unwrap();
    fs::write(dir.path().join("machine/root/recipe/archives"), "pins").unwrap();
    for (script, args) in [
        (
            "boot-builder",
            &["machine", "--gcc", "--disk", "result"][..],
        ),
        ("rebuild", &["machine", "--rust", "-o", "result"]),
    ] {
        let output = run(script, args);
        assert_eq!(output.status.code(), Some(2));
        assert!(String::from_utf8_lossy(&output.stderr).contains("seed machine"));
        assert!(!dir.path().join("result").exists());
    }
    let missing = run(
        "bootstrap",
        &["--offline", "--fetch-only", "--rust", "--cache", "sources"],
    );
    assert!(!missing.status.success());
    assert!(String::from_utf8_lossy(&missing.stderr).contains("Missing offline input alt"));
    assert_eq!(fs::read(dir.path().join("existing")).unwrap(), b"original");
    assert!(!dir.path().join("result").exists());
    assert!(!dir.path().join("absent").exists());
}

#[test]
#[cfg(target_os = "linux")]
fn toolroot_rejects_damaged_runtime_sources_before_unpacking_the_sdk() {
    use std::os::unix::fs::PermissionsExt as _;
    let dir = tempfile::tempdir().unwrap();
    for folder in ["boot", "modern/bin", "sdk", "cache"] {
        fs::create_dir_all(dir.path().join(folder)).unwrap();
    }
    for file in [
        "boot/config",
        "modern/bin/g++",
        "sdk/sdk.tar.gz",
        "cache/tool-glibc",
    ] {
        fs::write(dir.path().join(file), "bad").unwrap();
    }
    fs::set_permissions(
        dir.path().join("modern/bin/g++"),
        fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    let output = Command::new(concat!(env!("CARGO_MANIFEST_DIR"), "/scripts/toolroot"))
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .current_dir(dir.path())
        .args([
            "--offline",
            "--seed",
            ".",
            "--cache",
            "cache",
            "-o",
            "machine",
        ])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stdout).contains("tool-glibc: FAILED"));
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 4);
}

#[test]
#[cfg(target_os = "linux")]
fn renewal_carries_only_verified_inputs_for_another_cold_build() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for folder in ["root", "cache"] {
        fs::create_dir(root.join(folder)).unwrap();
    }
    let seed = Path::new(env!("CARGO_MANIFEST_DIR")).join("scripts/seed");
    for file in ["fetch", "root/renew-inputs"] {
        fs::copy(seed.join(file), root.join(file)).unwrap();
    }
    let pin = "41cf6794ba4200b839c53531555f0f3998df4cbb01a4d5cb0b94e3ca5e23947d";
    for (list, names) in [
        ("sources", &["musl", "tinycc", "gcc10", "mrustc"][..]),
        ("forge-sources", &["musl", "tinycc", "linux"]),
        ("root/sources", &["glibc"]),
    ] {
        use std::fmt::Write as _;
        let mut contents = String::new();
        for name in names {
            writeln!(contents, "{pin} {name} -").unwrap();
        }
        fs::write(root.join(list), contents).unwrap();
    }
    let files = ["musl", "tinycc", "gcc10", "forge-linux", "tool-glibc"];
    for name in files {
        fs::write(root.join("cache").join(name), "source").unwrap();
    }
    fs::write(root.join("cache/unrelated"), "private").unwrap();
    let stage = |output: &str| {
        Command::new("/bin/bash")
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .current_dir(root)
            .args(["root/renew-inputs", "cache", output])
            .output()
            .unwrap()
    };
    assert!(stage("good").status.success());
    assert_eq!(
        fs::read_dir(root.join("good/sources")).unwrap().count(),
        files.len()
    );
    fs::write(root.join("cache/tool-glibc"), "broken").unwrap();
    let bad = stage("damaged");
    assert!(!bad.status.success());
    assert!(String::from_utf8_lossy(&bad.stdout).contains("tool-glibc: FAILED"));
    fs::remove_file(root.join("cache/tool-glibc")).unwrap();
    std::os::unix::fs::symlink("musl", root.join("cache/tool-glibc")).unwrap();
    assert!(!stage("linked").status.success());
}

// The mock replaces QEMU, but boot-builder still runs under the host's Bash.
#[test]
#[cfg(target_os = "linux")]
fn boot_checks_distinguish_reuse_from_a_cold_build() {
    use std::os::unix::fs::PermissionsExt as _;
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("boot")).unwrap();
    for file in ["boot/vmlinuz", "boot/initramfs.gz", "saved.img"] {
        fs::write(dir.path().join(file), "fixture").unwrap();
    }
    let emulator = dir.path().join("qemu-system-x86_64");
    fs::write(
        &emulator,
        r#"#!/bin/bash
set -eu
[[ " $* " == *' -nic none '* ]]
if [[ $* == *'lithra.stage=renew'* ]]; then
    [[ $* == *'-kernel ./EFI/BOOT/BOOTX64.EFI -initrd ./boot/renew.cpio'* ]]
    [[ $* != *'-drive '* ]]
fi
if [[ $* == *'lithra.disks=readonly'* ]]; then
    [[ $* == *'file=saved.img,format=raw,if=virtio,readonly=on'* ]]
fi
printf '%s\n' "$SERIAL"
"#,
    )
    .unwrap();
    fs::set_permissions(&emulator, fs::Permissions::from_mode(0o755)).unwrap();
    let boot = |args: &[&str], serial: &str| {
        Command::new(concat!(env!("CARGO_MANIFEST_DIR"), "/scripts/boot-builder"))
            .env_clear()
            .env("PATH", format!("{}:/usr/bin:/bin", dir.path().display()))
            .env("SERIAL", serial)
            .current_dir(dir.path())
            .arg(".")
            .args(args)
            .output()
            .unwrap()
            .status
            .success()
    };
    let cold = "LITHRA BOOTSTRAP PASSED (tinycc)\r\nLITHRA SEED PASSED\r";
    let warm = "LITHRA REUSE PASSED (rust-std)";
    let reuse = ["--rust-std", "--run", "saved.img"];
    assert!(boot(&[], cold));
    assert!(!boot(&[], warm));
    assert!(!boot(&[], "LITHRA SEED PASSED"));
    assert!(boot(&reuse, warm));
    assert!(!boot(&reuse, cold));
    assert!(!boot(&reuse, "LITHRA REUSE PASSED (tinycc)"));
    let rustc = ["--rustc", "--run", "saved.img"];
    assert!(!boot(&rustc, warm));
    assert!(boot(&rustc, "LITHRA REUSE PASSED (rustc)"));

    fs::create_dir_all(dir.path().join("EFI/BOOT")).unwrap();
    fs::write(dir.path().join("EFI/BOOT/BOOTX64.EFI"), "kernel").unwrap();
    fs::write(dir.path().join("boot/renew.cpio"), "sources").unwrap();
    let renewal = "LITHRA BOOTSTRAP PASSED (renew)\nLITHRA SEED PASSED";
    assert!(boot(&["--renew"], renewal));
    assert!(!boot(&["--renew"], cold));
    assert!(!boot(&["--renew"], "LITHRA BOOTSTRAP PASSED (renew)"));
    assert!(!boot(&["--renew", "--run", "saved.img"], renewal));
}

// Exercise the guest recipe without installing either compiler on the test host.
#[test]
#[cfg(target_os = "linux")]
fn portable_build_only_relaxes_the_rust_version_for_the_first_checkpoint() {
    let run = |compiler: &str, cargo: &str| {
        let dir = tempfile::tempdir().unwrap();
        Command::new("/bin/bash")
            .env_clear()
            .env("COMPILER", compiler)
            .env("CARGO_VERSION", cargo)
            .current_dir(dir.path())
            .args([
                "-c",
                r#"rustc() { echo "rustc $COMPILER"; }
cargo() {
    if [[ $1 == --version ]]; then echo "cargo $CARGO_VERSION (test)"; return; fi
    echo "$@"
    if [[ " $* " == *' --release '* ]]; then
        test -z "${RUSTC_WRAPPER:-}"
        [[ $CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS == *+crt-static* ]]
        grep -Fxq 'INPUT(-lgcc)' .cargo/libgcc_eh.a
        output=target/x86_64-unknown-linux-gnu/release
    else
        test -x "$RUSTC_WRAPPER"
        output=target/debug
    fi
    mkdir -p "$output"
    cp /bin/true "$output/lithra"
}
# The crate reader leaves its loop variable in the caller's shell.
source() { project=$work; version=; mkdir -p .cargo; }
readelf() { echo "No dynamic section"; }
. "$1" "$PWD" /unused 2"#,
                "guest-test",
                concat!(env!("CARGO_MANIFEST_DIR"), "/scripts/seed/root/lithra"),
            ])
            .output()
            .unwrap()
    };
    let current = run("1.97.1 (test)", "1.97.1");
    assert!(current.status.success(), "{current:?}");
    let flags = String::from_utf8_lossy(&current.stdout);
    assert!(flags.contains("build --frozen --release --target x86_64-unknown-linux-gnu"));
    assert!(!flags.contains("--ignore-rust-version"));
    let first = run("1.90.0-stable-mrustc", "1.90.0");
    assert!(first.status.success(), "{first:?}");
    assert!(
        String::from_utf8_lossy(&first.stdout).contains("build --frozen --ignore-rust-version")
    );
    assert!(!run("1.97.1 (test)", "1.90.0").status.success());
    assert!(!run("1.96.1 (test)", "1.96.1").status.success());
}

// The compiler bootstrap rewrites layout checks in place with GNU sed.
#[test]
#[cfg(target_os = "linux")]
fn rust_layout_checks_keep_the_original_size_and_alignment_conditions() {
    let dir = tempfile::tempdir().unwrap();
    let unit = dir.path().join("unit.c");
    fs::write(
        &unit,
        concat!(
            "typedef char tBANG;\n",
            "typedef char sizeof_assert_A$1[ (sizeof(struct S) == 8) ? 1 : -1 ];\n",
            "typedef char alignof_assert_B [ (ALIGNOF(struct S) == 4) ? 1 : -1 ];\n",
            "typedef char sizeof_assert_C[sizeof(int)];\n",
        ),
    )
    .unwrap();
    let output = Command::new("/bin/bash")
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/scripts/seed/layout-checks"
        ))
        .arg(&unit)
        .output()
        .unwrap();
    assert!(output.status.success());
    assert_eq!(
        fs::read_to_string(unit).unwrap(),
        concat!(
            "typedef char tBANG;\n",
            "_Static_assert(sizeof(struct S) == 8, \"Rust layout mismatch\");\n",
            "_Static_assert(ALIGNOF(struct S) == 4, \"Rust layout mismatch\");\n",
            "typedef char sizeof_assert_C[sizeof(int)];\n",
        )
    );
}

#[test]
#[cfg(target_os = "linux")]
fn rust_boot_log_requires_one_cold_boot_and_every_compiler_in_order() {
    let serial = include_str!("fixtures/boots/first.log");
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("serial");
    let project = dir.path().join("project.tar");
    fs::write(&project, b"different project").unwrap();
    let check = |text: &str, archive: Option<&Path>| {
        fs::write(&log, text).unwrap();
        Command::new(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/scripts/check-rust-boot"
        ))
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .arg(&log)
        .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/scripts/seed/sources"))
        .args(archive)
        .output()
        .unwrap()
        .status
        .success()
    };
    assert!(!check(serial, Some(&project)));
    let check = |text: &str| check(text, None);
    assert!(check(&serial.replace('\n', "\r\n")));
    assert!(check(include_str!("fixtures/boots/full/first.log")));
    assert!(check(include_str!("fixtures/boots/full/second.log")));
    let mut lines = serial.lines();
    let boot = lines.next().unwrap();
    let sources = lines.next().unwrap();
    let other_boot = "LITHRA RUST START ffffffff-ffff-ffff-ffff-ffffffffffff";
    assert!(!check(&serial.replace(boot, other_boot)));
    let source_hash = sources.strip_suffix("  /recipe/sources").unwrap();
    assert!(!check(&serial.replace(source_hash, &"0".repeat(64))));
    assert!(!check(&serial.replace("10.5.0\n", "10.5.1\n")));
    assert!(!check(&serial.replace("LITHRA SEED PASSED", "")));
    assert!(!check(&format!("{serial}LITHRA REUSE PASSED (rust)\n")));
    assert!(!check(&serial.repeat(2)));
    assert!(!check(&serial.replace("cargo 1.94.1", "cargo 1.94.0")));
    assert!(!check(&serial.replace(
        "with /build/toolchains/1.95.0",
        "with /build/toolchains/1.90.0"
    )));
    assert!(!check(
        &serial.replace("/out/lithra/bin/lithra", "/tmp/lithra")
    ));
    assert!(!check(&format!("{serial}LITHRA SEED FAILED\n")));
}

#[test]
#[cfg(target_os = "linux")]
fn rust_release_comparison_checks_installed_libraries_and_rejects_shared_files() {
    use std::os::unix::fs::PermissionsExt;
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let driver = "lib/librustc_driver-123.so";
    for name in ["a", "b"] {
        for file in [
            "bin/rustc",
            "bin/rustdoc",
            "bin/cargo",
            driver,
            "lib/rustlib/x86_64-unknown-linux-gnu/bin/llc",
            "lib/rustlib/x86_64-unknown-linux-gnu/bin/rust-lld",
            "lib/rustlib/x86_64-unknown-linux-gnu/lib/libcore-123.rlib",
            "lib/rustlib/x86_64-unknown-linux-gnu/lib/libstd-123.rlib",
        ] {
            let path = root.join(name).join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, "abc").unwrap();
            fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
        }
    }
    let compare = || {
        Command::new(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/scripts/compare-rust-machines"
        ))
        .current_dir(root)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .args(["--release", "a", "b"])
        .output()
    };
    let report = compare().unwrap();
    assert!(report.status.success());
    assert_eq!(String::from_utf8(report.stdout).unwrap().lines().count(), 8);
    let a = root.join("a").join(driver);
    let b = root.join("b").join(driver);
    fs::write(&b, "abd").unwrap();
    assert!(!compare().unwrap().status.success());
    fs::remove_file(&b).unwrap();
    fs::hard_link(&a, &b).unwrap();
    assert!(!compare().unwrap().status.success());
    fs::remove_file(a).unwrap();
    fs::remove_file(b).unwrap();
    assert!(!compare().unwrap().status.success());
}

#[test]
#[cfg(target_os = "linux")]
fn compares_every_retained_release_and_requires_independent_chains() {
    use std::os::unix::fs::PermissionsExt;
    let temp = rust_machines().unwrap();
    let root = temp.path();
    for host in ["a", "b"] {
        let run = root.join(host);
        let machine = run.join("machine");
        fs::create_dir(&machine).unwrap();
        for name in ["root", "boot"] {
            fs::rename(run.join(name), machine.join(name)).unwrap();
        }
        let manifest = compare_machines(&run, "--manifest", "machine").unwrap();
        assert!(manifest.status.success());
        fs::write(run.join("machine.manifest"), manifest.stdout).unwrap();
        let write = |path: &Path| {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, "abc").unwrap();
            fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
        };
        for file in [
            "usr/bin/tcc",
            "bin/gcc",
            "bin/g++",
            "modern/bin/gcc",
            "modern/bin/g++",
            "rust/bin/mrustc",
            "lithra/bin/lithra",
        ] {
            write(&run.join("installed").join(file));
        }
        for version in [
            "1.90.0", "1.91.1", "1.92.0", "1.93.1", "1.94.1", "1.95.0", "1.96.1", "1.97.1",
        ] {
            let path = run.join("build/src/toolchains").join(version);
            for file in [
                "bin/rustc",
                "bin/cargo",
                "bin/rustdoc",
                "bin/rustc_binary",
                "lib/librustc_driver-123.so",
                "lib/rustlib/x86_64-unknown-linux-gnu/lib/libstd-123.rlib",
            ] {
                write(&path.join(file));
                if version == "1.97.1" {
                    write(&run.join("installed/rust").join(file));
                }
            }
        }
    }
    let compare = || {
        Command::new(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/scripts/compare-chains"
        ))
        .current_dir(root)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .args(["a", "b"])
        .output()
        .unwrap()
    };
    let report = compare();
    assert!(
        report.status.success(),
        "{}",
        String::from_utf8_lossy(&report.stderr)
    );
    assert_eq!(
        String::from_utf8(report.stdout).unwrap().lines().count(),
        12
    );
    let mid = "build/src/toolchains/1.94.1/bin/rustc";
    let next = root.join("b").join(mid);
    fs::write(&next, "abd").unwrap();
    assert!(!compare().status.success());
    fs::remove_file(&next).unwrap();
    fs::hard_link(root.join("a").join(mid), &next).unwrap();
    assert!(!compare().status.success());
    for name in ["a", "b"] {
        fs::remove_file(root.join(name).join(mid)).unwrap();
    }
    assert!(!compare().status.success());
}

#[cfg(target_os = "linux")]
fn rust_machines() -> io::Result<tempfile::TempDir> {
    use std::os::unix::fs::symlink;
    let temp = tempfile::tempdir()?;
    let root = temp.path();

    for name in ["a", "b"] {
        let machine = root.join(name);
        for file in rust_machine_paths().chain([
            "root/recipe/root/config",
            "root/recipe/rust",
            "root/init",
            "root/usr/bin/cmake",
            "root/usr/bin/ninja",
            "root/usr/lib/extra\nfile",
        ]) {
            let path = machine.join(file);
            fs::create_dir_all(
                path.parent()
                    .ok_or_else(|| io::Error::other("missing parent"))?,
            )?;
            fs::write(path, "abc")?;
        }
        symlink("work/src", machine.join("root/build"))?;
    }
    Ok(temp)
}

#[cfg(target_os = "linux")]
fn rust_machine_paths() -> impl Iterator<Item = &'static str> {
    include_str!("fixtures/boots/rust-builder/repeated/machine.sha256")
        .lines()
        .filter_map(|line| line.split_once("  ").map(|(_, path)| path))
}

#[cfg(target_os = "linux")]
fn compare_machines(root: &Path, first: &str, second: &str) -> io::Result<std::process::Output> {
    Command::new(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/scripts/compare-rust-machines"
    ))
    .env_clear()
    .env("PATH", "/usr/bin:/bin")
    .current_dir(root)
    .args([first, second])
    .output()
}

#[test]
#[cfg(target_os = "linux")]
fn machine_report_covers_content_permissions_and_link_targets_across_hosts() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let temp = rust_machines().unwrap();
    let root = temp.path();
    let report = |name| {
        let result = compare_machines(root, "--manifest", name).unwrap();
        assert!(result.status.success());
        String::from_utf8(result.stdout).unwrap()
    };
    let original = report("a");
    assert_eq!(original, report("b"));
    assert_eq!(original.lines().count(), 9);
    let changed = |label: &str| {
        let current = report("b");
        let differences = original
            .lines()
            .zip(current.lines())
            .filter(|(left, right)| left != right)
            .map(|(_, right)| right.split_once("  ").unwrap().1)
            .collect::<Vec<_>>();
        assert_eq!(differences, [label]);
    };
    let file = root.join("b/root/usr/lib/extra\nfile");
    fs::write(&file, "abd").unwrap();
    changed("contents");
    fs::write(&file, "abc").unwrap();
    let link = root.join("b/root/build");
    fs::remove_file(&link).unwrap();
    symlink("work/src\n", link).unwrap();
    changed("targets");
    fs::set_permissions(
        root.join("a/root/usr/lib/extra\nfile"),
        fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    assert_ne!(original, report("a"));
    fs::remove_file(root.join("a/boot/vmlinuz")).unwrap();
    let missing = compare_machines(root, "--manifest", "a").unwrap();
    assert!(!missing.status.success() && missing.stdout.is_empty());
}

#[test]
#[cfg(target_os = "linux")]
fn compares_rust_machine_images_and_unpacked_roots() {
    use std::fmt::Write as _;
    use std::os::unix::fs::{PermissionsExt, symlink};
    let temp = rust_machines().unwrap();
    let root = temp.path();
    let compare = |second: &str| compare_machines(root, "a", second).unwrap();
    let matched = compare("b");
    assert!(
        matched.status.success(),
        "{}",
        String::from_utf8_lossy(&matched.stderr)
    );
    let mut expected = String::new();
    for path in rust_machine_paths() {
        writeln!(expected, "{}  {path}", sha256_hex(b"abc").unwrap()).unwrap();
    }
    assert_eq!(matched.stdout, expected.as_bytes());
    assert!(!compare("a").status.success());
    let reject = || {
        let result = compare("b");
        assert!(!result.status.success() && result.stdout.is_empty());
    };
    for file in ["boot/initramfs.gz", "root/usr/lib/extra\nfile"] {
        let path = root.join("b").join(file);
        fs::write(&path, "abd").unwrap();
        reject();
        fs::write(path, "abc").unwrap();
    }
    let extra = root.join("b/root/extra");
    fs::create_dir(&extra).unwrap();
    reject();
    fs::remove_dir(&extra).unwrap();
    let socket = std::os::unix::net::UnixListener::bind(&extra).unwrap();
    let other = std::os::unix::net::UnixListener::bind(root.join("a/root/extra")).unwrap();
    reject();
    drop((socket, other));
    fs::remove_file(extra).unwrap();
    fs::remove_file(root.join("a/root/extra")).unwrap();
    let init = root.join("b/root/init");
    let mode = init.metadata().unwrap().permissions();
    fs::set_permissions(&init, fs::Permissions::from_mode(0o755)).unwrap();
    reject();
    fs::set_permissions(&init, mode).unwrap();
    let link = root.join("b/root/build");
    fs::remove_file(&link).unwrap();
    reject();
    symlink("work/out", &link).unwrap();
    reject();
    fs::remove_file(&link).unwrap();
    symlink("work/src", link).unwrap();
    assert!(compare("b").status.success());
    fs::remove_file(&init).unwrap();
    fs::hard_link(root.join("a/root/init"), init).unwrap();
    reject();
}

#[test]
#[cfg(target_os = "linux")]
fn compares_complete_rust_boot_outputs_and_rejects_reuse() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let driver = "rust/lib/librustc_driver-test.so";
    let files = [
        "usr/bin/tcc",
        "rust/bin/rustc",
        "rust/bin/mrustc",
        "rust/bin/rustdoc",
        "rust/bin/cargo",
        "lithra/bin/lithra",
        driver,
        "rust/lib/rustlib/x86_64-unknown-linux-gnu/lib/libcore-test.rlib",
        "rust/lib/rustlib/x86_64-unknown-linux-gnu/lib/libstd-test.rlib",
    ];
    for (name, boot) in [
        ("a", include_str!("fixtures/boots/first.log")),
        ("b", include_str!("fixtures/boots/second.log")),
    ] {
        // Keep both real boot traces, replacing only the output hashes with SHA-256("abc").
        let mut serial = boot.to_string();
        for line in boot.lines() {
            if let Some((hash, _)) = line.split_once("  /out/") {
                serial = serial.replace(
                    hash,
                    "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
                );
            }
        }
        fs::write(root.join(format!("{name}.log")), serial).unwrap();
        for file in files {
            let path = root.join(name).join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, "abc").unwrap();
            fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
        }
    }
    let compare = |log: &str, out: &str| {
        Command::new(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/scripts/compare-rust-boots"
        ))
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .current_dir(root)
        .args(["a.log", "a", log, out])
        .output()
        .unwrap()
    };
    let matched = compare("b.log", "b");
    assert!(
        matched.status.success(),
        "{}",
        String::from_utf8_lossy(&matched.stderr)
    );
    assert_eq!(
        String::from_utf8(matched.stdout).unwrap().lines().count(),
        files.len()
    );
    assert!(!compare("a.log", "b").status.success());
    assert!(!compare("b.log", "a").status.success());
    let cargo = root.join("b/rust/bin/cargo");
    fs::write(&cargo, "bad").unwrap();
    fs::write(root.join("a/rust/bin/cargo"), "bad").unwrap();
    assert!(!compare("b.log", "b").status.success());
    fs::write(&cargo, "abc").unwrap();
    fs::write(root.join("a/rust/bin/cargo"), "abc").unwrap();
    fs::set_permissions(&cargo, fs::Permissions::from_mode(0o700)).unwrap();
    assert!(!compare("b.log", "b").status.success());
    fs::set_permissions(&cargo, fs::Permissions::from_mode(0o755)).unwrap();
    let candidate = root.join("b").join(driver);
    fs::write(&candidate, "abd").unwrap();
    let changed = compare("b.log", "b");
    assert!(!changed.status.success() && changed.stdout.is_empty());
    fs::remove_file(&candidate).unwrap();
    assert!(!compare("b.log", "b").status.success());
    symlink(root.join("a").join(driver), candidate).unwrap();
    assert!(!compare("b.log", "b").status.success());
}

#[test]
#[cfg(target_os = "linux")]
fn compares_gcc_boot_files_and_binds_them_to_distinct_logs() {
    use std::fmt::Write as _;
    use std::os::unix::fs::{PermissionsExt, symlink};
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut manifest = String::new();
    for file in [
        "bin/g++",
        "bin/gcc",
        "lib64/libstdc++.a",
        "libexec/gcc/x86_64-linux-gnu/4.7.4/cc1",
        "libexec/gcc/x86_64-linux-gnu/4.7.4/cc1plus",
        "modern/bin/g++",
        "modern/bin/gcc",
        "modern/lib64/libstdc++.a",
        "modern/libexec/gcc/x86_64-linux-gnu/10.5.0/cc1",
        "modern/libexec/gcc/x86_64-linux-gnu/10.5.0/cc1plus",
        "usr/bin/tcc",
    ] {
        writeln!(
            manifest,
            "{}  ./{file}",
            sha256_hex(file.as_bytes()).unwrap()
        )
        .unwrap();
        for tree in ["a", "b"] {
            let path = root.join(tree).join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, file).unwrap();
            fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
        }
    }
    for (tree, log) in [
        ("a", include_str!("fixtures/boots/gcc-a.log")),
        ("b", include_str!("fixtures/boots/gcc-b.log")),
    ] {
        symlink("gcc", root.join(tree).join("modern/bin/cc")).unwrap();
        let digest = log
            .lines()
            .find_map(|line| line.strip_suffix("  /work/gcc.sha256"))
            .unwrap();
        let trace = log
            .replace(digest, &sha256_hex(manifest.as_bytes()).unwrap())
            .replace('\n', "\r\n");
        fs::write(root.join(format!("{tree}.log")), trace).unwrap();
    }
    let compare = |log: &str, out: &str| {
        Command::new(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/scripts/compare-gcc-boots"
        ))
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .current_dir(root)
        .args(["a.log", "a", log, out])
        .output()
        .unwrap()
    };
    let result = compare("b.log", "b");
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert_eq!(result.stdout, manifest.as_bytes());
    assert!(!compare("a.log", "b").status.success());
    assert!(!compare("b.log", "a").status.success());
    let link = root.join("b/modern/bin/cc");
    fs::remove_file(&link).unwrap();
    symlink("g++", &link).unwrap();
    assert!(!compare("b.log", "b").status.success());
    fs::remove_file(&link).unwrap();
    symlink("gcc", &link).unwrap();
    for tree in ["a", "b"] {
        fs::write(root.join(tree).join("lib64/libstdc++.a"), "changed").unwrap();
        let result = compare("b.log", "b");
        assert!(!result.status.success() && result.stdout.is_empty());
    }
}

fn sha256_hex(bytes: &[u8]) -> Result<String, std::fmt::Error> {
    use std::fmt::Write as _;
    let mut text = String::new();
    for byte in Sha256::digest(bytes) {
        write!(text, "{byte:02x}")?;
    }
    Ok(text)
}

#[test]
#[cfg(target_os = "linux")]
fn full_boot_manifest_matches_both_guest_reports() {
    let outputs = include_str!("fixtures/boots/full/outputs.sha256");
    let mut gcc = String::new();
    for line in outputs.lines() {
        let (_, path) = line.split_once("  ./").unwrap();
        if !path.starts_with("rust/") && !path.starts_with("lithra/") {
            gcc.push_str(line);
            gcc.push('\n');
        }
    }
    let marker = format!("{}  /work/gcc.sha256", sha256_hex(gcc.as_bytes()).unwrap());
    let first = include_str!("fixtures/boots/full/first.log");
    let second = include_str!("fixtures/boots/full/second.log");
    assert_ne!(first.lines().next(), second.lines().next());
    for log in [first, second] {
        assert!(log.lines().any(|line| line == marker));
        for file in [
            "usr/bin/tcc",
            "rust/bin/rustc",
            "rust/bin/cargo",
            "lithra/bin/lithra",
        ] {
            let suffix = format!("  ./{file}");
            let digest = outputs
                .lines()
                .find_map(|line| line.strip_suffix(&suffix))
                .unwrap();
            assert!(log.contains(&format!("{digest}  /out/{file}\n")));
        }
    }
}

#[test]
fn cross_host_reports_match_the_full_boot_toolchain() {
    let manifest: String = include_str!("fixtures/boots/full/outputs.sha256")
        .split_inclusive('\n')
        .filter(|line| line.contains("  ./usr/"))
        .collect();
    let digest = sha256_hex(manifest.as_bytes()).unwrap();
    let files = manifest.lines().count();
    assert_eq!(files, 234);
    for (host, report) in [
        (
            "Linux x86_64",
            include_str!("fixtures/boots/cross-host/linux.log"),
        ),
        (
            "Darwin arm64",
            include_str!("fixtures/boots/cross-host/macos.log"),
        ),
    ] {
        let mut lines = report.lines();
        for path in ["usr/bin/tcc", "usr/lib/libc.a"] {
            let suffix = format!("  ./{path}");
            let hash = manifest
                .lines()
                .find_map(|line| line.strip_suffix(&suffix))
                .unwrap();
            assert_eq!(lines.next().unwrap(), format!("{hash}  {path}"));
        }
        assert_eq!(lines.next().unwrap(), format!("{digest}  usr.sha256"));
        assert_eq!(
            lines.next().unwrap(),
            format!("Matched {files} files from the full bootstrap on {host}")
        );
        assert_eq!(lines.next(), None);
    }
}

#[test]
#[cfg(target_os = "linux")]
fn checkpoint_replays_require_distinct_boots_and_complete_matching_outputs() {
    let dir = tempfile::tempdir().unwrap();
    let first = include_str!("fixtures/boots/replay/linux.log");
    let second = include_str!("fixtures/boots/replay/linux-second.log");
    let mac = include_str!("fixtures/boots/replay/macos.log");
    let check = |a: &str, b: &str| {
        fs::write(dir.path().join("a"), a).unwrap();
        fs::write(dir.path().join("b"), b).unwrap();
        Command::new(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/scripts/compare-replays"
        ))
        .current_dir(dir.path())
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .args(["a", "b"])
        .output()
        .unwrap()
        .status
        .success()
    };
    assert!(check(first, &second.replace('\n', "\r\n")));
    assert!(check(first, mac));
    assert!(!check(first, first));
    assert!(!check(first, &second.repeat(2)));
    assert!(!check(first, &second.replace("LITHRA REPLAY PASSED", "")));
    assert!(!check(
        first,
        &second.replace("8403 tokens.txt", "0 tokens.txt")
    ));
    for file in ["libgcc.a", "librustc_lexer.rlib", "tokens"] {
        let line = second.lines().find(|line| line.ends_with(file)).unwrap();
        let (_, path) = line.split_once("  ").unwrap();
        let other = format!("{}  {path}", "0".repeat(64));
        assert!(!check(first, &second.replace(line, &other)));
        // Matching incomplete reports must also fail.
        assert!(!check(&first.replace(line, ""), &second.replace(line, "")));
        if file == "libgcc.a" {
            // The two reports must also agree with the historical full builds.
            assert!(!check(
                &first.replace(line, &other),
                &second.replace(line, &other)
            ));
        }
    }
}

#[test]
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn bootstrap_fails_closed_before_compilation() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let fail = |args: &[&str], expected: &str| {
        let result = cli(root)
            .args(["bootstrap", "--offline", "--cache", "sources"])
            .args(args)
            .output()
            .unwrap();
        let error = String::from_utf8_lossy(&result.stderr);
        assert!(
            !result.status.success() && error.contains(expected),
            "{error}"
        );
    };
    fail(&[], "--output");
    fail(&["--fetch-only", "-o", "out"], "--fetch-only");
    fail(&["--through", "rust", "-o", "out"], "--machine");
    fail(&["--from-tinycc", "seed", "-o", "out"], "--through");
    fail(
        &[
            "--from-tinycc",
            "seed",
            "--from-gcc",
            "gcc",
            "--through",
            "builder",
            "-o",
            "out",
        ],
        "cannot be used with",
    );
    fail(
        &["--from-tinycc", "seed", "--through", "tinycc", "-o", "out"],
        "incompatible",
    );
    fail(
        &["--machine", "absent", "-o", "out"],
        "saved bootstrap machine",
    );
    fail(&["--fetch-only"], "missing offline input alt");
    fail(&["-o", "out"], "missing offline input alt");
    assert_eq!(fs::read_dir(root).unwrap().count(), 0);

    fs::create_dir(root.join("sources")).unwrap();
    fs::write(root.join("sources/alt"), b"broken").unwrap();
    fail(&["--fetch-only"], "SHA-256 mismatch for alt");
    fail(&["-o", "out"], "SHA-256 mismatch for alt");
    assert_eq!(fs::read_dir(root).unwrap().count(), 1);
    assert_eq!(fs::read(root.join("sources/alt")).unwrap(), b"broken");

    fail(&["-o", "sources"], "destination already exists");
    std::os::unix::fs::symlink("missing", root.join("out")).unwrap();
    fail(&["-o", "out"], "destination already exists");
    assert_eq!(
        fs::read_link(root.join("out")).unwrap(),
        Path::new("missing")
    );
}

#[test]
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn bootstrap_verifies_the_supplied_seed_before_it_can_run() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let run = || {
        cli(root)
            .args([
                "bootstrap",
                "--from-tinycc",
                "seed",
                "--through",
                "builder",
                "--offline",
                "--cache",
                "sources",
                "-o",
                "machine",
            ])
            .output()
            .unwrap()
    };
    fs::create_dir_all(root.join("seed/usr/bin")).unwrap();
    let nested = cli(root)
        .args([
            "bootstrap",
            "--from-tinycc",
            "seed",
            "--through",
            "builder",
            "--offline",
            "-o",
            "seed/usr/out",
        ])
        .output()
        .unwrap();
    assert!(!nested.status.success());
    assert!(String::from_utf8_lossy(&nested.stderr).contains("outside the input directory"));
    assert_eq!(fs::read_dir(root.join("seed/usr")).unwrap().count(), 1);
    fs::write(root.join("seed/usr/bin/tcc"), b"broken").unwrap();
    let result = run();
    assert!(!result.status.success());
    assert!(
        String::from_utf8_lossy(&result.stderr)
            .contains("SHA-256 mismatch for TinyCC and musl manifest")
    );
    std::os::unix::fs::symlink("bin/tcc", root.join("seed/usr/link")).unwrap();
    let result = run();
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("unexpected file type"));
    assert_eq!(fs::read_dir(root).unwrap().count(), 1);
    assert_eq!(fs::read(root.join("seed/usr/bin/tcc")).unwrap(), b"broken");
}

#[test]
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn builder_selects_only_sources_needed_by_the_requested_stage() {
    let tmp = tempfile::tempdir().unwrap();
    let run = |args: &[&str], expected: &str| {
        let result = cli(tmp.path())
            .args([
                "bootstrap",
                "--offline",
                "--fetch-only",
                "--cache",
                "sources",
            ])
            .args(args)
            .output()
            .unwrap();
        let err = String::from_utf8_lossy(&result.stderr);
        assert!(!result.status.success() && err.contains(expected), "{err}");
    };
    run(&["--through", "builder"], "missing offline input alt");
    run(
        &["--from-tinycc", "seed", "--through", "tools"],
        "missing offline input tool-bzip2",
    );
    run(
        &["--from-gcc", "checkpoint", "--through", "gcc4"],
        "incompatible",
    );
    run(
        &["--from-gcc", "checkpoint", "--through", "builder"],
        "missing offline input musl",
    );
    fs::create_dir(tmp.path().join("sources")).unwrap();
    fs::write(tmp.path().join("sources/tool-bzip2"), b"damaged").unwrap();
    run(
        &["--from-tinycc", "seed", "--through", "gcc"],
        "SHA-256 mismatch for tool-bzip2",
    );
    assert_eq!(fs::read_dir(tmp.path().join("sources")).unwrap().count(), 1);
}

#[test]
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn diskless_machine_cannot_run_the_rust_recipe() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir_all(root.join("machine/root/recipe")).unwrap();
    fs::write(root.join("machine/root/recipe/archives"), "").unwrap();
    let result = cli(root)
        .args([
            "bootstrap",
            "--machine",
            "machine",
            "--through",
            "rust",
            "-o",
            "out",
        ])
        .output()
        .unwrap();
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("Rust build tools"));
    assert_eq!(fs::read_dir(root).unwrap().count(), 1);
}

#[test]
fn builder_pins_track_upstream_recipes() {
    let mut names = std::collections::BTreeSet::new();
    for line in include_str!("../src/plan/native/bootstrap/builder/sources").lines() {
        let [stage, hash, name, url]: [&str; 4] = line
            .split_whitespace()
            .collect::<Vec<_>>()
            .try_into()
            .unwrap();
        assert!(matches!(stage, "tools" | "gcc4" | "gcc" | "builder"));
        assert!(names.insert(name));
        let (recipe, key) = match name.split_once('-') {
            Some(("forge", key)) => (include_str!("../scripts/seed/forge-sources"), key),
            Some(("tool", key)) => (include_str!("../scripts/seed/root/sources"), key),
            _ => (include_str!("../scripts/seed/sources"), name),
        };
        let expected = format!("{hash} {key} {url}");
        assert!(recipe.lines().any(|entry| entry == expected), "{name}");
    }
    assert_eq!(names.len(), 24);
}

#[test]
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn rust_builder_checks_its_project_and_starting_point_before_building() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let reject = |args: &[&str], message: &str| {
        let result = cli(root)
            .args([
                "bootstrap",
                "--through",
                "rust-builder",
                "--cache",
                "sources",
                "--offline",
            ])
            .args(args)
            .output()
            .unwrap();
        let err = String::from_utf8_lossy(&result.stderr);
        assert!(!result.status.success() && err.contains(message), "{err}");
        assert!(!root.join("machine").exists());
    };
    reject(&["--fetch-only"], "missing offline input");
    reject(&["-o", "machine"], "--project");
    reject(
        &["--project", ".", "--machine", "other", "-o", "machine"],
        "rust-builder starts",
    );
    for name in ["src", "benches", "examples", "scripts/seed"] {
        fs::create_dir_all(root.join(name)).unwrap();
    }
    reject(&["--project", ".", "-o", "machine"], "Cargo.toml");
    for file in ["Cargo.toml", "Cargo.lock", "LICENSE"] {
        fs::write(root.join(file), "test").unwrap();
    }
    std::os::unix::fs::symlink("../Cargo.lock", root.join("src/link")).unwrap();
    reject(&["--project", ".", "-o", "machine"], "unexpected file type");
    reject(
        &["--project", ".", "-o", "src/machine"],
        "outside the project inputs",
    );
    assert_eq!(fs::read_dir(root.join("src")).unwrap().count(), 1);
    assert_eq!(fs::read_dir(root).unwrap().count(), 7);
}

#[test]
fn rust_builder_uses_the_same_pins_as_the_glibc_recipes() {
    let mut extra = std::collections::BTreeSet::new();
    for line in include_str!("../src/plan/native/bootstrap/builder/rust-sources").lines() {
        let [hash, name, url]: [&str; 3] = line
            .split_whitespace()
            .collect::<Vec<_>>()
            .try_into()
            .unwrap();
        assert!(extra.insert(name));
        let (prefix, key) = name.split_once('-').unwrap();
        let recipe = match prefix {
            "forge" => include_str!("../scripts/seed/forge-sources"),
            "tool" => include_str!("../scripts/seed/root/sources"),
            _ => panic!("unexpected source {name}"),
        };
        let expected = format!("{hash} {key} {url}");
        assert!(recipe.lines().any(|entry| entry == expected), "{name}");
    }
    assert_eq!(extra.len(), 15);
}
