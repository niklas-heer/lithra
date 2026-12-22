mod boot;
pub mod changes;
#[cfg(feature = "editor")]
mod editor;
mod preview;
mod state;
use super::Cache;
use clap::{Args, Subcommand};
use lithra::os::Project;
use lithra::os::{Lock, System};
use std::{
    fs,
    io::{self, Error, IsTerminal, Write},
    path::PathBuf,
};
use std::{os::unix::process::CommandExt, path::Path, process::Command};

#[derive(Args)]
pub struct Os {
    /// Morrow system definition [default: system.mr].
    #[arg(short = 'f', long, global = true)]
    file: Option<PathBuf>,
    /// Local build store.
    #[arg(long, default_value = ".lithra", global = true)]
    store: PathBuf,
    /// Use cached archives and offline Cargo and Go builds.
    #[arg(long, global = true)]
    offline: bool,
    #[command(subcommand)]
    action: Action,
}
#[derive(Subcommand)]
enum Action {
    /// Write a working example and its editor schema.
    Init,
    /// Evaluate typed settings without opening the store.
    Plan,
    /// Search package names and descriptions, or list every package.
    Search { term: Option<String> },
    /// Pin and download the complete dependency graph.
    #[command(visible_alias = "update")]
    Lock {
        /// Recipe to lock, in place of -f.
        recipe: Option<PathBuf>,
    },
    /// Create or refresh documented package functions in pkgs.mr.
    Bindings,
    /// Explain why a package is in this system.
    Why { package: String },
    /// Copy the recipe, lock and merge base to a new branch.
    Fork { branch: PathBuf },
    /// Compare evaluated settings, services and pinned archives.
    Diff { branch: PathBuf },
    /// Show what a recipe changes, then try it in a disposable guest.
    Preview(preview::Preview),
    /// Combine independent edits in a fresh Morrow file.
    Merge {
        branch: PathBuf,
        /// New recipe [default: merged.mr beside the current recipe].
        #[arg(short = 'o', long)]
        output: Option<PathBuf>,
    },
    /// Delete a fork with its lock and merge base. Saved images stay.
    Discard { recipe: PathBuf },
    /// Start a shell or command in the locked environment.
    Dev {
        #[arg(last = true)]
        command: Vec<std::ffi::OsString>,
    },
    /// Assemble and verify the kernel and initramfs.
    Build,
    /// Create a private ext4 data disk for persistent logins.
    State {
        path: PathBuf,
        #[arg(long, default_value_t = 256, value_parser=clap::value_parser!(u32).range(64..=65536))]
        mib: u32,
    },
    /// Boot in QEMU without changing the boot profile.
    Boot {
        /// Persist homes and authenticate the console using a disk created by os state.
        #[arg(long, conflicts_with_all=["check","vnc"])]
        state: Option<PathBuf>,
        /// Attach the state disk through `NVMe` instead of virtio.
        #[arg(long, requires = "state")]
        nvme: bool,
        /// Expose a desktop guest on one loopback-only VNC port.
        #[arg(long,conflicts_with="check",value_parser=clap::value_parser!(u16).range(1024..))]
        vnc: Option<u16>,
        #[arg(long)]
        profile: Option<PathBuf>,
        #[arg(long)]
        check: bool,
    },
    /// Test the candidate in QEMU, then atomically activate it.
    Switch {
        /// Recipe to activate, in place of -f.
        recipe: Option<PathBuf>,
        #[arg(short = 'o', long, default_value = "current")]
        profile: PathBuf,
    },
    /// List previously selected systems. The active generation has a star.
    History {
        #[arg(short = 'o', long, default_value = "current")]
        profile: PathBuf,
    },
    /// Compare configurations and package pins from saved generations.
    Changes {
        #[arg(short = 'o', long, default_value = "current")]
        profile: PathBuf,
        #[command(flatten)]
        changes: crate::history::Generations,
    },
    /// Print the evaluated system, source pins and boot hashes as JSON.
    Receipt {
        #[arg(short = 'o', long, default_value = "current")]
        profile: PathBuf,
        generation: Option<usize>,
    },
    /// Verify the selected system against a saved receipt.
    Verify {
        receipt: PathBuf,
        #[arg(short = 'o', long, default_value = "current")]
        profile: PathBuf,
        generation: Option<usize>,
        /// Also check every source archive in the local download cache.
        #[arg(long)]
        sources: bool,
    },
    /// Restore the previous or a numbered verified boot profile.
    Rollback {
        #[arg(long)]
        to: Option<usize>,
        #[arg(short = 'o', long, default_value = "current")]
        profile: PathBuf,
    },
    /// Replay the full build in a fresh store without network and compare both files.
    Reproduce,
    /// Write a tested kernel and initramfs to a boot loader directory.
    Install {
        #[arg(long)]
        boot_dir: PathBuf,
    },
    /// Create an Ed25519 cache key pair in new files.
    Keygen {
        #[arg(long)]
        secret: PathBuf,
        #[arg(long)]
        public: PathBuf,
    },
    /// Sign a system image and export it to a shared directory.
    Push {
        directory: PathBuf,
        #[arg(long)]
        secret: PathBuf,
    },
    /// Import the matching signed image from a directory or HTTPS mirror.
    Pull {
        source: String,
        #[arg(long)]
        public: PathBuf,
    },
    /// Run the Morrow language server over stdio.
    #[cfg(feature = "editor")]
    Lsp,
}

