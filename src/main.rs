//! Command-line entry point for Lithra.

use std::{collections::BTreeMap, path::PathBuf, process::ExitCode};

use clap::{Args, Parser, Subcommand};
use lithra::{Plan, Store};

mod binary_cache;
mod boot;
mod debugging;
mod dev;
mod history;
#[cfg(target_os = "linux")]
mod isolate;
mod machine;
mod migrate;
mod os;
mod package;
mod project;

/// Build and share native tools from typed Morrow recipes.
#[derive(Parser)]
#[command(
    version,
    after_help = "Start a project: lithra init → lithra plan → lithra shell
System shortcuts: fork, preview, discard, merge, switch, update (os lock), bindings.
Use lithra os rollback for system profiles and lithra rollback for native tools."
)]
struct Cli {
    #[command(subcommand)]
    command: Option<Action>,
}

#[derive(Subcommand)]
enum Action {
    #[command(flatten)]
    Project(project::Action),
    /// Translate common Nix development shells without evaluating Nix.
    Migrate(migrate::Migrate),
    /// Create, test and share pinned package recipes.
    Package(package::Package),
    /// Share signed native builds and reuse verified tools.
    Cache(binary_cache::Cache),
    /// Pack a reproducible debugging environment.
    Capture(debugging::Capture),
    /// Inspect a captured environment or explicitly run its tools.
    Open(debugging::Open),
    /// Explain differences between two native build receipts.
    Compare(debugging::Compare),
    /// Develop, test and switch a Morrow Linux system.
    Os(os::Os),
    /// Turn Forge and a Morrow recipe into one bootable Linux executable.
    Pack(machine::Pack),
    /// Boot an isolated Linux guest in QEMU without a disk or network.
    Boot(boot::Boot),
    /// Assemble the offline Lithra development image from a vendored source archive.
    SelfHost {
        #[command(flatten)]
        cache: Cache,
        /// Trusted tar.gz containing Cargo.lock, vendored crates and project sources.
        #[arg(long, required_unless_present = "from", conflicts_with = "from")]
        project: Option<PathBuf>,
        /// Inside the guest, reassemble from its checked inputs directory.
        #[arg(long)]
        from: Option<PathBuf>,
        /// New directory for vmlinuz and initramfs.gz.
        #[arg(short, long)]
        output: PathBuf,
    },
    /// Build a toolchain or bootable Linux builder from hex0 without host tools.
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    Bootstrap(Bootstrap),
    /// Prepare a native SDK from the saved build machine and source-built compilers.
    #[cfg(target_os = "linux")]
    Sdk(PrepareSdk),
    /// Hash a prepared native SDK filesystem, including its compilers and registry sources.
    SdkId { root: PathBuf },
    /// Run native project tools or tasks from dev.mr without activating a profile.
    Dev(dev::Development),
    /// Record every native source, dependency and output hash as JSON.
    Receipt {
        #[command(flatten)]
        request: Request,
        #[command(flatten)]
        cache: Cache,
    },
    /// Check a native build receipt against local files offline.
    Verify {
        receipt: PathBuf,
        #[arg(long, default_value = ".lithra")]
        store: PathBuf,
        /// Run trusted build scripts again in a fresh store using cached sources.
        #[arg(long)]
        rebuild: bool,
    },
    /// List bundled packages and their build methods.
    List,
    /// Inspect dev.mr, or resolve a named package as JSON or a tree.
    Plan {
        /// Package to inspect. Defaults to the current development project.
        package: Option<String>,
        #[command(flatten)]
        settings: Settings,
        /// Explain what would change from a saved JSON plan.
        #[arg(long, conflicts_with_all = ["tree", "json"])]
        against: Option<PathBuf>,
        /// Save a machine-readable plan, including for a dev.mr project.
        #[arg(long, conflicts_with = "tree")]
        json: bool,
        /// Inspect this store for cached source archives.
        #[arg(long, default_value = ".lithra")]
        store: PathBuf,
        /// Show dependency paths and build methods instead of JSON.
        #[arg(long)]
        tree: bool,
    },
    /// Preview recipe and dependency changes offline.
    Diff {
        #[command(flatten)]
        request: Request,
        /// Root options to use as the baseline.
        #[arg(long)]
        from_options: Option<String>,
        /// Baseline recipe directory. Defaults to the same catalog.
        #[arg(long)]
        from_recipes: Option<PathBuf>,
    },
    /// Run a bundled executable without activating an installation.
    Run {
        #[command(flatten)]
        request: Request,
        #[command(flatten)]
        cache: Cache,
        /// Executable and arguments after --.
        #[arg(last = true)]
        command: Vec<std::ffi::OsString>,
    },
    /// Add the verified inputs to a Linux initramfs for offline rebuilds.
    Seed {
        /// Saved JSON plan for the system to rebuild inside the guest.
        plan: PathBuf,
        #[command(flatten)]
        cache: Cache,
        #[arg(short = 'o', long)]
        output: PathBuf,
    },
    /// Build and pack an executable .tar.gz for a compatible host.
    Export {
        /// Pack the static CLI, verified source system and its pinned offline cache.
        #[arg(long)]
        with_inputs: bool,
        #[command(flatten)]
        request: Request,
        #[command(flatten)]
        cache: Cache,
        #[arg(short = 'o', long)]
        output: PathBuf,
    },
    /// Build and activate a local installation.
    Install {
        #[command(flatten)]
        request: Request,
        #[command(flatten)]
        target: Target,
    },
    /// Install a saved JSON plan without evaluating recipes.
    Restore {
        plan: PathBuf,
        #[command(flatten)]
        target: Target,
    },
    /// List verified generations of a result link.
    History(Target),
    /// Compare saved plans by generation number.
    Changes {
        #[command(flatten)]
        changes: history::Generations,
        #[command(flatten)]
        target: Target,
    },
    /// Switch to the previous or a numbered verified installation.
    Rollback {
        #[arg(long)]
        to: Option<usize>,
        #[command(flatten)]
        target: Target,
    },
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[derive(Args)]
struct Bootstrap {
    /// Directory containing the pinned source archives.
    #[arg(long, default_value = "scratch/compiler-sources")]
    cache: PathBuf,
    /// Use only cached sources. A saved machine always runs offline.
    #[arg(long)]
    offline: bool,
    /// Use a saved build machine's offline recipe instead of the standalone seed.
    #[arg(long, conflicts_with = "fetch_only")]
    machine: Option<PathBuf>,
    /// Start from an existing, verified `TinyCC` and musl installation.
    #[arg(long, conflicts_with = "machine", requires = "through")]
    from_tinycc: Option<PathBuf>,
    /// Resume the builder stage from a trusted --through gcc output.
    #[arg(long, conflicts_with_all = ["machine", "from_tinycc"], requires = "through")]
    from_gcc: Option<PathBuf>,
    /// Trusted Lithra source directory to include in a new Rust builder.
    #[arg(long, requires = "through", conflicts_with = "fetch_only")]
    project: Option<PathBuf>,
    /// Last stage to build. Rust compiler stages need a saved Rust builder.
    #[arg(
        long,
        value_parser = ["tinycc", "tools", "gcc4", "gcc", "builder", "rust-builder", "mrustc", "rust-std", "rustc", "rust", "lithra"]
    )]
    through: Option<String>,
    /// Only fetch and verify sources for the selected stages.
    #[arg(long, conflicts_with = "output")]
    fetch_only: bool,
    /// New directory for the toolchain or machine.
    #[arg(short, long, required_unless_present = "fetch_only")]
    output: Option<PathBuf>,
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
impl Bootstrap {
    fn run(&self) -> std::io::Result<()> {
        use lithra::BootstrapSource;
        let source = self
            .machine
            .as_deref()
            .map(BootstrapSource::Machine)
            .or_else(|| self.from_tinycc.as_deref().map(BootstrapSource::TinyCc))
            .or_else(|| self.from_gcc.as_deref().map(BootstrapSource::Gcc))
            .unwrap_or(BootstrapSource::Hex0);
        if self.through.as_deref() == Some("rust-builder") {
            return Store::rust_builder(
                &self.cache,
                self.offline,
                self.output.as_deref(),
                source,
                self.project.as_deref(),
            );
        }
        if self.project.is_some() {
            return Err(std::io::Error::other(
                "--project needs --through rust-builder",
            ));
        }
        Store::bootstrap_from(
            &self.cache,
            self.offline,
            self.output.as_deref(),
            source,
            self.through.as_deref().unwrap_or("tinycc"),
        )
    }
}

