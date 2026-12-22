//! Project-first commands. A plan never opens the store or executes build scripts.
use crate::{Cache, Request, Settings, dev, read_plan};
use clap::Subcommand;
use lithra::{Dev, Plan};
use std::{
    env,
    ffi::OsString,
    fs,
    io::{self, Error, Write},
    path::{Path, PathBuf},
};

#[derive(Subcommand)]
pub enum Action {
    /// Start a native project alongside existing configuration without overwriting it.
    Init {
        #[arg(short, long, default_value = "dev.mr")]
        file: PathBuf,
    },
    /// Search native and system packages side by side, without downloading anything.
    Search { term: String },
    /// Inspect project and source build prerequisites without downloading anything.
    Doctor {
        #[arg(long, default_value = ".lithra")]
        store: PathBuf,
        /// Read and verify the full SDK instead of just inspecting its metadata.
        #[arg(long)]
        verify: bool,
    },
    /// Add tools to the literal packages list in dev.mr after validating the whole project.
    Add {
        /// Preview the change without writing any files.
        #[arg(long)]
        dry_run: bool,
        #[arg(required = true)]
        packages: Vec<String>,
        #[arg(short, long, default_value = "dev.mr")]
        file: PathBuf,
        #[arg(long)]
        recipes: Option<PathBuf>,
    },
    /// Enter the project's shell, or temporarily select tools without creating a project.
    Shell {
        packages: Vec<String>,
        #[arg(long)]
        recipes: Option<PathBuf>,
        #[command(flatten)]
        cache: Cache,
        /// Run one command instead of starting the shell.
        #[arg(last = true)]
        command: Vec<OsString>,
    },
    /// Explain a dependency in dev.mr or a named package.
    Why {
        package: String,
        #[arg(long)]
        root: Option<String>,
        #[arg(long)]
        recipes: Option<PathBuf>,
    },
    /// Build tools without switching the active installation.
    Build {
        package: Option<String>,
        /// Compile every native package in a fresh store, ignoring prebuilt binaries.
        #[arg(long)]
        from_source: bool,
        #[command(flatten)]
        settings: Settings,
        #[command(flatten)]
        cache: Cache,
    },
}

// Forward to the original parser, including its help, flag validation and exit codes.
pub fn arguments() -> Vec<OsString> {
    let mut args = env::args_os().collect::<Vec<_>>();
    let Some(command) = args.get(1).and_then(|s| s.to_str()) else {
        return args;
    };
    let route = match command {
        "update" => &["os", "lock"][..],
        "fork" | "preview" | "discard" | "merge" | "switch" | "bindings" => {
            args.insert(1, "os".into());
            return args;
        }
        _ => return args,
    };
    args.splice(1..2, route.iter().map(OsString::from));
    args
}

fn resolve(package: Option<String>, settings: Settings) -> Result<Plan, String> {
    if let Some(package) = package {
        return Request { package, settings }.resolve();
    }
    if settings.options.is_some() || !settings.set.is_empty() {
        return Err("specify a package before --options or --set".into());
    }
    Dev::read(Path::new("dev.mr"))?.plan(settings.recipes.as_deref())
}

pub fn plan(
    package: Option<String>,
    settings: Settings,
    tree: bool,
    json: bool,
    against: Option<&Path>,
    store: &Path,
) -> Result<(), String> {
    let project = package.is_none();
    let plan = resolve(package, settings)?;
    if let Some(old) = against {
        println!("{}", read_plan(old)?.impact(&plan)?);
    } else if tree || (project && !json) {
        println!("{}", plan.tree());
        if project {
            println!(
                "\n{}",
                plan.source_summary(store).map_err(|e| e.to_string())?
            );
            println!("No tools downloaded or built. Run lithra shell to enter this project.");
        }
    } else {
        println!(
            "{}",
            serde_json::to_string_pretty(&plan).map_err(|e| e.to_string())?
        );
    }
    Ok(())
}

impl Action {
    pub fn run(self) -> Result<(), String> {
        match self {
            Self::Init { file } => {
                dev::init(&file).map_err(|e| format!("{}: {e}", file.display()))?;
            }
            Self::Search { term } => println!("{}", lithra::search(&term)?),
            Self::Doctor { store, verify } => doctor(&store, verify)?,

            Self::Add {
                dry_run,
                packages,
                file,
                recipes,
            } => {
                add(&file, packages, recipes.as_deref(), dry_run)
                    .map_err(|e| format!("{}: {e}", file.display()))?;
            }
            Self::Shell {
                packages,
                recipes,
                cache,
                command,
            } => {
                let dev = if packages.is_empty() {
                    Dev::read(Path::new("dev.mr"))?
                } else {
                    Dev::tools(packages)
                };
                let plan = dev.plan(recipes.as_deref())?;
                let out = cache.open()?.realize(&plan).map_err(|e| e.to_string())?;
                dev::launch(out, &command).map_err(|e| e.to_string())?;
            }
            Self::Why {
                package,
                root,
                recipes,
            } => {
                let plan = resolve(
                    root,
                    Settings {
                        recipes,
                        ..Settings::default()
                    },
                )?;
                println!("{}", plan.why(&package)?);
            }
            Self::Build {
                package,
                from_source,
                settings,
                cache,
            } => {
                let plan = resolve(package, settings)?;
                let store = cache.open()?;
                let out = if from_source {
                    store.realize_from_source(&plan)
                } else {
                    store.realize(&plan)
                }
                .map_err(|e| e.to_string())?;
                println!("{}", out.display());
            }
        }
        Ok(())
    }
}

