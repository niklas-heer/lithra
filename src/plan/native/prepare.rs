//! Build the SDK using the saved machine, before any native SDK is available.
use super::{BTreeMap, Error, File, Path, Plan, Store, build, fs, io, parent};
use rustix::fs::{CWD, RenameFlags, renameat_with};
use std::process::{Command, Stdio};

fn isolated(root: &Path) -> Command {
    let mut command = crate::isolate_command();
    command
        .env_clear()
        .args(["--uid", "1000", "--gid", "1000", "--ro-bind"])
        .arg(root)
        .args(["/", "--proc", "/proc", "--dev", "/dev", "--tmpfs", "/tmp"]);
    command
}

fn shell(command: &mut Command, script: &str, phase: &str) -> io::Result<()> {
    let status = command
        .args(["/bin/bash", "-c", script])
        .stdout(io::stderr())
        .status()?;
    if !status.success() {
        return Err(Error::other(format!("{phase} failed ({status})")));
    }
    Ok(())
}

fn releases(work: &Path) -> io::Result<()> {
    let mut sources = BTreeMap::new();
    for name in ["bat", "fd", "ripgrep", "fzf"] {
        let plan = Plan::resolve(name, None, None).map_err(Error::other)?;
        let (url, pin) = plan
            .packages
            .last()
            .and_then(|p| p.build.archive())
            .ok_or_else(|| Error::other(format!("missing release for {name}")))?;
        sources.insert(name, (url.to_owned(), pin.to_owned()));
    }
    fs::write(work.join("releases.json"), serde_json::to_vec(&sources)?)
}

fn download(work: &Path, requests: &BTreeMap<String, String>) -> io::Result<()> {
    let queue = std::sync::Mutex::new(requests.iter());
    std::thread::scope(|scope| {
        let mut jobs = Vec::new();
        for _ in 0..6 {
            jobs.push(scope.spawn(|| -> io::Result<()> {
                loop {
                    let Some((key, url)) = queue
                        .lock()
                        .map_err(|_| Error::other("download queue failed"))?
                        .next()
                    else {
                        return Ok(());
                    };
                    if Path::new(key).file_name() != Some(key.as_ref()) {
                        return Err(Error::other("invalid SDK input name"));
                    }
                    build::download(url, &File::create_new(work.join(key))?)?;
                }
            }));
        }
        for job in jobs {
            job.join()
                .map_err(|_| Error::other("SDK download worker failed"))??;
        }
        Ok(())
    })
}

fn inputs(
    root: &Path,
    work: &Path,
    cache: &Path,
    offline: bool,
    verify_only: bool,
) -> io::Result<()> {
    releases(work)?;
    let new = work.join("new");
    fs::create_dir(&new)?;
    fs::create_dir(work.join("go"))?;
    fs::create_dir_all(work.join("sdk/root"))?;
    let mut check = isolated(root);
    check
        .arg("--bind")
        .arg(work)
        .args(["/work", "--ro-bind"])
        .arg(cache)
        .args([
            "/sources",
            "/usr/bin/python3",
            "-IB",
            "-c",
            include_str!("prepare/inputs.py"),
            if verify_only { "verify" } else { "install" },
        ])
        .stderr(Stdio::inherit());
    // At most two fetches: pinned releases, then their locked dependencies.
    for pass in 0..=2 {
        let output = check.output()?;
        if !output.status.success() {
            return Err(Error::other("SDK input verification failed"));
        }
        let requests: BTreeMap<String, String> = serde_json::from_slice(&output.stdout)?;
        let Some(key) = requests.keys().next() else {
            // Nothing enters the shared cache until every archive has passed
            // the release hash, Cargo.lock or go.sum check in the machine.
            for entry in fs::read_dir(&new)? {
                let entry = entry?;
                let tmp = tempfile::NamedTempFile::new_in(cache)?;
                fs::copy(entry.path(), tmp.path())?;
                tmp.persist_noclobber(cache.join(entry.file_name()))?;
            }
            return Ok(());
        };
        if offline {
            return Err(Error::other(format!("missing offline input {key}")));
        }
        if pass == 2 {
            return Err(Error::other("SDK inputs changed during preparation"));
        }
        eprintln!("Fetching {} SDK inputs", requests.len());
        download(&new, &requests)?;
    }
    Err(Error::other("incomplete SDK inputs"))
}

fn assemble(machine: &Path, compiler: &Path, work: &Path, out: &Path) -> io::Result<()> {
    let sdk = work.join("sdk");
    let root = sdk.join("root");
    shell(
        isolated(machine)
            .arg("--bind")
            .arg(work)
            .args(["/work", "--ro-bind"])
            .arg(compiler)
            .arg("/tmp/compiler"),
        include_str!("prepare/assemble"),
        "SDK assembly",
    )?;
    fs::create_dir(work.join("build"))?;
    shell(
        isolated(&root)
            .arg("--bind")
            .arg(root.join("go"))
            .args(["/go", "--bind"])
            .arg(work.join("build"))
            .args(["/work", "--ro-bind"])
            .arg(work.join("go"))
            .arg("/sources"),
        include_str!("prepare/go"),
        "Go bootstrap",
    )?;
    let id = Store::sdk_id(&root)?;
    fs::write(sdk.join("digest"), format!("{id}\n"))?;
    renameat_with(CWD, &sdk, CWD, out, RenameFlags::NOREPLACE)?;
    println!("Prepared native SDK {} in {}", id, out.display());
    Ok(())
}

impl Store {
    /// Verify the SDK sources, optionally assembling a new SDK from a compiler and destination.
    ///
    /// # Errors
    /// Fails for missing or damaged sources, incomplete machines or an existing destination.
    pub fn prepare_sdk(
        machine: &Path,
        cache: &Path,
        offline: bool,
        target: Option<(&Path, &Path)>,
    ) -> io::Result<()> {
        let root = machine.join("root");
        if !root.join("sdk/bin/make").is_file() {
            return Err(Error::other(
                "expected a build machine with root/sdk/bin/make",
            ));
        }
        let temp = if let Some((compiler, out)) = target {
            if out.is_symlink() || out.try_exists()? {
                return Err(Error::other(format!(
                    "destination already exists: {}",
                    out.display()
                )));
            }
            if !compiler.join("modern/bin/gcc").is_file()
                || !compiler.join("rust/bin/rustc").is_file()
            {
                return Err(Error::other("expected GCC and Rust bootstrap outputs"));
            }
            fs::create_dir_all(parent(out))?;
            tempfile::tempdir_in(parent(out))?
        } else {
            tempfile::tempdir()?
        };
        if !offline {
            fs::create_dir_all(cache)?;
        } else if !cache.is_dir() {
            return Err(Error::other(format!(
                "missing offline cache {}",
                cache.display()
            )));
        }
        inputs(&root, temp.path(), cache, offline, target.is_none())?;
        if let Some((compiler, out)) = target {
            assemble(&root, compiler, temp.path(), out)
        } else {
            println!("Verified native SDK sources in {}", cache.display());
            Ok(())
        }
    }
}
