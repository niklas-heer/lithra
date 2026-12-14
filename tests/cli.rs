use std::process::{Command, Output};

#[allow(
    clippy::expect_used,
    reason = "a test helper; clippy only exempts #[test] functions"
)]
fn lithra(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_lithra"))
        .env(
            "PATH",
            concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures"),
        )
        .args(args)
        .output()
        .expect("lithra binary runs")
}

#[test]
fn version_prints_package_version() {
    let output = lithra(&["--version"]);
    assert!(output.status.success());
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        format!("lithra {}\n", env!("CARGO_PKG_VERSION"))
    );
}

#[test]
fn help_lists_usage() {
    let output = lithra(&["--help"]);
    assert!(output.status.success());
    assert!(
        String::from_utf8(output.stdout)
            .unwrap()
            .contains("Usage: lithra")
    );
}

#[test]
fn unknown_argument_fails_with_usage() {
    let output = lithra(&["--nope"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stderr.contains("unexpected argument '--nope'"));
    assert!(stderr.contains("Usage: lithra"));
}

#[test]
fn ripgrep_pins_pcre2_and_can_disable_it() {
    let output = lithra(&["plan", "ripgrep"]);
    assert!(output.status.success(), "{output:?}");
    let plan: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(plan["root"], "ripgrep");
    assert_eq!(plan["packages"][0]["name"], "pcre2");
    assert_eq!(plan["packages"][0]["version"], "10.49");
    let rg = &plan["packages"][1];
    assert_eq!(rg["name"], "ripgrep");
    assert_eq!(rg["version"], "15.2.0");
    assert_eq!(rg["dependencies"], serde_json::json!(["pcre2"]));
    assert_eq!(rg["flags"]["withPCRE2"], true);

    let minimal = lithra(&["plan", "ripgrep", "--options", r#"{"pcre2":false}"#]);
    let plan: serde_json::Value = serde_json::from_slice(&minimal.stdout).unwrap();
    assert_eq!(plan["packages"].as_array().unwrap().len(), 1);
    let rg = &plan["packages"][0];
    assert_eq!(rg["name"], "ripgrep");
    assert_eq!(rg["dependencies"], serde_json::json!([]));
    assert_eq!(rg["flags"]["withPCRE2"], false);
}

#[test]
fn visits_shared_inputs_once_and_skips_unrelated_broken_recipes() {
    let output = lithra(&["plan", "root", "--recipes", "tests/fixtures"]);
    assert!(output.status.success(), "{output:?}");
    let plan: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let names: Vec<_> = plan["packages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["leaf", "middle", "root"]);
}

#[test]
fn rejects_bad_graphs_and_host_calls() {
    for (name, reason) in [
        ("cycle", "dependency cycle: cycle -> cycle"),
        ("broken", "broken -> missing"),
        ("impure", "host"),
        ("../root", "invalid package name"),
    ] {
        let output = lithra(&["plan", name, "--recipes", "tests/fixtures"]);
        assert_eq!(output.status.code(), Some(1));
        assert!(output.stdout.is_empty());
        let err = String::from_utf8(output.stderr).unwrap();
        assert!(err.contains(reason), "{err}");
    }
}

#[test]
fn rejects_unknown_options_before_installation() {
    let output = lithra(&["install", "ripgrep", "--options", r#"{"pcre":false}"#]);
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    assert!(
        String::from_utf8(output.stderr)
            .unwrap()
            .contains("options.pcre")
    );
}

#[cfg(unix)]
#[test]
fn sends_the_printed_plan_as_one_data_argument_and_propagates_nix_failures() {
    let output = lithra(&["install", "ripgrep", "-o", "a local link"]);
    assert!(output.status.success(), "{output:?}");
    let planned = lithra(&["plan", "ripgrep"]);
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&output.stdout).unwrap(),
        serde_json::from_slice::<serde_json::Value>(&planned.stdout).unwrap()
    );
    let failed = lithra(&["install", "ripgrep", "-o", "fail"]);
    assert_eq!(failed.status.code(), Some(1));
    assert!(String::from_utf8(failed.stderr).unwrap().contains("43"));
}
