//! One static executable can run a guest and reproduce itself inside that guest.
mod image;
use super::Cache;
use clap::{Args, Parser, Subcommand};
pub use image::load;
use image::{Image, publish};
use lithra::{
    Plan,
    capsule::{self, MAX_SOURCE, Machine},
};
use std::{
    fs::{self, File},
    io::{self, Error, Read, Write},
    path::{Path, PathBuf},
    process::Command,
};

const STANDALONE: bool = cfg!(all(
    target_env = "musl",
    target_arch = "x86_64",
    target_os = "linux",
    target_feature = "crt-static"
));
const EMBER: &str = include_str!("../examples/ember.mr");
const NOVA: &str = include_str!("../examples/nova.mr");

#[derive(Args)]
pub struct Pack {
    #[command(flatten)]
    cache: Cache,
    /// Morrow machine recipe. Defaults to Ember.
    #[arg(long, short = 'f')]
    recipe: Option<PathBuf>,
    #[arg(long, short = 'o')]
    output: PathBuf,
}

fn read_recipe(path: &Path) -> io::Result<(String, Machine)> {
    let mut source = String::new();
    File::open(path)?
        .take(
            u64::try_from(MAX_SOURCE)
                .map_err(Error::other)?
                .saturating_add(1),
        )
        .read_to_string(&mut source)?;
    let machine = Machine::parse(&source)?;
    Ok((source, machine))
}

fn available(path: &Path) -> io::Result<()> {
    if path.try_exists()? {
        return Err(Error::other(format!("{} already exists", path.display())));
    }
    Ok(())
}

impl Pack {
    pub fn run(self) -> io::Result<()> {
        if !STANDALONE {
            return Err(Error::other(
                "pack requires the static x86-64 Linux CLI (mise run build-static)",
            ));
        }
        available(&self.output)?;
        let recipe = self.recipe.as_deref().map(read_recipe).transpose()?;
        let plan = Plan::resolve("forge", None, None).map_err(Error::other)?;
        let store = self.cache.open().map_err(Error::other)?;
        let out = store.realize(&plan)?;
        let runtime = out.join("runtime");
        let bytes = Image {
            runner: &fs::read("/proc/self/exe")?,
            kernel: &fs::read(out.join("boot/vmlinuz"))?,
            root: &capsule::base(&runtime)?,
            compiler: &fs::read(runtime.join("usr/bin/tcc"))?,
            source: recipe.as_ref().map_or(EMBER, |(s, _)| s.as_str()),
        }
        .encode()?;
        publish(&self.output, &bytes)
    }
}

/// Boot an editable Linux machine. With no arguments, open its serial shell.
#[derive(Parser)]
struct MachineCli {
    #[command(subcommand)]
    command: Option<Action>,
}

#[derive(Subcommand)]
enum Action {
    /// Print the embedded Morrow recipe without booting.
    Source,
    /// Boot, rebuild the compiler, reproduce this file and run the startup app.
    Check,
    /// Switch between Ember and Nova and prove the round trip.
    Demo {
        #[arg(short = 'o', long)]
        output: PathBuf,
    },
    /// Edit machine.mr inside the guest, then run save to boot the new machine.
    Fork {
        /// Supply a replacement recipe instead of opening the editor shell.
        #[arg(long, short = 'f')]
        recipe: Option<PathBuf>,
        #[arg(short = 'o', long)]
        output: PathBuf,
    },
    #[command(hide = true)]
    Prepare { recipe: PathBuf, dir: PathBuf },
}

pub fn run(bytes: &[u8]) -> io::Result<()> {
    let cli = MachineCli::parse();
    let image = Image::decode(bytes)?;
    match cli.command {
        Some(Action::Source) => io::stdout().write_all(image.source.as_bytes()),
        Some(Action::Prepare { recipe, dir }) => {
            let (source, machine) = read_recipe(&recipe)?;
            if fs::read("/etc/runtime.b3")?
                != blake3::hash(&fs::read("/usr/lib/tcc/libtcc1.a")?).as_bytes()
            {
                return Err(Error::other("rebuilt compiler runtime differs"));
            }
            machine.write(&dir)?;
            let child = Image {
                source: &source,
                compiler: &fs::read("/usr/bin/tcc")?,
                ..image
            }
            .encode()?;
            fs::write(dir.join("image"), &child)?;
            fs::write(
                dir.join("report"),
                format!("{}\n{source}", blake3::hash(&child)),
            )
        }
        Some(Action::Demo { output }) => {
            let other = if image.source == NOVA { EMBER } else { NOVA };
            fork(bytes, &image, &output, Some(other))
        }
        Some(Action::Fork { recipe, output }) => {
            let next = recipe.as_deref().map(read_recipe).transpose()?;
            fork(
                bytes,
                &image,
                &output,
                next.as_ref().map(|(s, _)| s.as_str()),
            )
        }
        action => boot(bytes, &image, action.is_some(), None, None),
    }
}

fn fork(bytes: &[u8], image: &Image<'_>, output: &Path, next: Option<&str>) -> io::Result<()> {
    available(output)?;
    println!("[1/2] Building the next machine in RAM");
    let child = generation(bytes, image, next)?;
    println!("[2/2] Cold booting the child and rebuilding the parent");
    let parent = generation(&child, &Image::decode(&child)?, Some(image.source))?;
    if parent != bytes {
        return Err(Error::other("round trip changed the parent executable"));
    }
    println!(
        "Round trip verified. The child reproduced all {} bytes of its parent.",
        bytes.len()
    );
    publish(output, &child)
}

