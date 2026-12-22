//! Command-line interface for signed native binary caches and opt-in SDK downloads.

use clap::{Args, Subcommand};
use lithra::{Dev, Plan, Store, cache};
use std::{collections::BTreeMap, fs, path::PathBuf};

/// Manage signed native binary caches and optional verified SDK downloads.
#[derive(Args)]
pub struct Cache {
    /// Local build store.
    #[arg(long, default_value = ".lithra", global = true)]
    store: PathBuf,
    /// Disable network access (local directory caches remain available).
    #[arg(long, global = true)]
    offline: bool,
    #[command(subcommand)]
    action: CacheAction,
}

#[derive(Subcommand)]
enum CacheAction {
    /// Create an Ed25519 cache signing key pair in new files.
    Keygen {
        /// New path for the PKCS#8 Ed25519 private key (mode 0600).
        #[arg(long)]
        secret: PathBuf,
        /// New path for the public key (`ed25519-<base64>`).
        #[arg(long)]
        public: PathBuf,
    },
    /// Configure a trusted signed binary cache in `<store>/cache.json`.
    Add {
        /// Local directory path or `https://` base URL.
        source: String,
        /// Trusted Ed25519 public key (`ed25519-<base64>` or path to `.pub` file).
        #[arg(long = "public", required = true, num_args = 1..)]
        public: Vec<String>,
        /// Pin a specific native SDK digest (`blake3-...`) for SDK-less prebuilt reuse.
        #[arg(long)]
        sdk_id: Option<String>,
        /// Opt in to automatically fetching a verified signed SDK on source-build fallback.
        #[arg(long)]
        auto_fetch_sdk: bool,
    },
    /// Remove a configured binary cache source from `<store>/cache.json`.
    Remove {
        /// Local directory path or `https://` base URL to remove.
        source: String,
    },
    /// Show the store's native SDK mode and configured signed caches.
    Status {
        /// Emit machine-readable JSON instead of text.
        #[arg(long)]
        json: bool,
    },
    /// Pin or clear the store's target SDK digest and opt-in SDK fetch policy.
    SdkPolicy {
        /// Pin a specific native SDK digest (`blake3-...`).
        #[arg(long, conflicts_with = "clear_sdk_id")]
        sdk_id: Option<String>,
        /// Remove the pinned SDK digest from `<store>/cache.json`.
        #[arg(long)]
        clear_sdk_id: bool,
        /// Enable or disable opt-in verified SDK acquisition on source-build fallback.
        #[arg(long)]
        auto_fetch_sdk: Option<bool>,
    },
    /// Build/verify and export signed prebuilt entries for a package or `dev.mr` plan.
    Push {
        /// Destination cache directory (outside the package store).
        directory: PathBuf,
        /// Path to the PKCS#8 Ed25519 private signing key.
        #[arg(long)]
        secret: PathBuf,
        /// Also sign and publish the store's active SDK digest as the cache default.
        #[arg(long)]
        set_default_sdk: bool,
        /// Omit duplicate toolkit binaries. Clients assemble them from verified packages.
        #[arg(long)]
        skip_toolkits: bool,
        #[command(flatten)]
        target: PlanTarget,
    },
    /// Explicitly pull and verify prebuilt native packages into the local store.
    Pull {
        /// Optional local directory or `https://` cache URL (defaults to configured caches).
        #[arg(long)]
        source: Option<String>,
        /// Trusted Ed25519 public key (`ed25519-<base64>` or `.pub` file).
        #[arg(long = "public")]
        public: Vec<String>,
        /// Explicit target native SDK digest (`blake3-...`).
        #[arg(long)]
        sdk_id: Option<String>,
        #[command(flatten)]
        target: PlanTarget,
    },
    /// Verify and export a signed native SDK bundle into a cache directory.
    PushSdk {
        /// Destination cache directory (outside the package store).
        directory: PathBuf,
        /// Path to the PKCS#8 Ed25519 private signing key.
        #[arg(long)]
        secret: PathBuf,
        /// Explicit SDK directory (defaults to `LITHRA_SDK` or `<store>/sdk`).
        #[arg(long)]
        sdk: Option<PathBuf>,
        /// Also sign and publish this SDK digest as the cache default for this platform.
        #[arg(long)]
        set_default: bool,
    },
    /// Opt-in download and full verification of a signed native SDK bundle.
    PullSdk {
        /// Optional local directory or `https://` cache URL (defaults to configured caches).
        #[arg(long)]
        source: Option<String>,
        /// Trusted Ed25519 public key (`ed25519-<base64>` or `.pub` file).
        #[arg(long = "public")]
        public: Vec<String>,
        /// Explicit native SDK digest (`blake3-...`) to pull (defaults to pinned or signed cache default).
        #[arg(long)]
        sdk_id: Option<String>,
        /// New SDK directory to create (defaults to `<store>/sdk`).
        #[arg(short, long)]
        output: Option<PathBuf>,
    },
    /// Verify every signed manifest and blob in a local cache directory offline.
    Verify {
        /// Local cache directory to audit.
        directory: PathBuf,
        /// Trusted Ed25519 public key (`ed25519-<base64>` or `.pub` file).
        #[arg(long = "public", required = true, num_args = 1..)]
        public: Vec<String>,
    },
}

