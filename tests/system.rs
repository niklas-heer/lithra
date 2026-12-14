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
    let mut apk = member(".PKGINFO", b"ignored metadata")?;
    apk.extend(member("payload/kernel", b"test kernel")?);
    apk.extend(member("payload/shell", b"test busybox")?);
    let hash = format!("sha256-{}", STANDARD.encode(Sha256::digest(&apk)));
    let cache = dir.join(".lithra/downloads");
    fs::create_dir_all(&cache)?;
    fs::write(
        cache.join(URL_SAFE_NO_PAD.encode(Sha256::digest(&hash))),
        apk,
    )?;
    Ok(json!({"format":1,"root":"demo","packages":[{
        "name":"demo","version":"1","dependencies":[],
        "build":{"Linux":{"hostname":"demo","inputs":[{
            "name":"base","version":"1","url":"https://example.invalid/test.apk","sha256":hash,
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
    assert_eq!(inputs[0]["name"], "linux-virt");
    assert_eq!(inputs[1]["name"], "busybox-static");
    assert!(!dir.path().join(".lithra").exists());
}
