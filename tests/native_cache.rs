//! Offline end-to-end tests for signed native binary caches and opt-in verified SDK acquisition.
use base64::{
    Engine as _,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD as ID},
};
use flate2::{Compression, write::GzEncoder};
use ring::signature::{Ed25519KeyPair, KeyPair as _};
use sha2::{Digest as _, Sha256};
use std::{
    env::consts::{ARCH, OS},
    fs, io,
    os::unix::fs::{PermissionsExt as _, symlink},
    path::{Path, PathBuf},
    process::{Command, Output},
};
use tempfile::TempDir;

struct TestEnv(TempDir);

impl TestEnv {
    fn new() -> io::Result<Self> {
        Ok(Self(tempfile::tempdir()?))
    }

    fn path(&self, rel: &str) -> PathBuf {
        self.0.path().join(rel)
    }

    fn cmd(&self, cwd: &Path, args: &[&str]) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_lithra"));
        cmd.current_dir(cwd)
            .env_remove("LITHRA_SDK")
            .env_remove("LITHRA_SDK_ID")
            .env_remove("LITHRA_HOST_TOOLS")
            .env_remove("LITHRA_CACHE")
            .env_remove("LITHRA_CACHE_PUBLIC_KEY")
            .env_remove("LITHRA_AUTO_FETCH_SDK")
            .env("HOME", self.0.path())
            .env("PATH", "/usr/bin:/bin")
            .args(args);
        cmd
    }

    fn ok(&self, cwd: &Path, args: &[&str]) -> io::Result<Output> {
        let out = self.cmd(cwd, args).output()?;
        if !out.status.success() {
            return Err(io::Error::other(format!(
                "{args:?} failed:\nstdout: {}\nstderr: {}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            )));
        }
        Ok(out)
    }

    fn ok_host(&self, cwd: &Path, args: &[&str]) -> io::Result<Output> {
        let out = self.cmd(cwd, args).env("LITHRA_HOST_TOOLS", "1").output()?;
        if !out.status.success() {
            return Err(io::Error::other(format!(
                "{args:?} (host) failed:\nstdout: {}\nstderr: {}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            )));
        }
        Ok(out)
    }

    fn fails(&self, cwd: &Path, args: &[&str], expected: &str) -> io::Result<()> {
        let out = self.cmd(cwd, args).output()?;
        let stderr = String::from_utf8_lossy(&out.stderr);
        if out.status.success() || !stderr.contains(expected) {
            return Err(io::Error::other(format!(
                "{args:?}: expected failure containing {expected:?}, got status={} stderr={stderr}",
                out.status
            )));
        }
        Ok(())
    }

    fn keygen(&self, stem: &str) -> io::Result<(PathBuf, PathBuf, String)> {
        let secret = self.path(&format!("{stem}.key"));
        let public = self.path(&format!("{stem}.pub"));
        let out = self.ok(
            self.0.path(),
            &[
                "cache",
                "keygen",
                "--secret",
                path_str(&secret)?,
                "--public",
                path_str(&public)?,
            ],
        )?;
        let inline = String::from_utf8(out.stdout)
            .map_err(io::Error::other)?
            .trim()
            .to_owned();
        Ok((secret, public, inline))
    }
}

fn path_str(path: &Path) -> io::Result<&str> {
    path.to_str()
        .ok_or_else(|| io::Error::other("non-UTF-8 test path"))
}

fn write_source_archive(store_downloads: &Path, tool_name: &str, msg: &str) -> io::Result<String> {
    fs::create_dir_all(store_downloads)?;
    let mut tar = tar::Builder::new(GzEncoder::new(Vec::new(), Compression::fast()));
    let configure = format!(
        r#"#!/bin/sh
set -eu
for option in "$@"; do
  case "$option" in --prefix=*) prefix=${{option#--prefix=}} ;; esac
done
printf 'prefix := %s\n' "$prefix" > Makefile
cat >> Makefile <<'MAKE'
all:
	@echo built
install:
	mkdir -p "$(DESTDIR)$(prefix)/bin" "$(DESTDIR)$(prefix)/share/man/man1"
	printf '%s\n' '#!/bin/sh' 'printf "%s\n" "{msg}"' > "$(DESTDIR)$(prefix)/bin/{tool_name}"
	chmod 755 "$(DESTDIR)$(prefix)/bin/{tool_name}"
	printf 'manual for {tool_name}\n' > "$(DESTDIR)$(prefix)/share/man/man1/{tool_name}.1"
MAKE
"#
    );
    let mut header = tar::Header::new_gnu();
    header.set_mode(0o755);
    header.set_size(u64::try_from(configure.len()).map_err(io::Error::other)?);
    header.set_cksum();
    tar.append_data(&mut header, "src/configure", configure.as_bytes())?;
    let bytes = tar.into_inner()?.finish()?;
    let sri = format!("sha256-{}", STANDARD.encode(Sha256::digest(&bytes)));
    let dl_key = ID.encode(Sha256::digest(sri.as_bytes()));
    fs::write(store_downloads.join(dl_key), &bytes)?;
    Ok(sri)
}

fn write_recipe(dir: &Path, name: &str, sri: &str, deps: &[&str]) -> io::Result<()> {
    let dep_list = deps
        .iter()
        .map(|d| format!("\"{d}\""))
        .collect::<Vec<_>>()
        .join(", ");
    let recipe = format!(
        r#"import lithra
pub pure fn package() -> lithra.Package {{
    let source = lithra.Source(
        url: "https://example.invalid/{name}.tar.gz",
        sha256: "{sri}",
        configure: ["--quiet"],
        fixed_prefix: true,
    )
    lithra.Package(
        name: "{name}",
        version: "1.0.0",
        build: lithra.Build::Configure(source),
        dependencies: [{dep_list}],
    )
}}
"#
    );
    fs::write(dir.join(format!("{name}.mr")), recipe)
}

fn create_minimal_sdk(sdk_dir: &Path) -> io::Result<String> {
    let root = sdk_dir.join("root");
    for rel in [
        "out/modern/bin/gcc",
        "out/rust/bin/rustc",
        "out/rust/bin/cargo",
        "go/bin/go",
        "sdk/bin/make",
    ] {
        let path = root.join(rel);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(&path, format!("#!/bin/sh\n# {rel}\n"))?;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755))?;
    }
    let bin = root.join("bin");
    fs::create_dir_all(&bin)?;
    symlink("/usr/bin/bash", bin.join("sh"))?;
    let ro_dir = root.join("etc/readonly");
    fs::create_dir_all(&ro_dir)?;
    fs::write(ro_dir.join("info"), b"sdk-metadata\n")?;
    fs::set_permissions(&ro_dir, fs::Permissions::from_mode(0o555))?;

    let id = lithra::Store::sdk_id(&root)?;
    fs::write(sdk_dir.join("digest"), format!("{id}\n"))?;
    Ok(id)
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> io::Result<()> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let target = dst.join(entry.file_name());
        let ty = entry.file_type()?;
        if ty.is_dir() {
            copy_dir_recursive(&entry.path(), &target)?;
        } else if ty.is_symlink() {
            symlink(fs::read_link(entry.path())?, &target)?;
        } else {
            fs::copy(entry.path(), &target)?;
            fs::set_permissions(&target, entry.metadata()?.permissions())?;
        }
    }
    Ok(())
}

fn seed_sdk_store_entry(
    dst_store: &Path,
    sdk_id: &str,
    pkg_name: &str,
    src_entry: &Path,
    dep_digests: &[&str],
) -> io::Result<String> {
    let plan_json = fs::read(src_entry.join("out/share/lithra/plan.json"))?;
    let digest = fs::read_to_string(src_entry.join("digest"))?;
    let mut key = Sha256::new();
    key.update(format!("lithra-build-v1/{OS}/{ARCH}/"));
    key.update(b"native-sdk-static-v2/");
    key.update(sdk_id);
    key.update(&plan_json);
    for dep in dep_digests {
        key.update(dep.as_bytes());
    }
    let key_name = format!("{}-{pkg_name}", ID.encode(key.finalize()));
    let dest_entry = dst_store.join("store").join(key_name);
    copy_dir_recursive(&src_entry.join("out"), &dest_entry.join("out"))?;
    fs::write(dest_entry.join("digest"), &digest)?;
    Ok(digest)
}

fn find_store_entry(store: &Path, suffix: &str) -> io::Result<PathBuf> {
    for entry in fs::read_dir(store.join("store"))? {
        let path = entry?.path();
        if path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.ends_with(suffix))
        {
            return Ok(path);
        }
    }
    Err(io::Error::other(format!("missing store entry {suffix}")))
}

fn find_cache_entry(cache: &Path, suffix: &str) -> io::Result<PathBuf> {
    for entry in fs::read_dir(cache.join("entries"))? {
        let path = entry?.path();
        if path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.ends_with(suffix))
        {
            return Ok(path);
        }
    }
    Err(io::Error::other(format!("missing cache entry {suffix}")))
}

fn field_str<'a>(val: &'a serde_json::Value, key: &str) -> io::Result<&'a str> {
    val.get(key)
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| io::Error::other(format!("missing string field {key}")))
}

