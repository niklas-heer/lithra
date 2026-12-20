//! Integrity, legacy-migration, and parallel-verification tests for the local store.
use base64::{
    Engine,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD as ID},
};
use flate2::{Compression, write::GzEncoder};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{self, Write},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Command, Output},
};
use tempfile::TempDir;

struct Fixture(TempDir);

impl Fixture {
    fn new() -> io::Result<Self> {
        let fixture = Self(tempfile::tempdir()?);
        let mut tar = tar::Builder::new(GzEncoder::new(Vec::new(), Compression::fast()));
        let mut header = tar::Header::new_gnu();
        // Produce multiple files (>256 KiB total) so the parallel file-hashing path runs.
        let configure = br#"#!/bin/sh
set -eu
flag="$1"
for option in "$@"; do
  case "$option" in --prefix=*) prefix=${option#--prefix=} ;; esac
done
printf 'prefix := %s\nflag := %s\n' "$prefix" "$flag" > Makefile
cat >> Makefile <<'MAKE'
all:
	@echo built
install:
	mkdir -p "$(DESTDIR)$(prefix)/bin" "$(DESTDIR)$(prefix)/share/man/man1"
	printf '%s\n' '#!/bin/sh' "echo $(flag)" > "$(DESTDIR)$(prefix)/bin/alpha"
	chmod +x "$(DESTDIR)$(prefix)/bin/alpha"
	dd if=/dev/zero bs=65536 count=2 2>/dev/null | tr '\000' 'A' > "$(DESTDIR)$(prefix)/bin/blob1"
	dd if=/dev/zero bs=65536 count=2 2>/dev/null | tr '\000' 'B' > "$(DESTDIR)$(prefix)/bin/blob2"
	dd if=/dev/zero bs=65536 count=2 2>/dev/null | tr '\000' 'C' > "$(DESTDIR)$(prefix)/bin/blob3"
	printf 'manual %s\n' "$(flag)" > "$(DESTDIR)$(prefix)/share/man/man1/alpha.1"
MAKE
"#;
        header.set_mode(0o755);
        header.set_size(u64::try_from(configure.len()).map_err(io::Error::other)?);
        header.set_cksum();
        tar.append_data(&mut header, "pkg/configure", configure.as_slice())?;
        let data = tar.into_inner()?.finish()?;
        let sri_hash = format!("sha256-{}", STANDARD.encode(Sha256::digest(&data)));
        let download_name = ID.encode(Sha256::digest(sri_hash.as_bytes()));
        fs::create_dir_all(fixture.path(".lithra/downloads"))?;
        fs::write(fixture.path(".lithra/downloads").join(download_name), data)?;
        fs::write(
            fixture.path("dep.mr"),
            format!(
                r#"import lithra

pub record Options {{
    flag: String = "v1",
}}

pub pure fn package(options: Options) -> lithra.Package {{
    let source = lithra.Source(
        url: "https://example.invalid/source.tar.gz",
        sha256: "{sri_hash}",
        configure: [options.flag],
    )
    lithra.Package(name: "dep", version: "1.0.0", build: lithra.Build::Configure(source))
}}"#
            ),
        )?;
        fs::write(
            fixture.path("kit.mr"),
            r#"import lithra
pub pure fn package() -> lithra.Package {
    lithra.Package(name: "kit", version: "1", build: lithra.Build::Toolkit, dependencies: ["dep"])
}"#,
        )?;
        Ok(fixture)
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.path().join(name)
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_lithra"));
        cmd.current_dir(self.0.path())
            .env_remove("LITHRA_SDK")
            .env("LITHRA_HOST_TOOLS", "1")
            .args(args)
            .env("HOME", self.0.path())
            .env("PATH", format!("{}:/usr/bin:/bin", self.0.path().display()));
        cmd
    }

    fn ok(&self, args: &[&str]) -> io::Result<Output> {
        let output = self.command(args).output()?;
        if !output.status.success() {
            return Err(io::Error::other(format!(
                "{args:?}: {}",
                String::from_utf8_lossy(&output.stderr)
            )));
        }
        Ok(output)
    }

    fn fails(&self, args: &[&str], reason: &str) -> io::Result<()> {
        let output = self.command(args).output()?;
        let stderr = String::from_utf8_lossy(&output.stderr);
        if output.status.success() || !stderr.contains(reason) {
            return Err(io::Error::other(format!(
                "{args:?}: expected failure containing {reason:?}, got {stderr}"
            )));
        }
        Ok(())
    }

    fn store_entries(&self) -> io::Result<Vec<PathBuf>> {
        let mut entries = fs::read_dir(self.path(".lithra/store"))?
            .map(|entry| entry.map(|e| e.path()))
            .collect::<io::Result<Vec<_>>>()?;
        entries.sort();
        Ok(entries)
    }
}

struct ShaWriter(Sha256);

