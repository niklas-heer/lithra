//! Select the initial compiler before looking up the SDK or a derived image.
use super::{Command, Error, File, Forge, Stdio, Store, fs, io};
use sha2::{Digest as _, Sha256};
use std::path::{Path, PathBuf};

const SANDBOX: &[u8] = include_bytes!("sandbox");

pub(super) struct Compiler {
    root: PathBuf,
    pub(super) identity: [u8; 32],
}

impl Compiler {
    pub(super) fn selected() -> io::Result<Option<Self>> {
        std::env::var_os("LITHRA_SOURCE_CC")
            .as_deref()
            .map(Path::new)
            .map(Self::load)
            .transpose()
    }

    fn load(path: &Path) -> io::Result<Self> {
        if path.as_os_str().is_empty() {
            return Err(Error::other("LITHRA_SOURCE_CC needs a bootstrap directory"));
        }
        let root = path.join("modern").canonicalize().map_err(|e| {
            Error::other(format!(
                "LITHRA_SOURCE_CC needs a complete GCC bootstrap: {e}"
            ))
        })?;
        for tool in ["gcc", "cc", "cpp", "c++", "g++"] {
            if !root.join("bin").join(tool).is_file() {
                return Err(Error::other(format!("LITHRA_SOURCE_CC is missing {tool}")));
            }
        }
        let mut hash = Sha256::new();
        hash.update(b"lithra/source-compiler/v1");
        hash.update(SANDBOX);
        hash.update(crate::plan::native::checksum(&root)?);
        Ok(Self {
            root,
            identity: hash.finalize().into(),
        })
    }

    fn command(&self, work: &Path) -> io::Result<Command> {
        let sandbox = work.join("sandbox");
        fs::write(&sandbox, SANDBOX)?;
        let mut command = Command::new("/bin/bash");
        command
            .env("LITHRA_LAUNCHER", std::env::current_exe()?)
            .arg(sandbox)
            .arg("--compiler")
            .arg(&self.root);
        Ok(command)
    }
}

pub(super) const SCRIPT: &[u8] = include_bytes!("bootstrap");

impl Forge {
    pub(in crate::plan) fn sdk(&self, store: &Store) -> io::Result<PathBuf> {
        let mut key = serde_json::to_vec(&(&self.sources, &self.bootstrap))?;
        key.extend_from_slice(SCRIPT);
        let compiler = Compiler::selected()?;
        if let Some(cc) = &compiler {
            key.extend_from_slice(&cc.identity);
        }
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
            let mut command = if let Some(cc) = &compiler {
                cc.command(work)?
            } else {
                host_command()
            };
            let status = command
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

fn host_command() -> Command {
    let mut command = crate::isolate_command();
    command.args([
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
    ]);
    command
}

#[cfg(test)]
mod tests {
    use super::Compiler;
    use std::fs;

    #[test]
    fn compiler_identity_covers_private_tools_and_is_relocatable() {
        let dir = tempfile::tempdir().unwrap();
        let seed = dir.path().join("source");
        let bin = seed.join("modern/bin");
        fs::create_dir_all(&bin).unwrap();
        for tool in ["gcc", "cc", "cpp", "c++", "g++"] {
            fs::write(bin.join(tool), tool).unwrap();
        }
        let first = Compiler::load(&seed).unwrap();
        let other = dir.path().join("copy");
        fs::rename(seed, &other).unwrap();
        let identity = || Compiler::load(&other).unwrap().identity;
        assert_eq!(first.identity, identity());
        fs::write(other.join("modern/cc1"), "new backend").unwrap();
        assert_ne!(first.identity, identity());
    }
}