fn sign_package_manifest(manifest: &mut serde_json::Value, secret: &Path) -> io::Result<()> {
    let pair = Ed25519KeyPair::from_pkcs8(&fs::read(secret)?)
        .map_err(|_| io::Error::other("invalid signing key"))?;
    let pub_key = format!("ed25519-{}", STANDARD.encode(pair.public_key().as_ref()));
    let sdk = manifest
        .get("sdk")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("none");
    let size = manifest
        .get("archive_size")
        .and_then(serde_json::Value::as_u64)
        .ok_or_else(|| io::Error::other("missing archive_size"))?;
    let msg = format!(
        "lithra-native-cache-v1\npackage\nkey={}\npackage={}\nversion={}\nos={}\narch={}\nsdk={sdk}\nplan_sha256={}\noutput_digest={}\narchive_blake3={}\narchive_size={size}\n",
        field_str(manifest, "key")?,
        field_str(manifest, "package")?,
        field_str(manifest, "version")?,
        field_str(manifest, "os")?,
        field_str(manifest, "arch")?,
        field_str(manifest, "plan_sha256")?,
        field_str(manifest, "output_digest")?,
        field_str(manifest, "archive_blake3")?,
    );
    let sig = STANDARD.encode(pair.sign(msg.as_bytes()).as_ref());
    if let Some(obj) = manifest.as_object_mut() {
        obj.insert(
            "signatures".into(),
            serde_json::json!([{ "public_key": pub_key, "signature": sig }]),
        );
    }
    Ok(())
}

