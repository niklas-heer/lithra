//! From the annotated hex0 source to a static `TinyCC`, without a prior SDK.
use super::{Digest, Error, Path, Sha256, Store, build, fs, io, parent};
use flate2::read::GzDecoder;
use rustix::fs::{CWD, RenameFlags, renameat_with};
use std::{
    os::unix::fs::PermissionsExt,
    process::{Command, Stdio},
};
mod cross;
mod musl;

const FLAGS: &str = "-DONE_SOURCE -DTCC_TARGET_X86_64 -DCONFIG_TCC_STATIC -DCONFIG_TCC_BCHECK=0 \
    -DCONFIG_TCC_BACKTRACE=0 -DCONFIG_TCC_SEMLOCK=0";
const SEED: &str = "e650a1b5bdcfd79689569a3199a252a76622f7ea4fe036a5dddc2039fdad79c5";
const BOOT: &str = "68339f674652b934929568b613a74f75668d3fee6664b4d528781d764f5e7750";
const MANIFEST: &str = "51735898ca5f87d6303cd23d9c206610c4b2e87a90f21448f982df4d4a86d4c5";

fn hash(data: &[u8]) -> io::Result<String> {
    use std::fmt::Write as _;
    let mut result = String::new();
    for byte in Sha256::digest(data) {
        write!(result, "{byte:02x}").map_err(Error::other)?;
    }
    Ok(result)
}

fn verify(data: &[u8], expected: &str, name: &str) -> io::Result<()> {
    let digest = hash(data)?;
    if digest != expected {
        return Err(Error::other(format!(
            "SHA-256 mismatch for {name}: {digest}"
        )));
    }
    Ok(())
}

fn unpack(data: &[u8], dir: &Path) -> io::Result<()> {
    fs::create_dir(dir)?;
    let mut tar = tar::Archive::new(GzDecoder::new(data));
    for entry in tar.entries()? {
        let mut entry = entry?;
        let path: std::path::PathBuf = entry.path()?.components().skip(1).collect();
        if path.as_os_str().is_empty() {
            continue;
        }
        if !path
            .components()
            .all(|c| matches!(c, std::path::Component::Normal(_)))
        {
            return Err(Error::other("invalid bootstrap archive path"));
        }
        let dest = dir.join(path);
        if entry.header().entry_type().is_dir() {
            fs::create_dir_all(dest)?;
        } else if entry.header().entry_type().is_file() {
            fs::create_dir_all(parent(&dest))?;
            entry.unpack(dest)?;
        } else {
            return Err(Error::other("unexpected bootstrap archive entry"));
        }
    }
    Ok(())
}

fn sources(cache: &Path, offline: bool, work: Option<&Path>) -> io::Result<()> {
    if !offline {
        fs::create_dir_all(cache)?;
    }
    for line in include_str!("bootstrap/sources").lines() {
        let [hash, name, url] = line
            .split_whitespace()
            .collect::<Vec<_>>()
            .try_into()
            .map_err(|_| Error::other("invalid source pin"))?;
        let path = cache.join(name);
        if !path.try_exists()? {
            if offline {
                return Err(Error::other(format!("missing offline input {name}")));
            }
            let tmp = tempfile::NamedTempFile::new_in(cache)?;
            build::download(url, tmp.as_file())?;
            verify(&fs::read(tmp.path())?, hash, name)?;
            tmp.persist_noclobber(&path)?;
        }
        let bytes = fs::read(path)?;
        verify(&bytes, hash, name)?;
        if let Some(dir) = work {
            unpack(&bytes, &dir.join(name))?;
            if name == "musl" {
                unpack(&bytes, &dir.join("final"))?;
            }
        }
    }
    Ok(())
}

fn executable(path: &Path) -> io::Result<()> {
    fs::set_permissions(path, fs::Permissions::from_mode(0o755))
}

