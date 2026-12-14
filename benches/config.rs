//! Strict, fresh-process JSON evaluation. Neither evaluator resolves packages.
use std::{
    env,
    io::{self, Error},
    process::Command,
    time::Instant,
};

fn measure(cmd: &mut Command, expected: &serde_json::Value) -> io::Result<u128> {
    let start = Instant::now();
    let result = cmd.output()?;
    let elapsed = start.elapsed().as_nanos();
    if !result.status.success() {
        return Err(Error::other(
            String::from_utf8_lossy(&result.stderr).into_owned(),
        ));
    }
    if serde_json::from_slice::<serde_json::Value>(&result.stdout)? != *expected {
        return Err(Error::other("configuration output changed"));
    }
    Ok(elapsed)
}

fn main() -> io::Result<()> {
    let Some(nix) = env::var_os("LITHRA_NIX_EVAL") else {
        eprintln!("Skipping the optional Nix comparison. Use mise run bench-config.");
        return Ok(());
    };
    let mut other = Command::new(nix);
    other.env("NIX_CONFIG", "store = dummy://").args([
        "--eval",
        "--strict",
        "--json",
        "benches/fixtures/studio.nix",
    ]);
    let mut ours = Command::new(
        env::var_os("LITHRA_CLI").unwrap_or_else(|| env!("CARGO_BIN_EXE_lithra").into()),
    );
    ours.args(["os", "-f", "examples/studio.mr", "plan"]);
    let expected = serde_json::from_slice(&ours.output()?.stdout)?;
    let mut left = Vec::new();
    let mut right = Vec::new();
    for i in 0..106 {
        let (a, b) = if i % 2 == 0 {
            (
                measure(&mut ours, &expected)?,
                measure(&mut other, &expected)?,
            )
        } else {
            let time = measure(&mut other, &expected)?;
            (measure(&mut ours, &expected)?, time)
        };
        if i >= 5 {
            left.push(a);
            right.push(b);
        }
    }
    for (name, mut samples) in [("lithra", left), ("nix-instantiate", right)] {
        samples.sort_unstable();
        let median = samples.get(50).ok_or_else(|| Error::other("no median"))?;
        let p95 = samples.get(95).ok_or_else(|| Error::other("no p95"))?;
        println!("{name}: median {median} ns, p95 {p95} ns (101 paired runs)");
    }
    Ok(())
}