const NO_QEMU: &str = "cannot find qemu-system-x86_64. Install QEMU to boot a system, or use lithra os preview --dry-run";

/// Let people name a recipe without its extension.
fn recipe(path: PathBuf) -> PathBuf {
    if path.extension().is_none() && !path.is_file() {
        path.with_extension("mr")
    } else {
        path
    }
}

fn search(term: Option<&str>) -> io::Result<()> {
    let found = lithra::os::search(term.unwrap_or_default())?;
    let describe = term.is_none() || io::stdout().is_terminal();
    for pkg in &found {
        if describe {
            println!("{:<14}{:<12.11}{}", pkg.name, pkg.version, pkg.summary);
        } else {
            println!("{} {}", pkg.name, pkg.version);
        }
    }
    if let Some(term) = term.filter(|_| found.is_empty()) {
        let hint = lithra::os::suggest(term).map_or_else(
            || "Run lithra os search to list all packages.".into(),
            |name| format!("Did you mean {name}?"),
        );
        eprintln!("No package matches {term:?}. {hint}");
    }
    Ok(())
}

impl Os {
    fn init(file: &Path) -> io::Result<()> {
        let schema = file.with_file_name("lithra.mr");
        if file == schema || file.try_exists()? {
            return Err(Error::other("choose a new system file"));
        }
        changes::editor(file)?;
        fs::File::create_new(file)?.write_all(include_bytes!("../examples/studio.mr"))?;
        println!("Created {}. Run lithra os lock next.", file.display());
        Ok(())
    }

    /// The recipe comes from -f or a command's own argument.
    fn select(&mut self) -> io::Result<PathBuf> {
        let named = match &mut self.action {
            Action::Lock { recipe } | Action::Switch { recipe, .. } => recipe.take(),
            Action::Preview(preview) => preview.recipe.take(),
            _ => None,
        };
        match (self.file.take(), named) {
            (Some(_), Some(_)) => Err(Error::other(
                "name the recipe once, either with -f or after the command",
            )),
            (Some(file), None) => Ok(file),
            (None, Some(file)) => Ok(recipe(file)),
            (None, None) => Ok("system.mr".into()),
        }
    }