#[cfg(target_os = "linux")]
#[derive(Args)]
struct PrepareSdk {
    /// Saved build machine containing root/.
    machine: PathBuf,
    /// Bootstrap output containing modern/ and rust/.
    #[arg(long, required_unless_present = "fetch_only")]
    from_rustc: Option<PathBuf>,
    /// New SDK directory.
    #[arg(short, long, required_unless_present = "fetch_only")]
    output: Option<PathBuf>,
    #[arg(long, default_value = "scratch/native-sources")]
    cache: PathBuf,
    /// Only fetch and verify the source archives.
    #[arg(long, conflicts_with_all = ["from_rustc", "output"])]
    fetch_only: bool,
    /// Use the source cache without network access.
    #[arg(long)]
    offline: bool,
}

#[cfg(target_os = "linux")]
impl PrepareSdk {
    fn run(&self) -> std::io::Result<()> {
        let target = self.from_rustc.as_deref().zip(self.output.as_deref());
        Store::prepare_sdk(&self.machine, &self.cache, self.offline, target)
    }
}

#[derive(Args)]
struct Cache {
    /// Local build store.
    #[arg(long, default_value = ".lithra")]
    store: PathBuf,
    /// Use cached archives and offline Cargo and Go builds.
    #[arg(long)]
    offline: bool,
}