impl Write for ShaWriter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.update(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn legacy_tar_sha256(root: &Path) -> io::Result<String> {
    fn append_dir(tar: &mut tar::Builder<ShaWriter>, root: &Path, dir: &Path) -> io::Result<()> {
        let mut items = fs::read_dir(root.join(dir))?.collect::<io::Result<Vec<_>>>()?;
        items.sort_by_key(fs::DirEntry::file_name);
        for entry in items {
            let rel = dir.join(entry.file_name());
            tar.append_path_with_name(entry.path(), &rel)?;
            if entry.file_type()?.is_dir() {
                append_dir(tar, root, &rel)?;
            }
        }
        Ok(())
    }

    let mut tar = tar::Builder::new(ShaWriter(Sha256::new()));
    tar.mode(tar::HeaderMode::Deterministic);
    tar.follow_symlinks(false);
    append_dir(&mut tar, root, Path::new(""))?;
    let writer = tar.into_inner()?;
    Ok(ID.encode(writer.0.finalize()))
}

const INSTALL_OFFLINE: &[&str] = &["install", "kit", "--recipes", ".", "--offline"];

#[test]
fn detects_altered_cached_dependency_root_mode_and_extra_files() {
    let f = Fixture::new().unwrap();
    f.ok(INSTALL_OFFLINE).unwrap();

    let entries = f.store_entries().unwrap();
    assert_eq!(entries.len(), 2);
    for entry in &entries {
        let digest = fs::read_to_string(entry.join("digest")).unwrap();
        assert!(
            digest.starts_with("blake3-"),
            "expected blake3 digest, got {digest}"
        );
    }

    // Warm offline install preserves topological reuse output.
    let warm = f.ok(INSTALL_OFFLINE).unwrap();
    let stderr = String::from_utf8_lossy(&warm.stderr);
    let dep_pos = stderr.find("reuse  dep").unwrap();
    let kit_pos = stderr.find("reuse  kit").unwrap();
    assert!(dep_pos < kit_pos, "{stderr}");

    let dep_entry = entries
        .iter()
        .find(|p| p.file_name().unwrap().to_string_lossy().ends_with("-dep"))
        .unwrap();
    let kit_out = fs::read_link(f.path("result")).unwrap();

    // Flip 1 byte in a cached dependency binary.
    let dep_blob = dep_entry.join("out/bin/blob2");
    let orig_dep = fs::read(&dep_blob).unwrap();
    let mut tampered_dep = orig_dep.clone();
    tampered_dep[1024] ^= 0xFF;
    fs::write(&dep_blob, &tampered_dep).unwrap();
    f.fails(INSTALL_OFFLINE, "damaged").unwrap();
    assert_eq!(fs::read_link(f.path("result")).unwrap(), kit_out);
    fs::write(&dep_blob, &orig_dep).unwrap();
    f.ok(INSTALL_OFFLINE).unwrap();

    // Flip 1 byte in the cached root toolkit binary.
    let kit_blob = kit_out.join("bin/blob3");
    let orig_kit = fs::read(&kit_blob).unwrap();
    let mut tampered_kit = orig_kit.clone();
    tampered_kit[4096] ^= 0x01;
    fs::write(&kit_blob, &tampered_kit).unwrap();
    f.fails(INSTALL_OFFLINE, "damaged").unwrap();
    fs::write(&kit_blob, &orig_kit).unwrap();

    // Changing permissions on a cached file must be detected.
    let alpha = kit_out.join("bin/alpha");
    let orig_mode = fs::metadata(&alpha).unwrap().permissions().mode();
    fs::set_permissions(&alpha, fs::Permissions::from_mode(0o644)).unwrap();
    f.fails(INSTALL_OFFLINE, "damaged").unwrap();
    fs::set_permissions(&alpha, fs::Permissions::from_mode(orig_mode)).unwrap();

    // Adding an unexpected extra file must be detected.
    let extra = kit_out.join("bin/sneaky");
    fs::write(&extra, b"extra").unwrap();
    f.fails(INSTALL_OFFLINE, "damaged").unwrap();
    fs::remove_file(&extra).unwrap();

    f.ok(INSTALL_OFFLINE).unwrap();
}

#[test]
fn detects_corruption_on_rollback_in_both_generations() {
    let f = Fixture::new().unwrap();
    f.ok(INSTALL_OFFLINE).unwrap();
    let first = fs::read_link(f.path("result")).unwrap();

    f.ok(&[INSTALL_OFFLINE, &["--set", r#"dep.flag="v2""#]].concat())
        .unwrap();
    let second = fs::read_link(f.path("result")).unwrap();
    assert_ne!(first, second);

    // Corrupt previous generation: rollback must fail and keep active generation.
    let prev_blob = first.join("bin/blob1");
    let orig_prev = fs::read(&prev_blob).unwrap();
    let mut bad_prev = orig_prev.clone();
    bad_prev[0] ^= 0x55;
    fs::write(&prev_blob, &bad_prev).unwrap();
    f.fails(&["rollback"], "damaged").unwrap();
    assert_eq!(fs::read_link(f.path("result")).unwrap(), second);
    fs::write(&prev_blob, &orig_prev).unwrap();

    // Corrupt active generation: rollback must also fail before switching.
    let active_blob = second.join("bin/blob1");
    let orig_active = fs::read(&active_blob).unwrap();
    let mut bad_active = orig_active.clone();
    bad_active[0] ^= 0xAA;
    fs::write(&active_blob, &bad_active).unwrap();
    f.fails(&["rollback"], "damaged").unwrap();
    assert_eq!(fs::read_link(f.path("result")).unwrap(), second);
    fs::write(&active_blob, &orig_active).unwrap();

    // Once both generations are intact, rollback succeeds.
    f.ok(&["rollback"]).unwrap();
    assert_eq!(fs::read_link(f.path("result")).unwrap(), first);
}

#[test]
fn upgrades_legacy_sha256_entries_lazily_and_preserves_integrity() {
    let f = Fixture::new().unwrap();
    f.ok(INSTALL_OFFLINE).unwrap();

    // Rewrite store entries to legacy b22de0d format: untagged SHA-256 tar digest,
    // and recompute the toolkit's store key to match the legacy dependency digest.
    let entries = f.store_entries().unwrap();
    let dep_entry = entries
        .iter()
        .find(|p| p.file_name().unwrap().to_string_lossy().ends_with("-dep"))
        .unwrap()
        .clone();
    let kit_entry = entries
        .iter()
        .find(|p| p.file_name().unwrap().to_string_lossy().ends_with("-kit"))
        .unwrap()
        .clone();

    let dep_legacy = legacy_tar_sha256(&dep_entry.join("out")).unwrap();
    fs::write(dep_entry.join("digest"), &dep_legacy).unwrap();

    let kit_plan_json = fs::read(kit_entry.join("out/share/lithra/plan.json")).unwrap();
    let mut key = Sha256::new();
    key.update(format!(
        "lithra-build-v1/{}/{}/",
        std::env::consts::OS,
        std::env::consts::ARCH
    ));
    key.update(&kit_plan_json);
    key.update(dep_legacy.as_bytes());
    let legacy_kit_entry = f
        .path(".lithra/store")
        .join(format!("{}-kit", ID.encode(key.finalize())));
    fs::rename(&kit_entry, &legacy_kit_entry).unwrap();
    let kit_legacy = legacy_tar_sha256(&legacy_kit_entry.join("out")).unwrap();
    fs::write(legacy_kit_entry.join("digest"), &kit_legacy).unwrap();
    fs::remove_file(f.path("result")).unwrap();

    // First run verifies legacy SHA-256 tar digests and writes digest.b3 sidecars.
    f.ok(INSTALL_OFFLINE).unwrap();
    assert_eq!(
        fs::read_to_string(dep_entry.join("digest")).unwrap(),
        dep_legacy
    );
    assert!(dep_entry.join("digest.b3").is_file());
    assert!(legacy_kit_entry.join("digest.b3").is_file());

    // Second warm run uses the upgraded digest.b3 fast path.
    f.ok(INSTALL_OFFLINE).unwrap();

    // Tampering with a cached binary after upgrade must be detected.
    let kit_blob = legacy_kit_entry.join("out/bin/blob1");
    let orig = fs::read(&kit_blob).unwrap();
    let mut tampered = orig.clone();
    tampered[512] ^= 0x11;
    fs::write(&kit_blob, &tampered).unwrap();
    f.fails(INSTALL_OFFLINE, "damaged").unwrap();
    fs::write(&kit_blob, &orig).unwrap();

    // Tampering with the legacy digest file must bypass digest.b3 and fail.
    fs::write(
        legacy_kit_entry.join("digest"),
        "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
    )
    .unwrap();
    f.fails(INSTALL_OFFLINE, "damaged").unwrap();
    fs::write(legacy_kit_entry.join("digest"), &kit_legacy).unwrap();

    // Missing digest.b3 on a corrupted entry must fail without creating digest.b3.
    fs::remove_file(legacy_kit_entry.join("digest.b3")).unwrap();
    fs::write(&kit_blob, &tampered).unwrap();
    f.fails(INSTALL_OFFLINE, "damaged").unwrap();
    assert!(!legacy_kit_entry.join("digest.b3").exists());
    fs::write(&kit_blob, &orig).unwrap();
    f.ok(INSTALL_OFFLINE).unwrap();
    assert!(legacy_kit_entry.join("digest.b3").is_file());
}

#[test]
fn export_preserves_sri_sha256_digest() {
    let f = Fixture::new().unwrap();
    f.ok(INSTALL_OFFLINE).unwrap();
    let exported = f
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
    let archive_bytes = fs::read(f.path("kit.tar.gz")).unwrap();
    let expected = format!("sha256-{}", STANDARD.encode(Sha256::digest(&archive_bytes)));
    let stderr = String::from_utf8_lossy(&exported.stderr);
    assert!(
        stderr.contains(&expected),
        "expected {expected} in {stderr}"
    );
}
