use crate::Cache;
use clap::Args;
use lithra::{Dev, Receipt};
use std::{
    env,
    ffi::OsString,
    fs,
    io::{self, Error, Write},
    os::unix::process::CommandExt,
    path::{Path, PathBuf},
    process::Command,
};

#[derive(Args)]
#[command(group(clap::ArgGroup::new("mode").args(["init", "plan", "receipt", "locked"])))]
pub struct Development {
    /// Typed project definition.
    #[arg(short, long, default_value = "dev.mr")]
    file: PathBuf,
    /// Create a sample project without downloading anything.
    #[arg(long, conflicts_with_all = ["command", "task"])]
    init: bool,
    /// Preview the resolved tools and available tasks.
    #[arg(long, conflicts_with_all = ["command", "task"])]
    plan: bool,
    /// Write a receipt to stdout after verifying every source and output.
    #[arg(long, conflicts_with_all = ["command", "task"])]
    receipt: bool,
    /// Require a matching receipt and cached packages before execution.
    #[arg(long)]
    locked: Option<PathBuf>,
    /// Run a named task. Arguments after -- are appended.
    #[arg(short, long)]
    task: Option<String>,
    /// Replace the built-in catalog with local recipes.
    #[arg(long)]
    recipes: Option<PathBuf>,
    #[command(flatten)]
    cache: Cache,
    /// Command and arguments after --. Defaults to an interactive shell.
    #[arg(last = true)]
    command: Vec<OsString>,
}

fn read_receipt(path: &Path) -> io::Result<Receipt> {
    Ok(serde_json::from_slice(&fs::read(path)?)?)
}

pub fn init(file: &Path) -> io::Result<()> {
    fs::File::create_new(file)?.write_all(include_bytes!("../examples/dev.mr"))?;
    println!("Created {}.", file.display());
    if file == Path::new("dev.mr") {
        println!("  lithra plan             Inspect packages without downloading anything");
        println!("  lithra why oniguruma    Trace a dependency");
        println!("  lithra doctor           Check the local build setup");
    } else {
        println!(
            "Run lithra dev --plan -f {} to inspect the project.",
            file.display()
        );
    }
    Ok(())
}

impl Development {
    pub fn run(self) -> io::Result<()> {
        if self.init {
            return init(&self.file);
        }
        let dev = Dev::read(&self.file).map_err(Error::other)?;
        let plan = dev.plan(self.recipes.as_deref()).map_err(Error::other)?;
        if self.plan {
            println!("{}", plan.tree());
            for name in dev.tasks() {
                println!("  task  {name}");
            }
            return Ok(());
        }
        let mut args = Vec::new();
        if let Some(task) = self.task {
            args.extend(
                dev.task(&task)
                    .map_err(Error::other)?
                    .iter()
                    .map(OsString::from),
            );
        }
        args.extend(self.command);
        let store = self.cache.open().map_err(Error::other)?;
        if self.receipt {
            println!(
                "{}",
                serde_json::to_string_pretty(&store.receipt(plan, Some(dev))?)?
            );
            return Ok(());
        }
        let out = if let Some(lock) = self.locked {
            read_receipt(&lock)?.verify_dev(&store, &dev, &plan)?
        } else {
            store.realize(&plan)?
        };
        drop(store);
        launch(out, &args)
    }
}

pub fn launch(out: PathBuf, args: &[OsString]) -> io::Result<()> {
    let path = env::join_paths(
        std::iter::once(out.join("bin"))
            .chain(env::var_os("PATH").iter().flat_map(env::split_paths)),
    )
    .map_err(Error::other)?;
    let mut cmd = if let Some((program, rest)) = args.split_first() {
        let mut cmd = Command::new(program);
        cmd.args(rest);
        cmd
    } else {
        Command::new("/bin/sh")
    };
    Err(cmd.env("PATH", path).env("LITHRA_ROOT", out).exec())
}

pub fn verify(receipt: &Path, store: &Path, rebuild: bool) -> io::Result<()> {
    let record = read_receipt(receipt)?;
    let cache = lithra::Store::open(store, true)?;
    record.verify(&cache, rebuild)?;
    if rebuild {
        println!("Rebuilt all native outputs byte for byte.");
    } else {
        println!("Verified all cached native sources and outputs.");
    }
    Ok(())
}