    pub fn run(mut self) -> io::Result<()> {
        let file = self.select()?;
        let cache = Cache {
            store: self.store,
            offline: self.offline,
        };
        match self.action {
            Action::State { path, mib } => return state::create(&path, mib),
            Action::Keygen { secret, public } => return lithra::os::keygen(&secret, &public),
            Action::Boot {
                check,
                profile: Some(link),
                state,
                nvme,
                vnc,
            } => {
                let (out, sys) = cache.open().map_err(Error::other)?.profile(&link)?;
                return boot(
                    &sys,
                    &out,
                    check,
                    vnc,
                    state.as_deref().map(|path| (path, nvme)),
                );
            }
            Action::History { profile } => {
                return crate::history::list(&cache.open().map_err(Error::other)?, &profile);
            }
            Action::Changes { changes, profile } => {
                return changes.system(&cache.open().map_err(Error::other)?, &profile);
            }
            Action::Receipt {
                profile,
                generation,
            } => {
                let record = cache
                    .open()
                    .map_err(Error::other)?
                    .system_receipt(&profile, generation, false)?;
                println!("{}", serde_json::to_string_pretty(&record)?);
                return Ok(());
            }
            Action::Verify {
                receipt,
                profile,
                generation,
                sources,
            } => {
                return verify_receipt(&cache, &receipt, &profile, generation, sources);
            }
            Action::Rollback { profile, to } => {
                let store = cache.open().map_err(Error::other)?;
                let path = if let Some(n) = to {
                    store.rollback_to(&profile, n)?
                } else {
                    store.rollback(&profile)?
                };
                println!("{} -> {}", profile.display(), path.display());
                return Ok(());
            }
            #[cfg(feature = "editor")]
            Action::Lsp => return editor::run_stdio(),
            Action::Init => return Self::init(&file),
            Action::Search { term } => return search(term.as_deref()),
            // These also help when the recipe does not evaluate.
            Action::Discard { recipe: path } => return changes::discard(&recipe(path)),
            Action::Bindings => return changes::bindings(&file),
            Action::Preview(preview) => return preview.run(&file, &cache),
            _ => {}
        }
        let sys = if matches!(self.action, Action::Plan | Action::Lock { .. }) {
            System::read_known(&file)?
        } else {
            System::read(&file)?
        };
        match self.action {
            Action::Fork { branch } => changes::fork(&file, &sys, &recipe(branch))?,
            Action::Merge { branch, output } => {
                let output = output.unwrap_or_else(|| file.with_file_name("merged.mr"));
                changes::merge(&file, &sys, &recipe(branch), &output)?;
            }
            Action::Diff { branch } => changes::diff(&file, &sys, &recipe(branch))?,
            Action::Plan => println!("{}", serde_json::to_string_pretty(&sys)?),
            Action::Lock { .. } => {
                let lock = cache.open().map_err(Error::other)?.lock_os(&file, &sys)?;
                println!(
                    "{} sources, {} bytes in {}",
                    lock.packages.len(),
                    lock.packages.iter().map(|p| p.bytes).sum::<u64>(),
                    file.with_extension("lock").display()
                );
            }
            Action::Why { package } => println!("{}", Lock::read(&file, &sys)?.why(&package)?),
            action => Self::execute(&file, &cache, action, sys)?,
        }
        Ok(())
    }

