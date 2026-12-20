//! From the annotated hex0 source to a static `TinyCC`, without a prior SDK.
use super::{Digest, Error, Path, Sha256, Store, build, fs, io, parent};
use flate2::read::GzDecoder;
use rustix::fs::{CWD, RenameFlags, renameat_with};
use std::{
    os::unix::fs::PermissionsExt,
    process::{Command, Stdio},
};
mod builder;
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

fn unpack(data: impl io::Read, dir: &Path) -> io::Result<()> {
    fs::create_dir(dir)?;
    let mut tar = tar::Archive::new(data);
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

fn archive(cache: &Path, offline: bool, hash: &str, name: &str, url: &str) -> io::Result<Vec<u8>> {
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
    Ok(bytes)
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
        let bytes = archive(cache, offline, hash, name, url)?;
        if let Some(dir) = work {
            unpack(GzDecoder::new(bytes.as_slice()), &dir.join(name))?;
            if name == "musl" {
                unpack(GzDecoder::new(bytes.as_slice()), &dir.join("final"))?;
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

    fn seed(&self, cache: &Path, offline: bool) -> io::Result<()> {
        sources(cache, offline, Some(self.0))?;
        eprintln!("Building the 32-bit compiler from hex0");
        self.hex()?;
        eprintln!("Building the 64-bit compiler and bootstrap runtime");
        self.headers()?;
        self.bridge()?;
        self.finish()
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
        if !root.join("recipe/root/rebuild").is_file()
            || !(root.join("sdk/bin/bash").is_file() || root.join("usr/bin/bash").is_file())
        {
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

/// Starting point for a standalone or saved-machine bootstrap.
#[derive(Clone, Copy, Debug)]
pub enum BootstrapSource<'a> {
    /// Start with the pinned hexadecimal source.
    Hex0,
    /// Verify the entire seed against the reference manifest before running it.
    TinyCc(&'a Path),
    /// Resume from a trusted GCC checkpoint.
    Gcc(&'a Path),
    /// Start at hex0 using a trusted machine's own tools and recipe.
    Machine(&'a Path),
}

impl Store {
    /// Build the first static Linux C toolchain or run a saved machine's recipe.
    ///
    /// # Errors
    /// Fails if the selected bootstrap cannot complete or its output diverges.
    pub fn bootstrap(
        cache: &Path,
        offline: bool,
        out: Option<&Path>,
        machine: Option<(&Path, &str)>,
    ) -> io::Result<()> {
        let (source, stage) = machine.map_or((BootstrapSource::Hex0, "tinycc"), |(dir, stage)| {
            (BootstrapSource::Machine(dir), stage)
        });
        Self::bootstrap_from(cache, offline, out, source, stage)
    }

    /// Bootstrap a C toolchain or a Linux builder, or check its pinned sources.
    ///
    /// # Errors
    /// Fails for unsupported kernels, damaged inputs, divergent builds or an occupied destination.
    pub fn bootstrap_from(
        cache: &Path,
        offline: bool,
        out: Option<&Path>,
        source: BootstrapSource<'_>,
        stage: &str,
    ) -> io::Result<()> {
        use BootstrapSource::{Gcc, Hex0, Machine, TinyCc};
        let rust_machine =
            matches!(source, Machine(dir) if !dir.join("root/recipe/archives").is_file());
        if !rust_machine && !matches!(stage, "tinycc" | "tools" | "gcc4" | "gcc" | "builder") {
            return Err(Error::other(
                "this stage requires --machine with the Rust build tools",
            ));
        }
        if rust_machine && matches!(stage, "tools" | "builder")
            || matches!(source, Gcc(_)) && stage != "builder"
            || matches!(source, TinyCc(_)) && stage == "tinycc"
        {
            return Err(Error::other("incompatible bootstrap inputs and stage"));
        }
        let inputs = if matches!(source, Gcc(_)) {
            "kernel"
        } else {
            stage
        };
        let Some(out) = out else {
            if matches!(source, Hex0 | Machine(_)) {
                sources(cache, offline, None)?;
            }
            if !rust_machine {
                builder::inputs(cache, offline, inputs, None)?;
            }
            println!("Verified bootstrap inputs through {stage}.");
            return Ok(());
        };
        if out.try_exists()? || out.is_symlink() {
            return Err(Error::other("bootstrap destination already exists"));
        }
        fs::create_dir_all(parent(out))?;
        let work = tempfile::tempdir_in(parent(out))?;
        let tree = Tree(work.path());
        if let Gcc(input) | TinyCc(input) = source
            && work
                .path()
                .canonicalize()?
                .starts_with(input.canonicalize()?)
        {
            return Err(Error::other(
                "choose a destination outside the input directory",
            ));
        }
        if let TinyCc(dir) = source {
            builder::Input::Seed.copy_tree(&dir.join("usr"), &work.path().join("out/usr"))?;
            tree.verify_output()?;
            tree.test()?;
        }
        if !rust_machine {
            builder::inputs(
                cache,
                offline || matches!(source, Machine(_)),
                inputs,
                Some(work.path()),
            )?;
        }
        match source {
            Hex0 => {
                tree.seed(cache, offline)?;
                tree.verify_output()?;
                tree.test()?;
            }
            TinyCc(_) => {}
            Gcc(dir) => tree.resume(dir)?,
            Machine(dir) => {
                if rust_machine {
                    tree.rebuild(dir, cache, stage)?;
                } else {
                    tree.rebuild(dir, &dir.join("root/sources"), "tinycc")?;
                }
                tree.verify_output()?;
            }
        }
        let result = if rust_machine || stage == "tinycc" {
            work.path().join("out")
        } else {
            if !matches!(source, Gcc(_)) {
                tree.builder(stage)?;
            }
            work.path().join("machine")
        };
        if stage == "builder" {
            eprintln!("Checking the compiler-free machine from hex0");
            let check = tempfile::tempdir_in(work.path())?;
            let probe = Tree(check.path());
            probe.rebuild(&result, &result.join("root/sources"), "tinycc")?;
            probe.verify_output()?;
        }
        renameat_with(CWD, result, CWD, out, RenameFlags::NOREPLACE)?;
        println!(
            "Verified all 234 TinyCC and musl seed files. Published {stage} in {}",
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