/// Build alpha, beta, gamma (-> alpha) and publish them as signed SDK-keyed entries.
fn build_signed_sdk_fixture(
    env: &TestEnv,
) -> io::Result<(PathBuf, PathBuf, PathBuf, String, String)> {
    let recipes = env.path("recipes");
    let host_store = env.path("host-store");
    let builder_store = env.path("builder-store");
    let shared_cache = env.path("shared-cache");
    fs::create_dir_all(&recipes)?;

    let sri_a = write_source_archive(&host_store.join("downloads"), "alpha-cli", "hello-alpha")?;
    let sri_b = write_source_archive(&host_store.join("downloads"), "beta-cli", "hello-beta")?;
    let sri_g = write_source_archive(&host_store.join("downloads"), "gamma-cli", "hello-gamma")?;
    write_recipe(&recipes, "alpha", &sri_a, &[])?;
    write_recipe(&recipes, "beta", &sri_b, &[])?;
    write_recipe(&recipes, "gamma", &sri_g, &["alpha"])?;
    fs::write(
        recipes.join("bundle.mr"),
        r#"import lithra
pub pure fn package() -> lithra.Package {
    lithra.Package(name: "bundle", version: "1", build: lithra.Build::Toolkit, dependencies: ["gamma", "beta"])
}"#,
    )?;
    env.ok_host(
        &recipes,
        &[
            "install",
            "bundle",
            "--recipes",
            ".",
            "--offline",
            "--store",
            path_str(&host_store)?,
            "-o",
            path_str(&env.path("host-result"))?,
        ],
    )?;

    let sdk_id = create_minimal_sdk(&builder_store.join("sdk"))?;
    let alpha_digest = seed_sdk_store_entry(
        &builder_store,
        &sdk_id,
        "alpha",
        &find_store_entry(&host_store, "-alpha")?,
        &[],
    )?;
    seed_sdk_store_entry(
        &builder_store,
        &sdk_id,
        "beta",
        &find_store_entry(&host_store, "-beta")?,
        &[],
    )?;
    seed_sdk_store_entry(
        &builder_store,
        &sdk_id,
        "gamma",
        &find_store_entry(&host_store, "-gamma")?,
        &[&alpha_digest],
    )?;

    let (secret, public, inline_pub) = env.keygen("cache")?;
    for (pkg, set_default) in [("gamma", true), ("beta", false)] {
        let mut args = vec![
            "cache",
            "--store",
            path_str(&builder_store)?,
            "push",
            path_str(&shared_cache)?,
            "--secret",
            path_str(&secret)?,
            "--recipes",
            ".",
        ];
        if set_default {
            args.push("--set-default-sdk");
        }
        args.push(pkg);
        env.ok(&recipes, &args)?;
    }
    Ok((recipes, shared_cache, public, inline_pub, sdk_id))
}

fn pull_must_fail(
    env: &TestEnv,
    recipes: &Path,
    cache: &Path,
    pub_key: &Path,
    name: &str,
    reason: &str,
) -> io::Result<()> {
    let store = tempfile::tempdir_in(env.0.path())?;
    let out = env
        .cmd(
            recipes,
            &[
                "cache",
                "--offline",
                "--store",
                path_str(store.path())?,
                "pull",
                "--source",
                path_str(cache)?,
                "--public",
                path_str(pub_key)?,
                "--recipes",
                ".",
                name,
            ],
        )
        .env("LITHRA_HOST_TOOLS", "1")
        .output()?;
    let stderr = String::from_utf8_lossy(&out.stderr);
    if out.status.success() || !stderr.contains(reason) {
        return Err(io::Error::other(format!(
            "expected {reason:?} for {name}, got status={} stderr={stderr}",
            out.status
        )));
    }
    if fs::read_dir(store.path().join("store"))?.count() != 0 {
        return Err(io::Error::other("failed pull polluted local store"));
    }
    Ok(())
}

fn replace_with_forged_tar(
    cache: &Path,
    entry_path: &Path,
    base_manifest: &serde_json::Value,
    secret: &Path,
    tar_bytes: &[u8],
) -> io::Result<()> {
    let hash = blake3::hash(tar_bytes).to_hex().to_string();
    let size = u64::try_from(tar_bytes.len()).map_err(io::Error::other)?;
    fs::write(
        cache.join("blobs").join(format!("{hash}.tar.gz")),
        tar_bytes,
    )?;
    let mut forged = base_manifest.clone();
    if let Some(obj) = forged.as_object_mut() {
        obj.insert("archive_blake3".into(), hash.into());
        obj.insert("archive_size".into(), size.into());
    }
    sign_package_manifest(&mut forged, secret)?;
    fs::write(entry_path, serde_json::to_vec(&forged)?)
}