impl Cache {
    fn receipt(&self, plan: Plan) -> Result<(), String> {
        let receipt = self
            .open()?
            .receipt(plan, None)
            .map_err(|e| e.to_string())?;
        println!(
            "{}",
            serde_json::to_string_pretty(&receipt).map_err(|e| e.to_string())?
        );
        Ok(())
    }

    fn open(&self) -> Result<Store, String> {
        Store::open(&self.store, self.offline).map_err(|e| e.to_string())
    }
}

#[derive(Args)]
struct Target {
    #[command(flatten)]
    cache: Cache,
    /// Name of the local result link.
    #[arg(short = 'o', long, default_value = "result")]
    out_link: PathBuf,
}

impl Target {
    fn rollback_to(&self, n: usize) -> Result<(), String> {
        let path = self
            .cache
            .open()?
            .rollback_to(&self.out_link, n)
            .map_err(|e| e.to_string())?;
        println!("{} -> {}", self.out_link.display(), path.display());
        Ok(())
    }

    fn activate(&self, plan: Option<&Plan>) -> Result<(), String> {
        let store = self.cache.open()?;
        let path = plan
            .map_or_else(
                || store.rollback(&self.out_link),
                |p| store.install(p, &self.out_link),
            )
            .map_err(|e| e.to_string())?;
        println!("{} -> {}", self.out_link.display(), path.display());
        Ok(())
    }
}

#[derive(Args)]
struct Request {
    /// Root package name.
    package: String,
    #[command(flatten)]
    settings: Settings,
}

#[derive(Args, Default)]
struct Settings {
    /// Replace the bundled recipes with a directory of NAME.mr files.
    #[arg(long)]
    recipes: Option<PathBuf>,
    /// JSON object of typed root recipe settings.
    #[arg(long)]
    options: Option<String>,
    /// Set a typed option on any package, e.g. --set jq.regex=false.
    #[arg(long, value_name = "PACKAGE.KEY=JSON")]
    set: Vec<String>,
}

impl Request {
    fn print_diff(
        &self,
        options: Option<&str>,
        recipes: Option<&std::path::Path>,
    ) -> Result<(), String> {
        let before = Plan::resolve(
            &self.package,
            recipes.or(self.settings.recipes.as_deref()),
            options,
        )?;
        println!("{}", before.diff(&self.resolve()?));
        Ok(())
    }

