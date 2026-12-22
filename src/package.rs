//! Author recipes, test them, and share them through a directory registry.
mod recipe;
mod registry;
mod source;

use crate::Cache;
use clap::{Args, Subcommand};
use lithra::{Plan, Receipt};
use recipe::{Kind, Root, Snapshot, Spec};
use registry::Registry;
use source::{Archive, Origin};
use std::{
    env,
    ffi::OsString,
    fs,
    os::unix::fs::PermissionsExt as _,
    path::{Path, PathBuf},
    process::Command,
};

#[derive(Args)]
pub struct Package {
    #[command(subcommand)]
    action: Action,
}

#[derive(Subcommand)]
enum Action {
    /// Pin a source archive and write a recipe for it.
    Init(Init),
    /// Build a recipe, check its output and optionally run one of its programs.
    Test(Check),
    /// Test a recipe and add it to a local registry directory.
    Publish(Publish),
    /// Check a registry's recipes and list the matching packages.
    Search(Search),
    /// Move a recipe to another release and pin the new archive.
    Update(Update),
}

/// Directory containing the NAME.mr files being edited.
#[derive(Args)]
struct Workspace {
    /// Directory containing the NAME.mr files you edit.
    #[arg(long, default_value = "recipes")]
    recipes: PathBuf,
}

#[derive(Args)]
struct Init {
    /// Package and recipe name.
    name: String,
    /// HTTPS address of a .tar.gz, .tar.xz or .tar.bz2 source release.
    #[arg(long, required_unless_present = "toolkit")]
    url: Option<String>,
    /// Upstream version.
    #[arg(long, required_unless_present = "toolkit")]
    version: Option<String>,
    /// Build system. The default inspects the archive.
    #[arg(long, value_enum)]
    build: Option<Kind>,
    /// Combine the packages named by --dependency instead of building a source archive.
    #[arg(long, requires = "dependency", conflicts_with_all = ["url", "build", "archive", "sha256", "make_arg", "binary", "feature", "configure", "ldflags", "fixed_prefix"])]
    toolkit: bool,
    /// One-line summary used by package search.
    #[arg(long, default_value = "")]
    description: String,
    /// Recipe this package needs. Repeat for more.
    #[arg(long)]
    dependency: Vec<String>,
    /// Argument for make, such as a target or variable assignment. Repeat for more.
    #[arg(long, allow_hyphen_values = true)]
    make_arg: Vec<String>,
    /// Executable for Makefile, Cargo, Go or Node.js builds.
    #[arg(long)]
    binary: Option<String>,
    /// Cargo feature. Repeat for more.
    #[arg(long)]
    feature: Vec<String>,
    /// Argument for configure, `CMake` or Meson, such as --configure=-Dtests=false. Repeat for more.
    #[arg(long, allow_hyphen_values = true)]
    configure: Vec<String>,
    /// Go linker flags.
    #[arg(long, allow_hyphen_values = true)]
    ldflags: Option<String>,
    /// Build a configure project under /usr even with host tools.
    #[arg(long)]
    fixed_prefix: bool,
    #[command(flatten)]
    origin: Origin,
    #[command(flatten)]
    workspace: Workspace,
    #[command(flatten)]
    cache: Cache,
}

#[derive(Args)]
struct Check {
    /// Package to build.
    name: String,
    #[command(flatten)]
    workspace: Workspace,
    #[command(flatten)]
    cache: Cache,
    /// Build everything again in a fresh store and compare the outputs.
    #[arg(long)]
    rebuild: bool,
    /// Program from the package and its arguments after --. It must succeed.
    #[arg(last = true)]
    command: Vec<OsString>,
}

#[derive(Args)]
struct Publish {
    #[command(flatten)]
    check: Check,
    /// Registry directory. Created on first use.
    #[arg(long, default_value = "registry")]
    registry: PathBuf,
    /// Also publish recipes that this package needs.
    #[arg(long)]
    with_dependencies: bool,
    /// Replace the recipe of an already published version. The old recipe is kept.
    #[arg(long)]
    revise: bool,
}