#[derive(Args)]
struct PlanTarget {
    /// Root package name to resolve.
    #[arg(conflicts_with_all = ["dev", "plan"])]
    package: Option<String>,
    /// Resolve tools from a Morrow dev file (defaults to `dev.mr` when passed without a value).
    #[arg(long, num_args = 0..=1, default_missing_value = "dev.mr", conflicts_with = "plan")]
    dev: Option<PathBuf>,
    /// Use a saved JSON plan file instead of evaluating recipes.
    #[arg(long)]
    plan: Option<PathBuf>,
    /// Replace the bundled recipes with a directory of `NAME.mr` files.
    #[arg(long)]
    recipes: Option<PathBuf>,
    /// JSON object of typed root recipe settings.
    #[arg(long)]
    options: Option<String>,
    /// Set a typed option on any package, e.g. `--set jq.regex=false`.
    #[arg(long, value_name = "PACKAGE.KEY=JSON")]
    set: Vec<String>,
}

impl PlanTarget {
    fn resolve(&self) -> Result<Plan, String> {
        if let Some(plan_path) = &self.plan {
            let bytes = fs::read(plan_path).map_err(|e| format!("{}: {e}", plan_path.display()))?;
            return serde_json::from_slice(&bytes).map_err(|e| e.to_string());
        }
        if let Some(dev_path) = &self.dev {
            if self.options.is_some() || !self.set.is_empty() {
                return Err("--options and --set cannot be used with --dev".into());
            }
            let dev = Dev::read(dev_path)?;
            return dev.plan(self.recipes.as_deref());
        }
        let package = self
            .package
            .as_deref()
            .ok_or("specify a package name, --dev [dev.mr], or --plan <plan.json>")?;
        let mut edits = BTreeMap::<&str, serde_json::Map<String, serde_json::Value>>::new();
        for edit in &self.set {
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
        if let Some(options) = &self.options
            && settings.insert(package, options.clone()).is_some()
        {
            return Err("use either --options or --set for the root package".into());
        }
        Plan::resolve_with(package, self.recipes.as_deref(), &settings)
    }
}

fn print_status(status: &cache::CacheStatus, json: bool) -> Result<(), String> {
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(status).map_err(|e| e.to_string())?
        );
        return Ok(());
    }
    println!("store: {}", status.store.display());
    println!("mode: {}", status.mode);
    if let Some(id) = &status.sdk_id {
        println!("sdk_id: {id}");
    }
    if let Some(path) = &status.sdk_path {
        println!("sdk_path: {}", path.display());
    }
    println!("auto_fetch_sdk: {}", status.auto_fetch_sdk);
    if status.caches.is_empty() {
        println!("caches: none");
    } else {
        for entry in &status.caches {
            println!(
                "cache: {} ({} key(s))",
                entry.source,
                entry.public_keys.len()
            );
        }
    }
    Ok(())
}

fn run_sdk_policy(
    store: &Store,
    sdk_id: Option<&str>,
    clear_sdk_id: bool,
    auto_fetch_sdk: Option<bool>,
) -> Result<(), String> {
    if sdk_id.is_none() && !clear_sdk_id && auto_fetch_sdk.is_none() {
        return Err("specify --sdk-id, --clear-sdk-id, or --auto-fetch-sdk <true|false>".into());
    }
    let sdk_change = if clear_sdk_id {
        Some(None)
    } else {
        sdk_id.map(Some)
    };
    let cfg = store
        .set_sdk_policy(sdk_change, auto_fetch_sdk)
        .map_err(|e| e.to_string())?;
    println!(
        "sdk_id={} auto_fetch_sdk={}",
        cfg.sdk_id.as_deref().unwrap_or("none"),
        cfg.auto_fetch_sdk
    );
    Ok(())
}

