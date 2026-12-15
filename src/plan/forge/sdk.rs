//! Compile stage zero with the host compiler. Only source-built tools cross
//! into the empty filesystem shared by the host and guest builds.
use super::{Command, Error, File, Forge, Stdio, Store, fs, io};
use std::path::PathBuf;

pub(super) const SCRIPT: &[u8] = include_bytes!("bootstrap");

impl Forge {
    pub(in crate::plan) fn sdk(&self, store: &Store) -> io::Result<PathBuf> {
        let mut key = serde_json::to_vec(&(&self.sources, &self.bootstrap))?;
        key.extend_from_slice(SCRIPT);
        store.component("sdk", &key, |work, out| {
            let inputs = work.join("inputs");
            fs::create_dir(work.join("build"))?;
            fs::create_dir(work.join("sdk"))?;
            fs::create_dir(&inputs)?;
            for pin in self.sources.iter().chain(&self.bootstrap) {
                fs::hard_link(
                    store.fetch(&pin.url, &pin.sha256)?,
                    inputs.join(format!("{}.src", pin.name)),
                )?;
            }
            fs::write(inputs.join("bootstrap"), SCRIPT)?;
            let log = work.join("bootstrap.log");
            eprintln!("  build  source toolchain (GCC, binutils, musl and build tools)");
            let output = File::create(&log)?;
            let status = Command::new("bwrap")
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
                .arg("--bind")
                .arg(work.join("sdk"))
                .arg("/sdk")
                .arg("--ro-bind")
                .arg(&inputs)
                .arg("/inputs")
                .arg("--bind")
                .arg(out)
                .arg("/out")
                .args([
                    "--chdir",
                    "/build",
                    "--setenv",
                    "PATH",
                    "/usr/bin:/bin",
                    "/bin/bash",
                    "/inputs/bootstrap",
                ])
                .stdin(Stdio::null())
                .stdout(output.try_clone()?)
                .stderr(output)
                .status()?;
            if !status.success() {
                let errors = fs::read_to_string(log)?;
                let mut tail: Vec<_> = errors.lines().rev().take(35).collect();
                tail.reverse();
                return Err(Error::other(format!(
                    "toolchain build failed ({status})\n{}",
                    tail.join("\n")
                )));
            }
            Ok(())
        })
    }
}
