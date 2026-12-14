//! Alternate two release binaries against the same disposable, prewarmed store.
use std::{
    env,
    ffi::OsStr,
    fs,
    io::{self, Error},
    path::Path,
    process::Command,
    time::{Duration, Instant},
};

fn install(bin: &OsStr, store: &OsStr, link: &Path) -> io::Result<Duration> {
    let start = Instant::now();
    let output = Command::new(bin)
        .args(["install", "toolbox", "--offline", "--store"])
        .arg(store)
        .arg("-o")
        .arg(link)
        .output()?;
    let elapsed = start.elapsed();
    let log = String::from_utf8_lossy(&output.stderr);
    if !output.status.success() || log.contains("  build  ") || !log.contains("  reuse  toolbox") {
        return Err(Error::other(format!(
            "expected a warm toolbox install, got {log}"
        )));
    }
    Ok(elapsed)
}

fn main() -> io::Result<()> {
    let (Some(old), Some(store)) = (
        env::var_os("LITHRA_BASELINE"),
        env::var_os("LITHRA_BENCH_STORE"),
    ) else {
        eprintln!("Set LITHRA_BASELINE and LITHRA_BENCH_STORE to run the warm comparison.");
        return Ok(());
    };
    let new = OsStr::new(env!("CARGO_BIN_EXE_lithra"));
    let dir = tempfile::tempdir()?;
    let link = dir.path().join("result");
    let first = install(&old, &store, &link)?;
    let original = fs::read_link(&link)?;
    let upgrade = install(new, &store, &link)?;
    if original != fs::read_link(&link)? {
        return Err(Error::other("installations differ"));
    }
    println!("Warmup outside the sample (including any migration): {first:?}, {upgrade:?}");
    let mut before = Vec::new();
    let mut after = Vec::new();
    for pair in 0..31 {
        if pair % 2 == 0 {
            before.push(install(&old, &store, &link)?);
            after.push(install(new, &store, &link)?);
        } else {
            after.push(install(new, &store, &link)?);
            before.push(install(&old, &store, &link)?);
        }
    }
    for (name, times) in [
        ("baseline", before.as_mut_slice()),
        ("current", after.as_mut_slice()),
    ] {
        times.sort_unstable();
        let median = times
            .get(15)
            .ok_or_else(|| Error::other("missing median"))?;
        let p90 = times.get(27).ok_or_else(|| Error::other("missing p90"))?;
        println!("{name}, 31 installs, median {median:?}, p90 {p90:?}");
    }
    Ok(())
}