fn build_malicious_tars() -> io::Result<Vec<(&'static str, Vec<u8>)>> {
    let mut cases = Vec::new();
    let mut tar = tar::Builder::new(GzEncoder::new(Vec::new(), Compression::fast()));
    let mut h = tar::Header::new_gnu();
    h.set_mode(0o644);
    h.set_size(4);
    if let Some(gnu) = h.as_gnu_mut()
        && let Some(slot) = gnu.name.get_mut(..9)
    {
        slot.copy_from_slice(b"../escape");
    }
    h.set_cksum();
    tar.append(&h, &b"evil"[..])?;
    cases.push(("unsafe archive path", tar.into_inner()?.finish()?));

    let mut tar = tar::Builder::new(GzEncoder::new(Vec::new(), Compression::fast()));
    let mut h = tar::Header::new_gnu();
    h.set_entry_type(tar::EntryType::Symlink);
    h.set_mode(0o777);
    h.set_size(0);
    tar.append_link(&mut h, "bin/evil", "/etc/passwd")?;
    cases.push(("absolute symlink", tar.into_inner()?.finish()?));

    let mut tar = tar::Builder::new(GzEncoder::new(Vec::new(), Compression::fast()));
    let mut h = tar::Header::new_gnu();
    h.set_entry_type(tar::EntryType::Link);
    h.set_mode(0o644);
    h.set_size(0);
    tar.append_link(&mut h, "bin/hard", "bin/pkg-a")?;
    cases.push(("unsupported entry", tar.into_inner()?.finish()?));

    let mut tar = tar::Builder::new(GzEncoder::new(Vec::new(), Compression::fast()));
    let mut h = tar::Header::new_gnu();
    h.set_mode(0o4755);
    h.set_size(2);
    h.set_cksum();
    tar.append_data(&mut h, "bin/suid", &b"hi"[..])?;
    cases.push(("setuid/setgid", tar.into_inner()?.finish()?));
    Ok(cases)
}

#[test]
fn fresh_dev_environment_reuses_signed_sdk_prebuilts_without_sdk() {
    let env = TestEnv::new().unwrap();
    let (recipes, shared_cache, public, inline_pub, sdk_id) =
        build_signed_sdk_fixture(&env).unwrap();
    let cache_s = shared_cache.to_str().unwrap();
    let pub_s = public.to_str().unwrap();
    let rec_s = recipes.to_str().unwrap();

    let verify_out = env
        .ok(
            env.0.path(),
            &["cache", "verify", cache_s, "--public", pub_s],
        )
        .unwrap();
    assert!(
        String::from_utf8_lossy(&verify_out.stdout)
            .contains("Verified 3 package(s), 0 SDK(s), 1 default pointer(s)")
    );

    // Fresh dev project WITHOUT SDK, WITHOUT LITHRA_HOST_TOOLS, WITHOUT source archives.
    let dev_dir = env.path("fresh-dev");
    fs::create_dir_all(&dev_dir).unwrap();
    fs::write(
        dev_dir.join("dev.mr"),
        r#"import lithra
pub pure fn dev() -> lithra.Dev {
    lithra.Dev(
        packages: ["gamma", "beta"],
        tasks: [
            lithra.Task(name: "check-gamma", command: ["gamma-cli"]),
            lithra.Task(name: "check-beta", command: ["beta-cli"]),
        ],
    )
}"#,
    )
    .unwrap();

    env.ok(&dev_dir, &["cache", "add", cache_s, "--public", pub_s])
        .unwrap();
    let status: serde_json::Value = serde_json::from_slice(
        &env.ok(&dev_dir, &["cache", "status", "--json"])
            .unwrap()
            .stdout,
    )
    .unwrap();
    assert_eq!(status["mode"], "prebuilt-sdk-id");
    assert_eq!(status["sdk_id"], sdk_id);
    assert_eq!(status["auto_fetch_sdk"], false);

    // First run pulls verified prebuilts and assembles `dev` toolkit without any SDK.
    let first = env
        .ok(
            &dev_dir,
            &["dev", "--recipes", rec_s, "--task", "check-gamma"],
        )
        .unwrap();
    assert_eq!(first.stdout, b"hello-gamma\n");
    let first_err = String::from_utf8_lossy(&first.stderr);
    for expected in [
        "pull   alpha",
        "pull   beta",
        "pull   gamma",
        "build  dev 1",
    ] {
        assert!(first_err.contains(expected), "{first_err}");
    }
    assert!(!dev_dir.join(".lithra/sdk").exists());

    // Second run stays completely offline and hits the warm BLAKE3 reuse path.
    let second = env
        .ok(
            &dev_dir,
            &[
                "dev",
                "--offline",
                "--recipes",
                rec_s,
                "--task",
                "check-beta",
            ],
        )
        .unwrap();
    assert_eq!(second.stdout, b"hello-beta\n");
    let second_err = String::from_utf8_lossy(&second.stderr);
    assert!(second_err.contains("reuse  dev"), "{second_err}");
    assert!(!second_err.contains("pull   "), "{second_err}");

    // Zero-config env-var flow works directly with `lithra run`.
    let env_only = env.path("env-only");
    fs::create_dir_all(&env_only).unwrap();
    let run_out = env
        .cmd(
            &env_only,
            &["run", "beta", "--recipes", rec_s, "--", "beta-cli"],
        )
        .env("LITHRA_CACHE", &shared_cache)
        .env("LITHRA_CACHE_PUBLIC_KEY", &inline_pub)
        .output()
        .unwrap();
    assert!(
        run_out.status.success(),
        "{}",
        String::from_utf8_lossy(&run_out.stderr)
    );
    assert_eq!(run_out.stdout, b"hello-beta\n");
}