fn workspace() -> io::Result<tempfile::TempDir> {
    tempfile::tempdir_in("/dev/shm").or_else(|_| tempfile::tempdir())
}

fn generation(bytes: &[u8], image: &Image<'_>, next: Option<&str>) -> io::Result<Vec<u8>> {
    let dir = workspace()?;
    let reply = dir.path().join("reply");
    boot(bytes, image, next.is_some(), next, Some(&reply))?;
    let mut report = String::new();
    File::open(reply)?
        .take(
            u64::try_from(MAX_SOURCE)
                .map_err(Error::other)?
                .saturating_add(66),
        )
        .read_to_string(&mut report)?;
    from_report(image, next, &report)
}

// Accept only a bounded recipe and a digest. The host supplies all executable sections.
fn from_report(image: &Image<'_>, next: Option<&str>, report: &str) -> io::Result<Vec<u8>> {
    let (digest, source) = report
        .split_once('\n')
        .ok_or_else(|| Error::other("guest exited without saving a machine"))?;
    if next.is_some_and(|expected| expected != source) {
        return Err(Error::other("unexpected recipe from guest"));
    }
    Machine::parse(source)?;
    let child = Image { source, ..*image }.encode()?;
    if blake3::hash(&child).to_hex().as_str() != digest {
        return Err(Error::other(
            "guest and host disagree on the child executable",
        ));
    }
    Ok(child)
}

fn boot(
    bytes: &[u8],
    image: &Image<'_>,
    check: bool,
    next: Option<&str>,
    reply: Option<&Path>,
) -> io::Result<()> {
    let dir = workspace()?;
    let kernel = dir.path().join("vmlinuz");
    let initrd = dir.path().join("initramfs");
    fs::write(&kernel, image.kernel)?;
    let mut file = File::create(&initrd)?;
    file.write_all(image.root)?;
    capsule::append(file, bytes, image.compiler, image.source, next)?;
    let mut vm = Command::new("qemu-system-x86_64");
    vm.args([
        "-machine",
        "accel=kvm:tcg",
        "-smp",
        "2",
        "-m",
        "384",
        "-nic",
        "none",
        "-display",
        "none",
        "-monitor",
        "none",
        "-serial",
        "stdio",
        "-no-reboot",
        "-kernel",
    ])
    .arg(kernel)
    .arg("-initrd")
    .arg(initrd);
    let mut args = String::from("console=ttyS0 quiet panic=-1");
    if check {
        args.push_str(" lithra.check");
    }
    if let Some(path) = reply {
        vm.arg("-serial").arg(format!("file:{}", path.display()));
        args.push_str(" lithra.fork");
    }
    vm.arg("-append").arg(args);
    super::boot::run_vm(&mut vm, check, false)
        .map_err(|e| Error::other(format!("qemu-system-x86_64: {e}")))
}

#[cfg(test)]
mod tests {
    use super::{EMBER, Image, NOVA, from_report, publish};
    use std::fs;

    const fn fixture(source: &str) -> Image<'_> {
        Image {
            runner: b"elf",
            kernel: b"kernel",
            root: b"root",
            compiler: b"tcc",
            source,
        }
    }

    #[test]
    fn child_replaces_the_recipe_without_nesting_the_parent() {
        let parent = fixture(EMBER).encode().unwrap();
        let other = fixture(NOVA).encode().unwrap();
        let report = format!("{}\n{NOVA}", blake3::hash(&other));
        let image = Image::decode(&parent).unwrap();
        let child = from_report(&image, Some(NOVA), &report).unwrap();
        assert_eq!(child, other);
        let back = format!("{}\n{EMBER}", blake3::hash(&parent));
        assert_eq!(
            from_report(&Image::decode(&child).unwrap(), None, &back).unwrap(),
            parent
        );
        assert!(from_report(&image, Some(EMBER), &report).is_err());
        assert!(from_report(&image, None, "").is_err());
        assert!(from_report(&image, None, &format!("{}\n{NOVA}", blake3::hash(&parent))).is_err());
    }

    #[test]
    fn reject_corruption_in_each_section_and_malformed_lengths() {
        let bytes = fixture(EMBER).encode().unwrap();
        for index in [
            0,
            3,
            9,
            13,
            16,
            bytes.len().saturating_sub(49),
            bytes.len().saturating_sub(1),
        ] {
            let mut corrupted = bytes.clone();
            *corrupted.get_mut(index).unwrap() ^= 1;
            assert!(Image::decode(&corrupted).is_err());
        }
        let mut malformed = vec![255; 24];
        malformed.extend_from_slice(blake3::hash(&malformed).as_bytes());
        malformed.extend_from_slice(super::image::MAGIC);
        assert!(Image::decode(&malformed).is_err());
        assert!(Image::decode(super::image::MAGIC).is_err());
    }

    #[test]
    fn publish_never_replaces_an_existing_file_or_link() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("parent");
        let link = dir.path().join("link");
        publish(&file, b"original").unwrap();
        std::os::unix::fs::symlink(&file, &link).unwrap();
        for path in [&file, &link] {
            assert!(publish(path, b"replacement").is_err());
            assert_eq!(fs::read(path).unwrap(), b"original");
        }
        assert!(link.is_symlink());
    }
}