    fn run_command(&self, cache: &Cache, command: &[std::ffi::OsString]) -> Result<(), String> {
        let plan = self.resolve()?;
        if command
            .first()
            .is_none_or(|arg| arg.as_encoded_bytes().starts_with(b"-"))
        {
            let mut args = vec![plan.executable()?.into()];
            args.extend_from_slice(command);
            return run_program(&plan, cache, &args);
        }
        run_program(&plan, cache, command)
    }

    fn resolve(&self) -> Result<Plan, String> {
        let mut edits = BTreeMap::<&str, serde_json::Map<String, serde_json::Value>>::new();
        for edit in &self.settings.set {
            let (path, value) = edit
                .split_once('=')
                .ok_or("expected --set PACKAGE.KEY=JSON")?;
            let (name, key) = path
                .split_once('.')
                .filter(|(p, k)| !p.is_empty() && !k.is_empty())
                .ok_or("expected --set PACKAGE.KEY=JSON")?;
            let value = serde_json::from_str(value).map_err(|e| format!("{path}: {e}"))?;
            if edits
                .entry(name)
                .or_default()
                .insert(key.into(), value)
                .is_some()
            {
                return Err(format!("duplicate --set for {path}"));
            }
        }
        let mut settings: BTreeMap<_, _> = edits
            .into_iter()
            .map(|(name, map)| (name, serde_json::Value::Object(map).to_string()))
            .collect();
        if let Some(options) = &self.settings.options
            && settings.insert(&self.package, options.clone()).is_some()
        {
            return Err("use either --options or --set for the root package".into());
        }
        Plan::resolve_with(&self.package, self.settings.recipes.as_deref(), &settings)
    }
}

fn read_plan(path: &std::path::Path) -> Result<Plan, String> {
    let json = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    serde_json::from_slice(&json).map_err(|e| e.to_string())
}

fn run_program(plan: &Plan, cache: &Cache, command: &[std::ffi::OsString]) -> Result<(), String> {
    use std::{env, os::unix::process::CommandExt, process::Command};
    let (program, args) = command.split_first().ok_or("missing executable")?;
    if std::path::Path::new(program).file_name() != Some(program.as_os_str()) {
        return Err("expected a bundled executable name".into());
    }
    let out = cache.open()?.realize(plan).map_err(|e| e.to_string())?;
    let mut cmd = if plan.is_forge() {
        let mut shell = lithra::isolate_command();
        shell
            .args([
                "--die-with-parent",
                "--new-session",
                "--unshare-all",
                "--clearenv",
                "--setenv",
                "PATH",
                "/usr/bin:/bin",
                "--setenv",
                "HOME",
                "/tmp",
                "--ro-bind",
            ])
            .arg(out.join("runtime"))
            .arg("/")
            .args([
                "--dev",
                "/dev",
                "--proc",
                "/proc",
                "--tmpfs",
                "/tmp",
                "--tmpfs",
                "/bin",
                "--ro-bind",
            ])
            .arg(out.join("runtime/bin/busybox"))
            .args([
                "/bin/busybox",
                "--chdir",
                "/tmp",
                "/bin/busybox",
                "sh",
                "-c",
                r#"/bin/busybox --install -s /bin && exec "$@""#,
                "lithra",
            ])
            .arg(program);
        shell
    } else if plan.is_linux_image() {
        if !cfg!(all(target_os = "linux", target_arch = "x86_64")) {
            return Err("running guest tools directly requires x86-64 Linux".into());
        }
        let root = out.join("runtime");
        if program == "busybox" {
            Command::new(root.join("bin/busybox"))
        } else {
            let path = root.join("usr/bin").join(program);
            if !path.is_file() {
                return Err(format!("missing guest tool {}", program.display()));
            }
            Command::new(path)
        }
    } else {
        let bin = out.join("bin");
        let path = env::join_paths(
            std::iter::once(bin.clone())
                .chain(env::var_os("PATH").iter().flat_map(env::split_paths)),
        )
        .map_err(|e| e.to_string())?;
        let mut cmd = Command::new(bin.join(program));
        cmd.env("PATH", path);
        cmd
    };
    let error = cmd.args(args).env("LITHRA_ROOT", out).exec();
    Err(format!("cannot run {}: {error}", program.display()))
}

