//! Portable native bug reports (`capture`, `open`, `compare`).

mod bundle;
mod compare;
mod model;

use clap::Args;
use std::{ffi::OsString, io, path::PathBuf};

/// Capture a portable native bug report bundle from a `dev.mr` project.
#[derive(Args)]
pub struct Capture {
    /// Typed project definition.
    #[arg(short, long, default_value = "dev.mr")]
    file: PathBuf,
    /// Destination bundle file (refuses to overwrite an existing path).
    #[arg(short = 'o', long)]
    output: PathBuf,
    /// Replace the built-in catalog with local recipes.
    #[arg(long)]
    recipes: Option<PathBuf>,
    /// Local build store.
    #[arg(long, default_value = ".lithra")]
    store: PathBuf,
    /// Use cached archives and offline builds without network access.
    #[arg(long)]
    offline: bool,
}

impl Capture {
    /// Build or verify the project and write a deterministic `.lithra` bug report bundle.
    ///
    /// # Errors
    /// Fails if the destination exists, recipes are invalid, verification fails or I/O fails.
    pub fn run(self) -> Result<(), String> {
        bundle::capture(
            &bundle::CaptureRequest {
                file: &self.file,
                output: &self.output,
                recipes: self.recipes.as_deref(),
                store: &self.store,
                offline: self.offline,
            },
            io::stdout().lock(),
        )
    }
}

/// Inspect a portable bug report, or explicitly run its verified native tools.
#[derive(Args)]
pub struct Open {
    /// Bug report bundle created by `lithra capture`.
    bundle: PathBuf,
    /// Print the verified receipt JSON instead of the human-readable summary.
    #[arg(long, conflicts_with_all = ["task", "command"])]
    receipt: bool,
    /// Explicitly run a declared project task using the bundle's verified native tools.
    #[arg(short, long)]
    task: Option<String>,
    /// Explicitly run a verified included native tool (or append arguments to --task) after --.
    #[arg(last = true)]
    command: Vec<OsString>,
}

impl Open {
    /// Verify the bundle and inspect it by default, or run an explicitly requested tool or task.
    ///
    /// # Errors
    /// Rejects corrupt bundles, unsafe archives, incompatible hosts or failing tools.
    pub fn run(self) -> Result<(), String> {
        if self.task.is_some() || !self.command.is_empty() {
            bundle::run_tool(&self.bundle, self.task.as_deref(), &self.command)
        } else {
            bundle::inspect(&self.bundle, self.receipt, io::stdout().lock())
        }
    }
}

/// Compare two native receipts, or compare a receipt against the local project.
#[derive(Args)]
pub struct Compare {
    /// Baseline receipt JSON (or `.lithra` bug report bundle), e.g. from a colleague.
    baseline: PathBuf,
    /// Second receipt JSON (or `.lithra` bundle). Omit to compare against the local project.
    target: Option<PathBuf>,
    /// Typed project definition when comparing against the local project.
    #[arg(short, long, default_value = "dev.mr", conflicts_with = "target")]
    file: PathBuf,
    /// Replace the built-in catalog with local recipes when comparing against the local project.
    #[arg(long, conflicts_with = "target")]
    recipes: Option<PathBuf>,
    /// Local build store used when comparing against the local project.
    #[arg(long, default_value = ".lithra", conflicts_with = "target")]
    store: PathBuf,
    /// Use cached archives offline when comparing against the local project.
    #[arg(long, conflicts_with = "target")]
    offline: bool,
    /// Emit structured JSON instead of text.
    #[arg(long)]
    json: bool,
}

impl Compare {
    /// Compare receipts in package, dependency, option and output terms.
    ///
    /// # Errors
    /// Fails if an input receipt or bundle is missing, invalid or corrupt.
    pub fn run(self) -> Result<(), String> {
        compare::compare(
            &compare::CompareRequest {
                baseline: &self.baseline,
                target: self.target.as_deref(),
                file: &self.file,
                recipes: self.recipes.as_deref(),
                store: &self.store,
                offline: self.offline,
                json: self.json,
            },
            io::stdout().lock(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::model::{clean_relative_path, valid_blake3, valid_tool_name};
    use std::path::Path;

    #[test]
    fn path_and_identifier_validators_reject_traversal_and_control_chars() {
        assert!(clean_relative_path(Path::new("../escape")).is_err());
        assert!(clean_relative_path(Path::new("/etc/passwd")).is_err());
        assert!(clean_relative_path(Path::new("bin/../../etc")).is_err());
        assert_eq!(
            clean_relative_path(Path::new("./bin/jq")).unwrap(),
            Path::new("bin/jq")
        );

        assert!(valid_tool_name("jq"));
        assert!(!valid_tool_name(""));
        assert!(!valid_tool_name("."));
        assert!(!valid_tool_name(".."));
        assert!(!valid_tool_name("/bin/sh"));
        assert!(!valid_tool_name("../demo"));
        assert!(!valid_tool_name("jq\n"));

        assert!(!valid_blake3("sha256-abc"));
        assert!(!valid_blake3("blake3-short"));
    }
}
