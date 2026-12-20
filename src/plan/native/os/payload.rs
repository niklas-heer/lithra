//! Share the verified source-built kernel and static tools across image formats.
use super::{Error, Path, PathBuf, Store, checked, fs, io, packages};
use crate::plan::{Plan, forge};
use sha2::{Digest as _, Sha256};
use std::{
    fs::File,
    process::{Command, Stdio},
};

const COMPILE: &[u8] = include_bytes!("compile");
const LANGUAGES: &[u8] = include_bytes!("languages");
const DESKTOP: &[u8] = include_bytes!("terminal.c");

pub(in crate::plan) fn key(roots: &[String]) -> io::Result<Vec<u8>> {
    let mut hash = Sha256::new();
    forge::hash_builder(&mut hash)?;
    for part in [
        COMPILE,
        LANGUAGES,
        DESKTOP,
        include_bytes!("payload.rs").as_slice(),
    ] {
        hash.update(Sha256::digest(part));
    }
    hash.update(serde_json::to_vec(&(roots, packages::resolve(roots)?))?);
    Ok(hash.finalize().to_vec())
}

pub(in crate::plan) fn build(store: &Store, roots: &[String]) -> io::Result<PathBuf> {
    store.component("payload", &key(roots)?, |work, out| {
        let plan = Plan::resolve("forge", None, None).map_err(Error::other)?;
        let base = store.realize(&plan)?;
        let sdk = forge::recipe(&plan)?.sdk(store)?;
        let root = work.join("root");
        fs::create_dir_all(root.join("usr/bin"))?;
        fs::copy(base.join("boot/vmlinuz"), out.join("vmlinuz"))?;
        fs::copy(
            base.join("runtime/bin/busybox"),
            root.join("usr/bin/busybox"),
        )?;
        checked(
            Command::new("tar")
                .arg("xzf")
                .arg(sdk.join("sdk.tar.gz"))
                .arg("-C")
                .arg(work),
        )?;
        fs::copy(work.join("sdk/bin/bash"), root.join("usr/bin/bash"))?;
        for name in roots {
            if matches!(
                name.as_str(),
                "make" | "musl" | "tinycc" | "busybox" | "gcc" | "bash"
            ) || (name == "sqlite3" && roots.iter().any(|r| r == "python3"))
                || (name == "curl" && roots.iter().any(|r| r == "git"))
            {
                continue;
            }
            let package = application(store, &work.join("sdk"), name)?;
            checked(
                Command::new("cp")
                    .arg("-a")
                    .arg(package.join("usr"))
                    .arg(&root),
            )?;
        }
        development(work, &base, roots)?;
        checked(
            Command::new("tar")
                .args([
                    "--sort=name",
                    "--mtime=@1704067200",
                    "--owner=0",
                    "--group=0",
                    "--numeric-owner",
                    "-czf",
                ])
                .arg(out.join("root.tar.gz"))
                .arg("-C")
                .arg(&root)
                .arg("."),
        )?;
        Ok(())
    })
}

// Keep each application and its static libraries together. A change to
// Studio's package list can reuse the same tools as the toolbox guest.
fn application(store: &Store, sdk: &Path, name: &str) -> io::Result<PathBuf> {
    let roots = [name.to_owned()];
    store.component(&format!("app-{name}"), &key(&roots)?, |work, out| {
        let inputs = work.join("inputs");
        fs::create_dir(&inputs)?;
        fs::create_dir(work.join("build"))?;
        fs::create_dir_all(work.join("root/usr/bin"))?;
        std::os::unix::fs::symlink(sdk, work.join("sdk"))?;
        let mut names = Vec::new();
        for p in packages::resolve(&roots)? {
            let last = p.name == name;
            if p.name != "zlib" {
                fs::hard_link(
                    store.fetch(&p.url, &p.sha256)?,
                    inputs.join(format!("{}.src", p.name)),
                )?;
                if !matches!(p.name.as_str(), "font" | "libvterm") {
                    names.push(p.name);
                }
            }
            if last {
                break;
            }
        }
        if language(name) {
            fs::write(inputs.join("languages"), LANGUAGES)?;
            checked(
                Command::new("bash")
                    .current_dir(work)
                    .arg("inputs/languages")
                    .arg(if store.offline { "offline" } else { "online" })
                    .arg(name),
            )?;
        } else {
            fs::write(inputs.join("compile"), COMPILE)?;
            fs::write(inputs.join("terminal.c"), DESKTOP)?;
            compile(work, &names)?;
        }
        fs::rename(work.join("root/usr"), out.join("usr"))
    })
}