fn run(action: Action) -> Result<(), String> {
    match action {
        Action::Project(action) => action.run()?,
        Action::Migrate(args) => migrate::run(args)?,
        Action::Capture(args) => args.run()?,
        Action::Open(args) => args.run()?,
        Action::Compare(args) => args.run()?,
        Action::Cache(args) => binary_cache::run(args)?,
        Action::Package(args) => package::run(args)?,
        Action::Os(os) => os.run().map_err(|e| e.to_string())?,
        Action::Pack(pack) => pack.run().map_err(|e| e.to_string())?,
        Action::Boot(boot) => boot.run()?,
        Action::SelfHost {
            cache,
            project,
            from,
            output,
        } => {
            match (project, from) {
                (Some(archive), None) => cache.open()?.self_host(&archive, &output),
                (None, Some(inputs)) => Store::reassemble(&inputs, &output),
                _ => return Err("supply --project or --from".into()),
            }
            .map_err(|e| e.to_string())?;
        }
        #[cfg(target_os = "linux")]
        Action::Sdk(args) => args.run().map_err(|e| e.to_string())?,
        #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
        Action::Bootstrap(args) => args.run().map_err(|e| e.to_string())?,
        Action::SdkId { root } => println!("{}", Store::sdk_id(&root).map_err(|e| e.to_string())?),
        Action::Dev(args) => args.run().map_err(|e| e.to_string())?,
        Action::Receipt { request, cache } => cache.receipt(request.resolve()?)?,
        Action::Verify {
            receipt,
            store,
            rebuild,
        } => dev::verify(&receipt, &store, rebuild).map_err(|e| e.to_string())?,
        Action::List => println!("{}", lithra::catalog()?),
        Action::Plan {
            package,
            settings,
            tree,
            against,
            json,
            store,
        } => project::plan(package, settings, tree, json, against.as_deref(), &store)?,
        Action::Diff {
            request,
            from_options,
            from_recipes,
        } => request.print_diff(from_options.as_deref(), from_recipes.as_deref())?,
        Action::Run {
            request,
            cache,
            command,
        } => request.run_command(&cache, &command)?,
        Action::Seed {
            plan,
            cache,
            output,
        } => {
            let plan = read_plan(&plan)?;
            cache
                .open()?
                .seed(&plan, &output)
                .map_err(|e| e.to_string())?;
            println!("{}", output.display());
        }
        Action::Export {
            request,
            cache,
            output,
            with_inputs,
        } => {
            let plan = request.resolve()?;
            let store = cache.open()?;
            if with_inputs {
                store.export_offline(&plan, &output)
            } else {
                store.export(&plan, &output)
            }
            .map_err(|e| e.to_string())?;
            println!("{}", output.display());
        }
        Action::Install { request, target } => target.activate(Some(&request.resolve()?))?,
        Action::Restore { plan, target } => {
            target.activate(Some(&read_plan(&plan)?))?;
        }
        Action::History(target) => {
            history::list(&target.cache.open()?, &target.out_link).map_err(|e| e.to_string())?;
        }
        Action::Changes { changes, target } => changes
            .native(&target.cache.open()?, &target.out_link)
            .map_err(|e| e.to_string())?,
        Action::Rollback { target, to: None } => target.activate(None)?,
        Action::Rollback {
            target,
            to: Some(n),
        } => target.rollback_to(n)?,
    }
    Ok(())
}

fn dispatch() -> Result<(), String> {
    if let Some(image) = machine::load().map_err(|e| e.to_string())? {
        return machine::run(&image).map_err(|e| e.to_string());
    }
    let Some(action) = Cli::parse_from(project::arguments()).command else {
        println!("{}", lithra::version_line());
        return Ok(());
    };
    run(action)
}

fn main() -> ExitCode {
    #[cfg(target_os = "linux")]
    if let Some(mode) = std::env::args_os().nth(1)
        && (mode == "isolate" || mode == "__enter")
    {
        return isolate::run(mode == "__enter").unwrap_or_else(|e| {
            eprintln!("lithra isolate: {e}");
            ExitCode::FAILURE
        });
    }
    if let Err(error) = dispatch() {
        eprintln!("lithra: {error}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}