#[derive(Args)]
struct Search {
    /// Text to find in names and descriptions. Omit it to list everything.
    #[arg(default_value = "")]
    query: String,
    /// Registry directory.
    #[arg(long, default_value = "registry")]
    registry: PathBuf,
    /// Print matching packages with their pins and release history.
    #[arg(long)]
    json: bool,
}

#[derive(Args)]
struct Update {
    /// Recipe to change.
    name: String,
    /// New upstream version.
    #[arg(long)]
    version: String,
    /// New archive address. By default the version in the current address is replaced.
    #[arg(long)]
    url: Option<String>,
    #[command(flatten)]
    origin: Origin,
    #[command(flatten)]
    workspace: Workspace,
    #[command(flatten)]
    cache: Cache,
}

pub fn run(args: Package) -> Result<(), String> {
    match args.action {
        Action::Init(args) => init(args),
        Action::Test(args) => args.run(&args.workspace.recipes).map(drop),
        Action::Publish(args) => publish(&args),
        Action::Search(args) => search(&args),
        Action::Update(args) => update(&args),
    }
}

/// Explain what a pin proves. The first download defines the checksum.
fn report(archive: &Archive, url: &str, origin: &Origin) {
    println!("Pinned {}", archive.sha256);
    if origin.sha256.is_none() {
        if origin.archive.is_some() {
            println!(
                "This is the hash of your local file. Check that {url} serves the same bytes."
            );
        } else {
            println!("Compare it with the checksum published by the project.");
        }
    }
}

// Custom directories replace the catalog. Keep their tools explicit and editable.
fn add_tool(dir: &Path, name: &str, additions: &mut Vec<(String, String)>) -> Result<(), String> {
    if dir
        .join(format!("{name}.mr"))
        .try_exists()
        .map_err(|e| e.to_string())?
        || additions.iter().any(|(key, _)| key == name)
    {
        return Ok(());
    }
    let root = Root::of(&Plan::resolve(name, None, None)?)?;
    for dep in root.dependencies {
        add_tool(dir, &dep, additions)?;
    }
    let recipe =
        lithra::bundled_recipe(name).ok_or_else(|| format!("missing bundled tool {name}"))?;
    additions.push((name.into(), recipe.into()));
    Ok(())
}

fn init(args: Init) -> Result<(), String> {
    if !crate::migrate::valid_name(&args.name) {
        return Err(format!("invalid package name {:?}", args.name));
    }
    if args.description.chars().any(char::is_control) {
        return Err("use a single line for --description".into());
    }
    let dir = &args.workspace.recipes;
    let file = dir.join(format!("{}.mr", args.name));
    if file.symlink_metadata().is_ok() {
        return Err(format!("{} already exists", file.display()));
    }
    let mut spec = Spec {
        name: args.name.clone(),
        version: args.version.unwrap_or_else(|| "1".into()),
        description: args.description,
        dependencies: args.dependency,
        ..Spec::default()
    };
    let mut needs_npm = false;
    let pinned = if let Some(url) = args.url {
        let archive = source::acquire(&url, &args.origin, &args.cache)?;
        let project = archive.inspect()?;
        let kind = project.choose(args.build)?;
        kind.reject_unused(&[
            (
                args.binary.is_some(),
                "--binary",
                &[Kind::Cargo, Kind::Go, Kind::Make, Kind::Node],
            ),
            (!args.make_arg.is_empty(), "--make-arg", &[Kind::Make]),
            (!args.feature.is_empty(), "--feature", &[Kind::Cargo]),
            (
                !args.configure.is_empty(),
                "--configure",
                &[Kind::Configure, Kind::Make, Kind::CMake, Kind::Meson],
            ),
            (args.fixed_prefix, "--fixed-prefix", &[Kind::Configure]),
            (args.ldflags.is_some(), "--ldflags", &[Kind::Go]),
        ])?;
        spec.binary = match (kind, args.binary) {
            (Kind::Configure | Kind::CMake | Kind::Meson, _) => String::new(),
            (Kind::Node, binary) => {
                let (name, entry) = project.node(binary.as_deref())?;
                spec.entry = entry;
                name
            }
            (Kind::Make, binary) => {
                let name = binary.unwrap_or_else(|| args.name.clone());
                if !crate::migrate::valid_name(&name) {
                    return Err("expected a single executable name for --binary".into());
                }
                name
            }
            (_, Some(binary)) => binary,
            (kind, None) => project.binary(kind)?,
        };
        needs_npm = kind == Kind::Node && project.needs_npm();
        spec.build = Some(kind);
        spec.features = args.feature;
        spec.make_args = args.make_arg;
        spec.configure = args.configure;
        spec.ldflags = args.ldflags.unwrap_or_default();
        spec.fixed_prefix = args.fixed_prefix;
        spec.sha256.clone_from(&archive.sha256);
        spec.url.clone_from(&url);
        Some((archive, url))
    } else {
        None
    };
    let mut additions = Vec::new();
    let tool = match spec.build {
        Some(Kind::Node) => Some("nodejs"),
        Some(Kind::Meson) => Some("meson"),
        _ => None,
    };
    if let Some(name) = tool {
        spec.dependencies.retain(|dep| dep != name);
        spec.dependencies.insert(0, name.into());
        add_tool(dir, name, &mut additions)?;
    }
    if needs_npm {
        spec.dependencies.retain(|dep| dep != "npm");
        spec.dependencies.insert(1, "npm".into());
        add_tool(dir, "npm", &mut additions)?;
    }
    let text = spec.render();
    // Evaluate the new recipe beside its neighbours before it becomes visible.
    additions.push((args.name.clone(), text));
    let snapshot = Snapshot::new(dir, &additions)?;
    let plan = snapshot.resolve(&args.name)?;
    fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    for (name, recipe) in additions {
        let path = dir.join(format!("{name}.mr"));
        crate::migrate::create(&path, &recipe)?;
        println!("Created {}", path.display());
    }
    if let Some((archive, url)) = &pinned {
        report(archive, url, &args.origin);
    }
    println!("{}", plan.tree());
    Ok(())
}