pub(super) fn language(name: &str) -> bool {
    matches!(name, "ripgrep" | "fd" | "bat" | "fzf")
}

fn development(work: &Path, base: &Path, roots: &[String]) -> io::Result<()> {
    let root = work.join("root");
    let requested = |name: &str| roots.iter().any(|r| r == name);
    if requested("make") {
        fs::copy(base.join("runtime/usr/bin/make"), root.join("usr/bin/make"))?;
    }
    if requested("tinycc") || requested("musl") {
        for name in ["include", "lib"] {
            checked(
                Command::new("cp")
                    .arg("-a")
                    .arg(base.join("runtime/usr").join(name))
                    .arg(root.join("usr")),
            )?;
        }
        for name in ["cc", "tcc"] {
            if !requested("tinycc") || (name == "cc" && requested("gcc")) {
                continue;
            }
            fs::copy(
                base.join("runtime/usr/bin").join(name),
                root.join("usr/bin").join(name),
            )?;
        }
    }
    if requested("gcc") {
        let sdk = root.join("sdk");
        fs::create_dir_all(sdk.join("bin"))?;
        for dir in ["usr", "lib/gcc", "libexec/gcc", "x86_64-linux-musl"] {
            checked(
                Command::new("cp")
                    .current_dir(work)
                    .args(["-a", "--parents"])
                    .arg(format!("sdk/{dir}"))
                    .arg(&root),
            )?;
        }
        fs::copy(work.join("sdk/bin/gcc"), sdk.join("bin/gcc"))?;
        for name in ["gcc", "cc"] {
            std::os::unix::fs::symlink("/sdk/bin/gcc", root.join("usr/bin").join(name))?;
        }
    }
    Ok(())
}

fn compile(work: &Path, names: &[String]) -> io::Result<()> {
    eprintln!("  build  {}", names.join(", "));
    let log = work.join("build.log");
    let output = File::create(&log)?;
    let status = crate::isolate_command()
        .args([
            "--die-with-parent",
            "--new-session",
            "--unshare-all",
            "--uid",
            "0",
            "--gid",
            "0",
            "--clearenv",
            "--ro-bind",
            "/usr",
            "/usr",
            "--symlink",
            "usr/bin",
            "/bin",
            "--symlink",
            "usr/lib",
            "/lib",
            "--symlink",
            "usr/lib64",
            "/lib64",
            "--dev",
            "/dev",
            "--proc",
            "/proc",
            "--tmpfs",
            "/tmp",
        ])
        .arg("--bind")
        .arg(work.join("build"))
        .arg("/build")
        .arg("--ro-bind")
        .arg(work.join("sdk").canonicalize()?)
        .arg("/sdk")
        .arg("--ro-bind")
        .arg(work.join("inputs"))
        .arg("/inputs")
        .arg("--bind")
        .arg(work.join("root"))
        .arg("/out")
        .args([
            "--chdir",
            "/build",
            "--setenv",
            "PATH",
            "/usr/bin:/bin",
            "/bin/bash",
            "/inputs/compile",
        ])
        .args(names)
        .stdin(Stdio::null())
        .stdout(output.try_clone()?)
        .stderr(output)
        .status()?;
    if !status.success() {
        let errors = fs::read_to_string(log)?;
        let mut tail: Vec<_> = errors.lines().rev().take(35).collect();
        tail.reverse();
        return Err(Error::other(format!(
            "guest package build failed ({status})\n{}",
            tail.join("\n")
        )));
    }
    Ok(())
}