    fn execute(file: &Path, cache: &Cache, action: Action, sys: System) -> io::Result<()> {
        let project = Project::open(file, sys)?;
        let store = cache.open().map_err(Error::other)?;
        if let Action::Dev { command } = action {
            let mut cmd = project.dev(
                &store,
                file.canonicalize()?
                    .parent()
                    .ok_or_else(|| Error::other("missing project directory"))?,
            )?;
            drop(store);
            if command.is_empty() {
                cmd.arg("/bin/sh");
            } else {
                cmd.args(command);
            }
            return Err(cmd.exec());
        }
        match action {
            Action::Pull { source, public } => {
                println!("{}", project.pull(&store, &source, &public)?.display());
                return Ok(());
            }
            Action::Push { directory, secret } => {
                project.push(&store, &directory, &secret)?;
                println!("Signed {}", project.key());
                return Ok(());
            }
            Action::Reproduce => {
                project.reproduce(&store)?;
                println!("Kernel and initramfs reproduced byte for byte.");
                return Ok(());
            }
            _ => {}
        }
        let out = project.build(&store)?;
        match action {
            Action::Build => println!("{}", out.display()),
            Action::Boot {
                check,
                vnc,
                state,
                nvme,
                ..
            } => {
                drop(store);
                boot(
                    project.system(),
                    &out,
                    check,
                    vnc,
                    state.as_deref().map(|path| (path, nvme)),
                )?;
            }
            Action::Install { boot_dir } => {
                boot(project.system(), &out, true, None, None)?;
                boot::install(&boot_dir, &out, project.key(), &project.system().hostname)?;
                println!("Installed {} in {}", project.key(), boot_dir.display());
            }
            Action::Switch { profile, .. } => {
                boot(project.system(), &out, true, None, None)?;
                project.activate(&store, &profile)?;
                println!("{} -> {}", profile.display(), out.display());
            }
            _ => return Err(Error::other("unexpected command")),
        }
        Ok(())
    }
}

fn boot(
    sys: &System,
    out: &Path,
    check: bool,
    vnc: Option<u16>,
    state: Option<(&Path, bool)>,
) -> io::Result<()> {
    let mut vm = Command::new("qemu-system-x86_64");
    vm.args([
        "-machine",
        "accel=kvm:tcg",
        "-smp",
        &sys.cpus.to_string(),
        "-m",
        &sys.memory.to_string(),
    ]);
    if vnc.is_some() && (!sys.desktop || sys.network) {
        return Err(Error::other(
            "--vnc requires desktop=true with network=false",
        ));
    }
    if sys.network || vnc.is_some() {
        let nic = vnc.map_or_else(
            || String::from("user,id=net0"),
            |port| {
                eprintln!(
                    "Local VNC on 127.0.0.1:{port}. Other local users can connect until shutdown."
                );
                format!("user,id=net0,restrict=on,hostfwd=tcp:127.0.0.1:{port}-:5900")
            },
        );
        vm.args([
            "-netdev",
            &nic,
            "-device",
            "virtio-net-pci,netdev=net0,romfile=",
        ]);
    } else {
        vm.args(["-nic", "none"]);
    }
    if let Some((path, nvme)) = state {
        // Older profiles open an unauthenticated console and ignore the state flag.
        Lock::read(&out.join("system.json"), sys)?;
        state::attach(&mut vm, path, nvme)?;
    }
    vm.args(["-no-reboot", "-nographic", "-kernel"])
        .arg(out.join("vmlinuz"))
        .arg("-initrd")
        .arg(out.join("initramfs.gz"))
        .arg("-append")
        .arg(if vnc.is_some() {
            "console=ttyS0 quiet panic=-1 lithra.display"
        } else if matches!(state, Some((_, true))) {
            "console=ttyS0 quiet panic=-1 lithra.state lithra.nvme"
        } else if state.is_some() {
            "console=ttyS0 quiet panic=-1 lithra.state"
        } else if check {
            "console=ttyS0 quiet panic=-1 lithra.check"
        } else {
            "console=ttyS0 quiet panic=-1"
        });
    super::boot::run_vm(&mut vm, check, false).map_err(|e| {
        if e.kind() == io::ErrorKind::NotFound {
            Error::other(NO_QEMU)
        } else {
            e
        }
    })
}

fn verify_receipt(
    cache: &Cache,
    receipt: &Path,
    profile: &Path,
    generation: Option<usize>,
    sources: bool,
) -> io::Result<()> {
    let expected: serde_json::Value = serde_json::from_slice(&fs::read(receipt)?)?;
    let record = cache
        .open()
        .map_err(Error::other)?
        .system_receipt(profile, generation, sources)?;
    if record != expected {
        return Err(Error::other("system receipt mismatch"));
    }
    println!("Verified system configuration, source pins and boot files.");
    Ok(())
}