impl Check {
    /// Build from one directory and return the evidence for the exact plan that was tested.
    fn run(&self, recipes: &Path) -> Result<(Plan, Receipt), String> {
        let resolve = || Plan::resolve(&self.name, Some(recipes), None);
        let plan = resolve()?;
        let store = self.cache.open()?;
        let receipt = store.receipt(resolve()?, None).map_err(|e| e.to_string())?;
        if self.rebuild {
            receipt.verify(&store, true).map_err(|e| e.to_string())?;
            println!("Rebuilt all outputs byte for byte.");
        }
        let out = store.realize(&plan).map_err(|e| e.to_string())?;
        drop(store);
        let programs = programs(&out.join("bin"))?;
        if programs.is_empty() && !out.join("lib").is_dir() {
            return Err(format!("{} installed no programs or libraries", self.name));
        }
        self.launch(&out, &programs)?;
        println!("{}", plan.tree());
        if programs.is_empty() {
            println!("Tested {}: library only", self.name);
        } else {
            println!("Tested {}: {}", self.name, programs.join(", "));
        }
        Ok((plan, receipt))
    }

    fn launch(&self, out: &Path, programs: &[String]) -> Result<(), String> {
        let Some((program, args)) = self.command.split_first() else {
            return Ok(());
        };
        let name = program.to_string_lossy();
        if !programs.iter().any(|known| *known == name) {
            return Err(format!(
                "{} does not provide {name:?}. It provides: {}",
                self.name,
                programs.join(", ")
            ));
        }
        let bin = out.join("bin");
        let path = env::join_paths(
            std::iter::once(bin.clone())
                .chain(env::var_os("PATH").iter().flat_map(env::split_paths)),
        )
        .map_err(|e| e.to_string())?;
        let status = Command::new(bin.join(program))
            .args(args)
            .env("PATH", path)
            .env("LITHRA_ROOT", out)
            .status()
            .map_err(|e| format!("{name}: {e}"))?;
        if status.success() {
            return Ok(());
        }
        Err(format!("{name} failed: {status}"))
    }
}