fn decode(text: &str) -> io::Result<Vec<u8>> {
    let hex: String = text
        .lines()
        .filter_map(|line| line.split([';', '#']).next())
        .flat_map(str::chars)
        .filter(|c| !c.is_ascii_whitespace())
        .collect();
    if !hex.len().is_multiple_of(2) {
        return Err(Error::other("incomplete hex byte"));
    }
    hex.as_bytes()
        .chunks(2)
        .map(|pair| {
            u8::from_str_radix(std::str::from_utf8(pair).map_err(Error::other)?, 16)
                .map_err(Error::other)
        })
        .collect()
}

fn box_cmd(root: &Path, dest: &str, cwd: &str) -> Command {
    let mut cmd = crate::isolate_command();
    cmd.env_clear()
        .arg("--bind")
        .arg(root)
        .args([dest, "--dev", "/dev", "--chdir", cwd, "--"])
        .stdin(Stdio::null());
    cmd
}

fn checked(cmd: &mut Command, name: &str) -> io::Result<()> {
    let out = cmd.output()?;
    if out.status.success() {
        return Ok(());
    }
    let tail = out
        .stdout
        .iter()
        .chain(&out.stderr)
        .copied()
        .collect::<Vec<_>>();
    let msg = tail
        .get(tail.len().saturating_sub(800)..)
        .unwrap_or_default();
    Err(Error::other(format!(
        "{name}: {}\n{}",
        out.status,
        String::from_utf8_lossy(msg)
    )))
}

struct Tree<'a>(&'a Path);
impl Tree<'_> {
    fn run(&self, dir: &str, program: &str, args: &str) -> io::Result<()> {
        let mut cmd = box_cmd(self.0, "/build", &format!("/build/{dir}"));
        checked(
            cmd.arg(program).args(args.split_ascii_whitespace()),
            program,
        )
    }

    fn hex(&self) -> io::Result<()> {
        let dir = self.0.join("alt");
        let bytes = decode(&fs::read_to_string(dir.join("x86/hex0_x86.hex0"))?)?;
        verify(&bytes, SEED, "hex0")?;
        let seed = dir.join("x86/artifact/hex0-seed");
        fs::write(&seed, &bytes)?;
        executable(&seed)?;
        checked(
            box_cmd(&dir, "/", "/").args([
                "/x86/artifact/hex0-seed",
                "x86/kaem-minimal.hex0",
                "x86/artifact/kaem-optional-seed",
            ]),
            "hex0 (requires 32-bit x86 execution)",
        )?;
        checked(
            box_cmd(&dir, "/", "/").arg("/x86/artifact/kaem-optional-seed"),
            "kaem",
        )?;
        verify(
            &fs::read(dir.join("x86/artifact/hex0"))?,
            SEED,
            "rebuilt hex0",
        )?;
        let boot = dir.join("boot");
        fs::copy(dir.join("artifacts/tcc_27_boot_static.exe"), &boot)?;
        verify(&fs::read(&boot)?, BOOT, "bootstrap TinyCC")?;
        executable(&boot)
    }

    // A saved machine supplies the utilities needed by the longer GCC/Rust
    // recipe. It starts again at hex0 and checks for preinstalled compilers.
    fn rebuild(&self, machine: &Path, cache: &Path, stage: &str) -> io::Result<()> {
        let root = machine.join("root");
        if !root.join("recipe/root/rebuild").is_file() || !root.join("sdk/bin/bash").is_file() {
            return Err(Error::other("expected a saved bootstrap machine"));
        }
        if !cache.is_dir() {
            return Err(Error::other("missing offline source cache"));
        }
        let status = crate::isolate_command()
            .env_clear()
            .args(["--cap-add", "CAP_SYS_CHROOT", "--ro-bind"])
            .arg(root)
            .args([
                "/",
                "--dev",
                "/dev",
                "--proc",
                "/proc",
                "--tmpfs",
                "/tmp",
                "--ro-bind",
            ])
            .arg(cache)
            .args(["/sources", "--bind"])
            .arg(self.0)
            .args([
                "/work",
                "--chdir",
                "/work",
                "--",
                "/bin/bash",
                "/recipe/root/rebuild",
                stage,
                "start",
                "4",
            ])
            .stdin(Stdio::null())
            .status()?;
        if !status.success() {
            return Err(Error::other(format!("machine bootstrap failed ({status})")));
        }
        Ok(())
    }

    fn test(&self) -> io::Result<()> {
        let root = self.0.join("out");
        fs::create_dir(self.0.join("test"))?;
        fs::write(
            self.0.join("test/hello.c"),
            "#include <stdio.h>\nint main(void){return puts(\"Lithra\")<0;}\n",
        )?;
        let mut cmd = crate::isolate_command();
        cmd.env_clear()
            .arg("--ro-bind")
            .arg(root.join("usr"))
            .args(["/usr", "--bind"])
            .arg(self.0.join("test"))
            .args([
                "/test",
                "--dev",
                "/dev",
                "--chdir",
                "/test",
                "--",
                "/usr/bin/tcc",
                "-static",
                "hello.c",
                "-o",
                "hello",
            ]);
        checked(&mut cmd, "static C probe")?;
        let result = box_cmd(&self.0.join("test"), "/test", "/test")
            .arg("/test/hello")
            .output()?;
        if !result.status.success() || result.stdout != b"Lithra\n" {
            return Err(Error::other("static C probe failed"));
        }
        Ok(())
    }
}