#[test]
fn host_tools_round_trip_key_rotation_and_raw_os_pubkey_compatibility() {
    let env = TestEnv::new().unwrap();
    let (work, cache, consumer) = (env.path("work"), env.path("cache"), env.path("consumer"));
    fs::create_dir_all(&work).unwrap();
    fs::create_dir_all(&consumer).unwrap();
    let cache_s = cache.to_str().unwrap();

    let sri = write_source_archive(&work.join(".lithra/downloads"), "demo-cli", "v1").unwrap();
    write_recipe(&work, "demo", &sri, &[]).unwrap();
    fs::write(
        work.join("dev.mr"),
        r#"import lithra
pub pure fn dev() -> lithra.Dev {
    lithra.Dev(packages: ["demo"], tasks: [lithra.Task(name: "hi", command: ["demo-cli"])])
}"#,
    )
    .unwrap();

    let (sec1, pub1, _) = env.keygen("k1").unwrap();
    let (sec2, pub2) = (env.path("k2.key"), env.path("k2.pub"));
    let (s2, p2) = (sec2.to_str().unwrap(), pub2.to_str().unwrap());
    let os_keygen = ["os", "keygen", "--secret", s2, "--public", p2];
    env.ok(env.0.path(), &os_keygen).unwrap();
    assert_eq!(fs::read(&pub2).unwrap().len(), 32);

    let push = |sec: &Path| {
        let s = sec.to_str().unwrap();
        let args = [
            "cache",
            "--offline",
            "push",
            cache_s,
            "--secret",
            s,
            "--dev",
            "--recipes",
            ".",
        ];
        String::from_utf8(env.ok_host(&work, &args).unwrap().stdout).unwrap()
    };
    assert!(push(&sec1).contains("Pushed 2 package(s), skipped 0"));
    assert!(push(&sec1).contains("Pushed 0 package(s), skipped 2"));
    let _ = push(&sec2);
    let compact = env.path("compact");
    let compact = compact.to_str().unwrap();
    let result = env
        .ok_host(
            &work,
            &[
                "cache",
                "--offline",
                "push",
                compact,
                "--secret",
                s2,
                "--dev",
                "--recipes",
                ".",
                "--skip-toolkits",
            ],
        )
        .unwrap();
    assert!(String::from_utf8_lossy(&result.stdout).contains("Pushed 1 package(s)"));
    for key in [pub1.to_str().unwrap(), p2] {
        let v_args = ["cache", "verify", cache_s, "--public", key];
        env.ok(env.0.path(), &v_args).unwrap();
    }

    let dev_mr = work.join("dev.mr");
    let (dev_s, work_s) = (dev_mr.to_str().unwrap(), work.to_str().unwrap());
    let pull_args = [
        "cache",
        "--offline",
        "pull",
        "--source",
        cache_s,
        "--public",
        p2,
        "--dev",
        dev_s,
        "--recipes",
        work_s,
    ];
    let mut compact_args = pull_args;
    compact_args[4] = compact;
    let fresh = env.path("compact-consumer");
    fs::create_dir(&fresh).unwrap();
    let compact_pull = env.ok_host(&fresh, &compact_args).unwrap();
    assert!(
        String::from_utf8_lossy(&compact_pull.stdout).contains("Pulled 1, reused 0, assembled 1")
    );
    let pulled = env.ok_host(&consumer, &pull_args).unwrap();
    assert!(String::from_utf8_lossy(&pulled.stdout).contains("Pulled 2, reused 0, assembled 0"));

    let dev_args = [
        "dev",
        "-f",
        dev_s,
        "--recipes",
        work_s,
        "--offline",
        "--task",
        "hi",
    ];
    assert_eq!(env.ok_host(&consumer, &dev_args).unwrap().stdout, b"v1\n");
}