fn programs(bin: &Path) -> Result<Vec<String>, String> {
    let mut names = Vec::new();
    if !bin.is_dir() {
        return Ok(names);
    }
    for entry in fs::read_dir(bin).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let runnable = fs::metadata(entry.path())
            .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0);
        if runnable {
            names.push(entry.file_name().to_string_lossy().into_owned());
        }
    }
    names.sort();
    Ok(names)
}

fn publish(args: &Publish) -> Result<(), String> {
    let name = &args.check.name;
    // Test a copy, so edits made during a long build cannot reach the registry.
    let snapshot = Snapshot::new(&args.check.workspace.recipes, &[])?;
    let (plan, receipt) = args.check.run(snapshot.path())?;
    let mut registry = Registry::open(&args.registry)?;
    let mut releases = Vec::new();
    for package in recipe::packages(&plan)? {
        if package.name == *name || args.with_dependencies {
            let text = snapshot.read(&package.name)?;
            releases.push((package, text));
        }
    }
    let receipt = serde_json::to_string_pretty(&receipt).map_err(|e| e.to_string())?;
    let changed = registry.publish(name, &plan, &releases, &receipt, args.revise)?;
    if changed.is_empty() {
        println!("{name} is already published");
    }
    for label in changed {
        println!("Published {label} to {}", args.registry.display());
    }
    Ok(())
}

fn search(args: &Search) -> Result<(), String> {
    let registry = Registry::read(&args.registry)?;
    registry.verify(&[])?;
    let found = registry.search(&args.query);
    if args.json {
        println!(
            "{}",
            serde_json::to_string_pretty(&found).map_err(|e| e.to_string())?
        );
        return Ok(());
    }
    if found.is_empty() {
        println!("No packages match {:?}", args.query);
    }
    for (name, entry) in found {
        println!("{}", entry.line(name));
    }
    Ok(())
}

fn update(args: &Update) -> Result<(), String> {
    let dir = &args.workspace.recipes;
    let before = Snapshot::new(dir, &[])?;
    let old_plan = before.resolve(&args.name)?;
    let old = Root::of(&old_plan)?;
    let (old_url, old_hash) = old.pin()?;
    let url = match &args.url {
        Some(url) => url.clone(),
        None if args.version == old.version => old_url.to_owned(),
        None if old_url.contains(&old.version) => old_url.replace(&old.version, &args.version),
        None => {
            return Err(format!(
                "the address {old_url} does not contain version {}. Pass --url",
                old.version
            ));
        }
    };
    let archive = source::acquire(&url, &args.origin, &args.cache)?;
    // A release can switch build systems. Find that out before changing the pin.
    let project = archive.inspect()?;
    if project.choose(old.kind())? == Kind::Node
        && project.needs_npm()
        && !old.dependencies.iter().any(|dep| dep == "npm")
    {
        return Err(
            "this release needs npm. Add the npm recipe and dependency before updating".into(),
        );
    }
    if let Some((binary, entry)) = old.node_command()
        && project.node(Some(binary))?.1 != entry
    {
        return Err(format!(
            "package.json moved the {binary} entry point. Check the recipe before updating"
        ));
    }
    let text = before.read(&args.name)?;
    let edited = recipe::repin(
        &text,
        &[
            (old_url, &url),
            (&old.version, &args.version),
            (old_hash, &archive.sha256),
        ],
    )?;
    if edited == text {
        println!("{} is already pinned to this archive", args.name);
        return Ok(());
    }
    let after = Snapshot::new(dir, &[(args.name.clone(), edited.clone())])?;
    let new_plan = after.resolve(&args.name)?;
    let moved = old.moved(&args.version, &url, &archive.sha256);
    if Root::of(&new_plan)? != moved {
        return Err(format!(
            "{}.mr computes its version, address or hash. Edit it by hand and pin {}",
            args.name, archive.sha256
        ));
    }
    let file = dir.join(format!("{}.mr", args.name));
    recipe::replace(&file, &text, &edited)?;
    println!("{}", old_plan.diff(&new_plan));
    if args.version != old.version && moved.mentions(&old.version) {
        eprintln!(
            "  check  a build setting or the address still contains {}",
            old.version
        );
    }
    report(&archive, &url, &args.origin);
    println!("Updated {}", file.display());
    Ok(())
}
