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
fn minimal_guest_selects_only_two_pinned_archives() {
    let dir = tempfile::tempdir().unwrap();
    let output = cli(dir.path())
        .args(["plan", "system", "--set", "system.toolbox=false"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let plan: Value = serde_json::from_slice(&output.stdout).unwrap();
    let inputs = plan["packages"][0]["build"]["Linux"]["inputs"]
        .as_array()
        .unwrap();
    assert_eq!(inputs.len(), 2);
    assert_eq!(inputs[0]["name"], "linux-cloud");
    assert_eq!(inputs[1]["name"], "busybox-static");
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
            "missing bootstrap busybox-static",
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
fn deb_data_skips_odd_length_control_member_and_refuses_malformed_header() {
    use lzma_rust2::{XzOptions, XzWriter};
    use std::io::Write;
    let dir = tempfile::tempdir().unwrap();
    let mut plan = fixture(dir.path()).unwrap();
    let mut payload =
        tar::Builder::new(XzWriter::new(Vec::new(), XzOptions::with_preset(0)).unwrap());
    for name in ["./payload/kernel", "./payload/shell"] {
        let mut header = tar::Header::new_gnu();
        header.set_mode(0o755);
        header.set_size(4);
        header.set_cksum();
        payload
            .append_data(&mut header, name, &b"data"[..])
            .unwrap();
    }
    let data = payload.into_inner().unwrap().finish().unwrap();
    for valid in [true, false] {
        let mut bytes = b"!<arch>\n".to_vec();
        for (name, body) in [
            ("debian-binary", &b"2.0\n"[..]),
            ("control.tar.xz", &b"odd"[..]),
            ("data.tar.xz", data.as_slice()),
        ] {
            let trailer = if valid { "`" } else { "!" };
            writeln!(
                bytes,
                "{name:<16}{:<12}{:<6}{:<6}{:<8}{:<10}{trailer}",
                0,
                0,
                0,
                100_644,
                body.len()
            )
            .unwrap();
            bytes.extend(body);
            if !body.len().is_multiple_of(2) {
                bytes.push(b'\n');
            }
        }
        let hash = format!("sha256-{}", STANDARD.encode(Sha256::digest(&bytes)));
        fs::write(
            dir.path()
                .join(".lithra/downloads")
                .join(URL_SAFE_NO_PAD.encode(Sha256::digest(&hash))),
            bytes,
        )
        .unwrap();
        let image = &mut plan["packages"][0]["build"]["Linux"]["inputs"][0];
        image["url"] = "https://example.invalid/payload.deb".into();
        image["sha256"] = hash.into();
        fs::write(dir.path().join("plan.json"), plan.to_string()).unwrap();
        let output = cli(dir.path())
            .args(["restore", "plan.json", "--offline"])
            .output()
            .unwrap();
        assert_eq!(output.status.success(), valid, "{output:?}");
        assert_eq!(
            fs::read(dir.path().join("result/boot/vmlinuz")).unwrap(),
            b"data"
        );
    }
}
