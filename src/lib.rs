//! Reproducible systems and images, described in a language you can read.
//!
//! Lithra is an early experiment. The library holds the logic, and the
//! `lithra` binary is a thin command-line layer on top.

/// Returns the line printed by `lithra --version`.
///
/// ```
/// assert_eq!(lithra::version_line(), format!("lithra {}", env!("CARGO_PKG_VERSION")));
/// ```
#[must_use]
pub fn version_line() -> String {
    format!("{} {}", env!("CARGO_PKG_NAME"), env!("CARGO_PKG_VERSION"))
}

#[cfg(test)]
mod tests {
    use super::version_line;

    #[test]
    fn version_line_names_the_binary() {
        assert!(version_line().starts_with("lithra "));
    }
}

mod plan;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
pub use plan::BootstrapSource;
pub use plan::{
    Dev, Plan, Receipt, Store, bundled_recipe, capsule, catalog, nix_package, os, search,
};

/// Start Lithra's namespace launcher in a fresh, single-threaded process.
#[must_use]
pub fn isolate_command() -> std::process::Command {
    let mut command = std::process::Command::new("/proc/self/exe");
    command.arg("isolate");
    command
}

pub use plan::cache;

/// Open a gzip, XZ or bzip2 source stream, including archives stored under a digest.
///
/// # Errors
/// Returns an error if the header cannot be read or the format is unknown.
pub fn source_reader(file: std::fs::File) -> std::io::Result<Box<dyn std::io::Read>> {
    use std::io::{BufRead as _, BufReader, Error, ErrorKind};
    let mut input = BufReader::new(file);
    match input.fill_buf()? {
        [0x1f, 0x8b, ..] => Ok(Box::new(flate2::read::GzDecoder::new(input))),
        [0xfd, b'7', b'z', b'X', b'Z', 0x00, ..] => {
            Ok(Box::new(lzma_rust2::XzReader::new(input, true)))
        }
        [b'B', b'Z', b'h', ..] => Ok(Box::new(bzip2::read::BzDecoder::new(input))),
        _ => Err(Error::new(
            ErrorKind::InvalidData,
            "expected gzip, XZ or bzip2",
        )),
    }
}