#[test]
fn opt_in_verified_sdk_acquisition_and_default_off_policy() {
    let env = TestEnv::new().unwrap();
    let src_sdk = env.path("src-sdk");
    let cache = env.path("sdk-cache");
    let recipes = env.path("recipes");
    fs::create_dir_all(&recipes).unwrap();
    let cache_s = cache.to_str().unwrap();
    let rec_s = recipes.to_str().unwrap();

    let sdk_id = create_minimal_sdk(&src_sdk).unwrap();
    let (secret, public, _) = env.keygen("sdk").unwrap();
    let pub_s = public.to_str().unwrap();
    let pushed = env
        .ok(
            env.0.path(),
            &[
                "cache",
                "push-sdk",
                cache_s,
                "--secret",
                secret.to_str().unwrap(),
                "--sdk",
                src_sdk.to_str().unwrap(),
                "--set-default",
            ],
        )
        .unwrap();
    assert!(String::from_utf8_lossy(&pushed.stdout).contains(&sdk_id));
    let verified = env
        .ok(
            env.0.path(),
            &["cache", "verify", cache_s, "--public", pub_s],
        )
        .unwrap();
    assert!(
        String::from_utf8_lossy(&verified.stdout)
            .contains("Verified 0 package(s), 1 SDK(s), 1 default pointer(s)")
    );

    // Default policy: auto_fetch_sdk is OFF; cache miss refuses to fetch SDK implicitly.
    let fresh = env.path("fresh");
    let sri = write_source_archive(&fresh.join(".lithra/downloads"), "miss-cli", "m").unwrap();
    write_recipe(&recipes, "missing", &sri, &[]).unwrap();
    env.ok(&fresh, &["cache", "add", cache_s, "--public", pub_s])
        .unwrap();
    env.fails(
        &fresh,
        &["install", "missing", "--recipes", rec_s, "--offline"],
        "no local native SDK is installed",
    )
    .unwrap();
    assert!(!fresh.join(".lithra/sdk").exists());

    // Explicit `lithra cache pull-sdk` verifies full tree hash, symlinks, and read-only modes.
    let pulled = env.ok(&fresh, &["cache", "pull-sdk"]).unwrap();
    assert!(String::from_utf8_lossy(&pulled.stdout).contains(&sdk_id));
    let pulled_root = fresh.join(".lithra/sdk/root");
    assert_eq!(lithra::Store::sdk_id(&pulled_root).unwrap(), sdk_id);
    assert_eq!(
        fs::read_link(pulled_root.join("bin/sh")).unwrap(),
        PathBuf::from("/usr/bin/bash")
    );
    assert_eq!(
        fs::metadata(pulled_root.join("etc/readonly"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o555
    );
    env.fails(&fresh, &["cache", "pull-sdk"], "destination already exists")
        .unwrap();

    // Opt-in `auto_fetch_sdk = true` acquires and verifies the SDK on cache miss.
    let auto_dir = env.path("auto-sdk");
    fs::create_dir_all(&auto_dir).unwrap();
    write_source_archive(&auto_dir.join(".lithra/downloads"), "miss-cli", "m").unwrap();
    env.ok(
        &auto_dir,
        &[
            "cache",
            "add",
            cache_s,
            "--public",
            pub_s,
            "--auto-fetch-sdk",
        ],
    )
    .unwrap();
    let attempt = env
        .cmd(
            &auto_dir,
            &["install", "missing", "--recipes", rec_s, "--offline"],
        )
        .output()
        .unwrap();
    assert!(!attempt.status.success());
    let stderr = String::from_utf8_lossy(&attempt.stderr);
    assert!(stderr.contains(&format!("sdk    {sdk_id}")), "{stderr}");
    assert_eq!(
        lithra::Store::sdk_id(&auto_dir.join(".lithra/sdk/root")).unwrap(),
        sdk_id
    );
}

#[test]
fn sdk_pull_rejects_corrupt_blobs_and_untrusted_signatures() {
    let env = TestEnv::new().unwrap();
    let src_sdk = env.path("src-sdk");
    let cache = env.path("sdk-cache");
    let sdk_id = create_minimal_sdk(&src_sdk).unwrap();
    let (secret, public, _) = env.keygen("sdk").unwrap();
    let (_, other_pub, _) = env.keygen("other").unwrap();

    env.ok(
        env.0.path(),
        &[
            "cache",
            "push-sdk",
            cache.to_str().unwrap(),
            "--secret",
            secret.to_str().unwrap(),
            "--sdk",
            src_sdk.to_str().unwrap(),
            "--set-default",
        ],
    )
    .unwrap();

    let blob = fs::read_dir(cache.join("blobs"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let orig = fs::read(&blob).unwrap();
    let mut bad = orig.clone();
    bad[0] ^= 0xFF;
    fs::write(&blob, &bad).unwrap();
    let bad_out = env.path("rejected-sdk");
    env.fails(
        env.0.path(),
        &[
            "cache",
            "pull-sdk",
            "--source",
            cache.to_str().unwrap(),
            "--public",
            public.to_str().unwrap(),
            "-o",
            bad_out.to_str().unwrap(),
        ],
        "BLAKE3 mismatch",
    )
    .unwrap();
    assert!(!bad_out.exists());
    fs::write(&blob, &orig).unwrap();

    env.fails(
        env.0.path(),
        &[
            "cache",
            "pull-sdk",
            "--source",
            cache.to_str().unwrap(),
            "--public",
            other_pub.to_str().unwrap(),
            "--sdk-id",
            &sdk_id,
            "-o",
            bad_out.to_str().unwrap(),
        ],
        "untrusted binary cache signature",
    )
    .unwrap();
    assert!(!bad_out.exists());
}

#[test]
fn rejects_tampering_replay_and_malicious_archives() {
    let env = TestEnv::new().unwrap();
    let builder = env.path("builder");
    let cache = env.path("cache");
    fs::create_dir_all(&builder).unwrap();
    let (secret, public, _) = env.keygen("sign").unwrap();
    let (_, other_pub, _) = env.keygen("other").unwrap();

    let sri_a = write_source_archive(&builder.join(".lithra/downloads"), "pkg-a", "A").unwrap();
    let sri_b = write_source_archive(&builder.join(".lithra/downloads"), "pkg-b", "B").unwrap();
    write_recipe(&builder, "pkga", &sri_a, &[]).unwrap();
    write_recipe(&builder, "pkgb", &sri_b, &[]).unwrap();
    for pkg in ["pkga", "pkgb"] {
        env.ok_host(
            &builder,
            &[
                "cache",
                "--offline",
                "push",
                cache.to_str().unwrap(),
                "--secret",
                secret.to_str().unwrap(),
                "--recipes",
                ".",
                pkg,
            ],
        )
        .unwrap();
    }

    let entry_a = find_cache_entry(&cache, "-pkga.json").unwrap();
    let entry_b = find_cache_entry(&cache, "-pkgb.json").unwrap();
    let orig_a = fs::read(&entry_a).unwrap();
    let orig_b = fs::read(&entry_b).unwrap();
    let manifest_a: serde_json::Value = serde_json::from_slice(&orig_a).unwrap();

    // 1. Wrong public key.
    pull_must_fail(&env, &builder, &cache, &other_pub, "pkga", "untrusted").unwrap();

    // 2. Cross-key replay (valid signed pkga manifest served at pkgb key).
    fs::write(&entry_b, &orig_a).unwrap();
    pull_must_fail(&env, &builder, &cache, &public, "pkgb", "manifest mismatch").unwrap();
    fs::write(&entry_b, &orig_b).unwrap();

    // 3. Tampered archive blob.
    let blob_a = cache.join("blobs").join(format!(
        "{}.tar.gz",
        manifest_a["archive_blake3"].as_str().unwrap()
    ));
    let orig_blob = fs::read(&blob_a).unwrap();
    let mut bad_blob = orig_blob.clone();
    bad_blob[0] ^= 0xAA;
    fs::write(&blob_a, &bad_blob).unwrap();
    pull_must_fail(&env, &builder, &cache, &public, "pkga", "BLAKE3 mismatch").unwrap();
    fs::write(&blob_a, &orig_blob).unwrap();

    // 4. Signed manifest claiming wrong output_digest.
    let mut wrong_digest = manifest_a.clone();
    wrong_digest["output_digest"] = "blake3-AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA".into();
    sign_package_manifest(&mut wrong_digest, &secret).unwrap();
    fs::write(&entry_a, serde_json::to_vec(&wrong_digest).unwrap()).unwrap();
    pull_must_fail(
        &env,
        &builder,
        &cache,
        &public,
        "pkga",
        "tree digest mismatch",
    )
    .unwrap();
    fs::write(&entry_a, &orig_a).unwrap();

    // 5. Malicious tar archives (even when validly signed by the trusted key).
    for (expected_err, archive_bytes) in build_malicious_tars().unwrap() {
        replace_with_forged_tar(&cache, &entry_a, &manifest_a, &secret, &archive_bytes).unwrap();
        pull_must_fail(&env, &builder, &cache, &public, "pkga", expected_err).unwrap();
    }
    fs::write(&entry_a, &orig_a).unwrap();
}

#[test]
fn enforces_cache_protocol_offline_and_env_policies() {
    let env = TestEnv::new().unwrap();
    let dir = env.path("cfg");
    let cache = env.path("local-cache");
    fs::create_dir_all(&dir).unwrap();
    fs::create_dir_all(&cache).unwrap();

    let (secret, public, _) = env.keygen("k").unwrap();
    let pub_s = public.to_str().unwrap();
    let sri = write_source_archive(&dir.join(".lithra/downloads"), "p-cli", "p").unwrap();
    write_recipe(&dir, "p", &sri, &[]).unwrap();

    env.fails(
        &dir,
        &[
            "cache",
            "add",
            "http://insecure.example.invalid/cache",
            "--public",
            pub_s,
        ],
        "require https://",
    )
    .unwrap();
    env.fails(
        &dir,
        &[
            "cache",
            "add",
            "https://user:pass@cache.example.invalid/cache",
            "--public",
            pub_s,
        ],
        "without embedded credentials",
    )
    .unwrap();
    env.fails(
        &dir,
        &[
            "cache",
            "--offline",
            "pull",
            "--source",
            "https://cache.example.invalid/native",
            "--public",
            pub_s,
            "--recipes",
            ".",
            "p",
        ],
        "offline: cannot access remote binary cache",
    )
    .unwrap();

    let missing_key = env
        .cmd(&dir, &["cache", "status"])
        .env("LITHRA_CACHE", &cache)
        .output()
        .unwrap();
    assert!(!missing_key.status.success());
    assert!(
        String::from_utf8_lossy(&missing_key.stderr)
            .contains("LITHRA_CACHE requires LITHRA_CACHE_PUBLIC_KEY")
    );
    let conflict = env
        .cmd(&dir, &["install", "p", "--recipes", ".", "--offline"])
        .env("LITHRA_HOST_TOOLS", "1")
        .env(
            "LITHRA_SDK_ID",
            "blake3-AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
        )
        .output()
        .unwrap();
    assert!(!conflict.status.success());
    assert!(
        String::from_utf8_lossy(&conflict.stderr)
            .contains("choose either LITHRA_SDK_ID or LITHRA_HOST_TOOLS")
    );

    let push_inside = env
        .cmd(
            &dir,
            &[
                "cache",
                "--offline",
                "push",
                ".lithra/store/escaped",
                "--secret",
                secret.to_str().unwrap(),
                "--recipes",
                ".",
                "p",
            ],
        )
        .env("LITHRA_HOST_TOOLS", "1")
        .output()
        .unwrap();
    assert!(!push_inside.status.success());
    assert!(String::from_utf8_lossy(&push_inside.stderr).contains("inside the package store"));
}

#[test]
fn cache_configuration_lifecycle_add_policy_and_remove() {
    let env = TestEnv::new().unwrap();
    let dir = env.path("cfg");
    let cache = env.path("local-cache");
    fs::create_dir_all(&dir).unwrap();
    fs::create_dir_all(&cache).unwrap();

    let (_, public, _) = env.keygen("k").unwrap();
    let cache_s = cache.to_str().unwrap();
    let pub_s = public.to_str().unwrap();
    let pinned_id = "blake3-BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB";

    env.ok(
        &dir,
        &[
            "cache", "add", cache_s, "--public", pub_s, "--sdk-id", pinned_id,
        ],
    )
    .unwrap();
    env.ok(&dir, &["cache", "sdk-policy", "--auto-fetch-sdk", "true"])
        .unwrap();
    let st: serde_json::Value =
        serde_json::from_slice(&env.ok(&dir, &["cache", "status", "--json"]).unwrap().stdout)
            .unwrap();
    assert_eq!(st["mode"], "prebuilt-sdk-id");
    assert_eq!(st["sdk_id"], pinned_id);
    assert_eq!(st["auto_fetch_sdk"], true);
    assert_eq!(st["caches"].as_array().unwrap().len(), 1);

    env.ok(
        &dir,
        &[
            "cache",
            "sdk-policy",
            "--clear-sdk-id",
            "--auto-fetch-sdk",
            "false",
        ],
    )
    .unwrap();
    env.ok(&dir, &["cache", "remove", cache_s]).unwrap();
    env.fails(&dir, &["cache", "remove", cache_s], "cache not configured")
        .unwrap();
    let st2: serde_json::Value =
        serde_json::from_slice(&env.ok(&dir, &["cache", "status", "--json"]).unwrap().stdout)
            .unwrap();
    assert_eq!(st2["mode"], "unconfigured");
    assert_eq!(st2["auto_fetch_sdk"], false);
    assert_eq!(st2["caches"].as_array().unwrap().len(), 0);
}

#[test]
fn signed_packages_are_independent_of_unrelated_project_order() {
    let env = TestEnv::new().unwrap();
    let work = env.path("work");
    let consumer = env.path("consumer");
    fs::create_dir_all(&work).unwrap();
    fs::create_dir_all(&consumer).unwrap();
    for (name, deps) in [
        ("alpha", vec![]),
        ("beta", vec![]),
        ("gamma", vec!["alpha", "beta"]),
    ] {
        let pin = write_source_archive(&work.join(".lithra/downloads"), name, name).unwrap();
        write_recipe(&work, name, &pin, &deps).unwrap();
    }
    fs::write(
        work.join("dev.mr"),
        r#"import lithra
pub pure fn dev() -> lithra.Dev {
    lithra.Dev(packages: ["beta", "gamma"])
}"#,
    )
    .unwrap();
    let cache = env.path("cache");
    let (secret, public, _) = env.keygen("test").unwrap();
    env.ok_host(
        &work,
        &[
            "cache",
            "push",
            path_str(&cache).unwrap(),
            "--secret",
            path_str(&secret).unwrap(),
            "--offline",
            "--recipes",
            ".",
            "--dev",
            "--skip-toolkits",
        ],
    )
    .unwrap();
    let result = env
        .ok_host(
            &consumer,
            &[
                "cache",
                "pull",
                "gamma",
                "--offline",
                "--recipes",
                path_str(&work).unwrap(),
                "--source",
                path_str(&cache).unwrap(),
                "--public",
                path_str(&public).unwrap(),
            ],
        )
        .unwrap();
    assert!(String::from_utf8_lossy(&result.stdout).contains("Pulled 3"));
}