fn run_add(
    store: &Store,
    source: &str,
    public: &[String],
    sdk_id: Option<&str>,
    auto_fetch_sdk: bool,
) -> Result<(), String> {
    let cfg = store
        .add_cache(source, public, sdk_id, auto_fetch_sdk.then_some(true))
        .map_err(|e| e.to_string())?;
    println!("Configured {} signed cache(s)", cfg.caches.len());
    if let Some(id) = cfg.sdk_id {
        println!("SDK id: {id}");
    }
    if cfg.auto_fetch_sdk {
        println!("Auto-fetch SDK: enabled");
    }
    Ok(())
}

fn run_transfer(store: &Store, action: CacheAction) -> Result<(), String> {
    match action {
        CacheAction::Push {
            directory,
            secret,
            set_default_sdk,
            skip_toolkits,
            target,
        } => {
            let report = store
                .push_cache(
                    &target.resolve()?,
                    &directory,
                    &secret,
                    set_default_sdk,
                    skip_toolkits,
                )
                .map_err(|e| e.to_string())?;
            println!(
                "Pushed {} package(s), skipped {} existing in {}",
                report.pushed.len(),
                report.skipped.len(),
                directory.display()
            );
        }
        CacheAction::Pull {
            source,
            public,
            sdk_id,
            target,
        } => {
            let report = store
                .pull_cache(
                    &target.resolve()?,
                    source.as_deref(),
                    &public,
                    sdk_id.as_deref(),
                )
                .map_err(|e| e.to_string())?;
            println!(
                "Pulled {}, reused {}, assembled {}",
                report.pulled.len(),
                report.reused.len(),
                report.assembled.len()
            );
        }
        CacheAction::PushSdk {
            directory,
            secret,
            sdk,
            set_default,
        } => {
            let id = store
                .push_sdk(&directory, &secret, sdk.as_deref(), set_default)
                .map_err(|e| e.to_string())?;
            println!("Signed SDK {id} in {}", directory.display());
        }
        CacheAction::PullSdk {
            source,
            public,
            sdk_id,
            output,
        } => {
            let (id, dest) = store
                .pull_sdk(
                    source.as_deref(),
                    &public,
                    sdk_id.as_deref(),
                    output.as_deref(),
                )
                .map_err(|e| e.to_string())?;
            println!("Verified SDK {id} in {}", dest.display());
        }
        _ => return Err("unexpected cache action".into()),
    }
    Ok(())
}

/// Execute a `lithra cache` subcommand.
///
/// # Errors
/// Reports invalid arguments, untrusted signatures, corrupt cache data, or I/O failures.
pub fn run(args: Cache) -> Result<(), String> {
    let open = || Store::open(&args.store, args.offline).map_err(|e| e.to_string());
    match args.action {
        CacheAction::Keygen { secret, public } => {
            println!(
                "{}",
                cache::keygen(&secret, &public).map_err(|e| e.to_string())?
            );
        }
        CacheAction::Add {
            source,
            public,
            sdk_id,
            auto_fetch_sdk,
        } => run_add(
            &open()?,
            &source,
            &public,
            sdk_id.as_deref(),
            auto_fetch_sdk,
        )?,
        CacheAction::Remove { source } => {
            if !open()?.remove_cache(&source).map_err(|e| e.to_string())? {
                return Err(format!("cache not configured: {source}"));
            }
            println!("Removed cache {source}");
        }
        CacheAction::Status { json } => {
            print_status(&open()?.cache_status().map_err(|e| e.to_string())?, json)?;
        }
        CacheAction::SdkPolicy {
            sdk_id,
            clear_sdk_id,
            auto_fetch_sdk,
        } => run_sdk_policy(&open()?, sdk_id.as_deref(), clear_sdk_id, auto_fetch_sdk)?,
        CacheAction::Verify { directory, public } => {
            let report = cache::verify_cache_dir(&directory, &public).map_err(|e| e.to_string())?;
            println!(
                "Verified {} package(s), {} SDK(s), {} default pointer(s) in {}",
                report.entries,
                report.sdks,
                report.defaults,
                directory.display()
            );
        }
        transfer => run_transfer(&open()?, transfer)?,
    }
    Ok(())
}
