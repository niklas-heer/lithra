//! Command-line entry point for Lithra.

use std::{
    path::PathBuf,
    process::{Command, ExitCode},
};

use clap::{Args, Parser, Subcommand};
use lithra::Plan;

/// Plan a Morrow package and install it with Nix.
#[derive(Parser)]
#[command(version)]
struct Cli {
    #[command(subcommand)]
    command: Option<Action>,
}

#[derive(Subcommand)]
enum Action {
    /// Print the resolved plan as JSON without running Nix.
    Plan(Request),
    /// Realize the plan with nix-build and link the output locally.
    Install {
        #[command(flatten)]
        request: Request,
        /// Name of the local Nix result link.
        #[arg(short = 'o', long, default_value = "result")]
        out_link: PathBuf,
    },
}

#[derive(Args)]
struct Request {
    /// Root package name.
    package: String,
    /// Replace the bundled recipes with a directory of NAME.mr files.
    #[arg(long)]
    recipes: Option<PathBuf>,
    /// JSON object of typed root recipe settings.
    #[arg(long)]
    options: Option<String>,
}

fn run(action: Action) -> Result<(), String> {
    let (request, link) = match action {
        Action::Plan(request) => (request, None),
        Action::Install { request, out_link } => (request, Some(out_link)),
    };
    let plan = Plan::resolve(
        &request.package,
        request.recipes.as_deref(),
        request.options.as_deref(),
    )?;
    let Some(link) = link else {
        println!(
            "{}",
            serde_json::to_string_pretty(&plan).map_err(|e| e.to_string())?
        );
        return Ok(());
    };

    let status = Command::new("nix-build")
        .args(["--expr", include_str!("build.nix"), "--argstr", "planJSON"])
        .arg(serde_json::to_string(&plan).map_err(|e| e.to_string())?)
        .arg("--out-link")
        .arg(link)
        .status()
        .map_err(|e| format!("cannot run nix-build: {e}"))?;
    if !status.success() {
        return Err(format!("nix-build failed ({status})"));
    }
    Ok(())
}

fn main() -> ExitCode {
    let Some(action) = Cli::parse().command else {
        println!("{}", lithra::version_line());
        return ExitCode::SUCCESS;
    };
    if let Err(error) = run(action) {
        eprintln!("lithra: {error}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}