impl Store {
    /// Build and check the first static Linux C toolchain or just verify its sources.
    ///
    /// # Errors
    /// Fails for unsupported kernels, damaged inputs, divergent builds or an occupied destination.
    pub fn bootstrap(
        cache: &Path,
        offline: bool,
        out: Option<&Path>,
        machine: Option<(&Path, &str)>,
    ) -> io::Result<()> {
        let Some(out) = out else {
            sources(cache, offline, None)?;
            println!("Verified the three pinned bootstrap archives.");
            return Ok(());
        };
        if out.try_exists()? || out.is_symlink() {
            return Err(Error::other("bootstrap destination already exists"));
        }
        fs::create_dir_all(parent(out))?;
        let work = tempfile::tempdir_in(parent(out))?;
        let tree = Tree(work.path());
        if let Some((dir, stage)) = machine {
            tree.rebuild(dir, cache, stage)?;
        } else {
            sources(cache, offline, Some(work.path()))?;
            eprintln!("Building the 32-bit compiler from hex0");
            tree.hex()?;
            eprintln!("Building the 64-bit compiler and bootstrap runtime");
            tree.headers()?;
            tree.bridge()?;
            tree.finish()?;
            tree.test()?;
        }
        tree.verify_output()?;
        renameat_with(
            CWD,
            work.path().join("out"),
            CWD,
            out,
            RenameFlags::NOREPLACE,
        )?;
        println!(
            "Verified all 234 TinyCC and musl files. Published {}",
            out.display()
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{MANIFEST, decode, verify};

    #[test]
    fn hex0_ignores_comments_but_rejects_invalid_bytes() {
        assert_eq!(decode("7f 45 # ELF\n4c\t46; abc\n").unwrap(), b"\x7fELF");
        assert!(decode("ab c").is_err());
        assert!(decode("0z").is_err());
    }

    #[test]
    fn standalone_pins_match_the_full_bootstrap() {
        let pins = include_str!("bootstrap/sources");
        assert_eq!(pins.lines().count(), 3);
        assert!(include_str!("../../../scripts/seed/sources").starts_with(pins));
        let files = include_str!("../../../tests/fixtures/boots/full/outputs.sha256")
            .lines()
            .filter(|line| line.contains("  ./usr/"));
        assert_eq!(files.clone().count(), 234);
        let mut text = String::new();
        for line in files {
            text.push_str(line);
            text.push('\n');
        }
        verify(text.as_bytes(), MANIFEST, "reference toolchain").unwrap();
    }
}