fn doctor(store: &Path, verify: bool) -> Result<(), String> {
    println!(
        "{}  {}-{}",
        lithra::version_line(),
        env::consts::ARCH,
        env::consts::OS
    );
    let project = Path::new("dev.mr");
    if project.try_exists().map_err(|e| e.to_string())? {
        let plan = Dev::read(project)?.plan(None)?;
        println!(
            "dev.mr resolved. {}",
            plan.source_summary(store).map_err(|e| e.to_string())?
        );
    } else {
        println!("No dev.mr here. Start with lithra init or run lithra shell PACKAGE.");
    }
    let status = lithra::Store::open(store, true)
        .and_then(|store| store.cache_status())
        .map_err(|e| e.to_string())?;
    println!(
        "{} trusted cache(s). Automatic SDK downloads: {}.",
        status.caches.len(),
        if status.auto_fetch_sdk {
            "enabled"
        } else {
            "disabled"
        }
    );
    if let Some(dir) = status.sdk_path {
        println!("Native SDK: {}", dir.display());
        if verify {
            let actual = lithra::Store::sdk_id(&dir.join("root")).map_err(|e| e.to_string())?;
            if status.sdk_id.as_deref() != Some(&actual) {
                return Err("native SDK differs from its recorded digest".into());
            }
            println!("Verified {actual}");
        } else {
            println!("To verify all SDK files run lithra doctor --verify.");
        }
    } else if verify {
        return Err(
            "no local SDK to verify. Use lithra cache status to inspect the configuration".into(),
        );
    } else if status.mode == "host-tools" {
        println!("Host tools explicitly selected. Builds depend on the host environment.");
    } else if status.mode == "prebuilt-sdk-id" {
        println!("Using prebuilt packages. A cache miss requires the matching SDK.");
    } else {
        return Err("no usable native SDK or offline cache identity. Check LITHRA_SDK or use lithra cache add with a trusted public key.\nhttps://github.com/niklas-heer/lithra#prepare-the-native-sdk".into());
    }
    Ok(())
}

fn add(
    file: &Path,
    packages: Vec<String>,
    recipes: Option<&Path>,
    dry_run: bool,
) -> io::Result<()> {
    let meta = fs::symlink_metadata(file)?;
    if !meta.is_file() || (!dry_run && meta.permissions().readonly()) {
        return Err(Error::other("expected a writable regular project file"));
    }
    let source = fs::read_to_string(file)?;
    let dev = Dev::parse(source.clone()).map_err(Error::other)?;
    let before = dev.plan(recipes).map_err(Error::other)?;
    let mut names = dev.packages().to_vec();
    for package in packages {
        if !names.contains(&package) {
            names.push(package);
        }
    }
    if names == dev.packages() {
        println!("All requested packages are already selected.");
        return Ok(());
    }
    let updated = replace_list(&source, dev.packages(), &names)?;
    let candidate = Dev::parse(updated.clone()).map_err(Error::other)?;
    if candidate.packages() != names
        || !dev.tasks().eq(candidate.tasks())
        || dev
            .tasks()
            .any(|task| dev.task(task) != candidate.task(task))
    {
        return Err(Error::other("edit would change other project settings"));
    }
    let after = candidate.plan(recipes).map_err(Error::other)?;
    let impact = before.impact(&after).map_err(Error::other)?;
    if dry_run {
        println!("{impact}");
        return Ok(());
    }
    let mut temp =
        tempfile::NamedTempFile::new_in(file.parent().unwrap_or_else(|| Path::new(".")))?;
    temp.write_all(updated.as_bytes())?;
    temp.as_file().set_permissions(meta.permissions())?;
    if fs::read_to_string(file)? != source {
        return Err(Error::other("file changed while editing, please retry"));
    }
    temp.persist(file)?;
    println!("{impact}");
    Ok(())
}

// Decline computed lists or lists containing comments rather than dropping user code.
fn replace_list(source: &str, old: &[String], names: &[String]) -> io::Result<String> {
    let manual =
        || Error::other("edit packages manually. Expected one literal packages: [ ... ] list");
    let (left, tail) = source.split_once("packages:").ok_or_else(manual)?;
    let list = tail.trim_start();
    let (items, right) = list
        .strip_prefix('[')
        .and_then(|s| s.split_once(']'))
        .ok_or_else(manual)?;
    let literal = format!("[{}]", items.trim_end().trim_end_matches(','));
    if right.contains("packages:")
        || serde_json::from_str::<Vec<String>>(&literal)
            .ok()
            .as_deref()
            != Some(old)
    {
        return Err(manual());
    }
    let values = names
        .iter()
        .map(|name| format!("{name:?}"))
        .collect::<Vec<_>>()
        .join(", ");
    Ok(format!("{left}packages: [{values}]{right}"))
}
