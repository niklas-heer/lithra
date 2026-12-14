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

#[test]
fn toolbox_resolves_source_recipes_and_overrides_only_reachable_packages() {
    let default = lithra(&["plan", "toolbox"]);
    let plan: serde_json::Value = serde_json::from_slice(&default.stdout).unwrap();
    let packages = plan["packages"].as_array().unwrap();
    let sources: Vec<_> = packages
        .iter()
        .filter(|p| p["build"]["Configure"].is_object())
        .map(|p| p["name"].as_str().unwrap())
        .collect();
    assert_eq!(sources, ["oniguruma", "jq"]);
    assert_eq!(packages.last().unwrap()["build"], "Toolkit");

    let edited = lithra(&[
        "plan",
        "toolbox",
        "--set",
        "jq.regex=false",
        "--set",
        "toolbox.interactive=false",
    ]);
    let plan: serde_json::Value = serde_json::from_slice(&edited.stdout).unwrap();
    let packages = plan["packages"].as_array().unwrap();
    let names: Vec<_> = packages
        .iter()
        .map(|p| p["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["fd", "pcre2", "ripgrep", "jq", "toolbox"]);
    let jq = packages.iter().find(|p| p["name"] == "jq").unwrap();
    assert_eq!(
        jq["build"]["Configure"]["configure"],
        serde_json::json!(["--without-oniguruma"])
    );
    assert_eq!(jq["dependencies"], serde_json::json!([]));
}

#[test]
fn preview_identifies_consumers_and_omits_unaffected_branches() {
    let output = lithra(&["diff", "toolbox", "--set", "jq.regex=false"]);
    let diff = String::from_utf8(output.stdout).unwrap();
    assert!(diff.contains("- oniguruma 6.9.10"));
    assert!(diff.contains("--without-oniguruma"));
    assert!(diff.contains("~ toolbox (via jq)"));
    assert!(!diff.contains("ripgrep"));

    let reverse = lithra(&["diff", "jq", "--from-options", r#"{"regex":false}"#]);
    assert!(
        String::from_utf8(reverse.stdout)
            .unwrap()
            .contains("+ oniguruma")
    );
    let same = lithra(&["diff", "toolbox", "--set", "jq.regex=true"]);
    assert_eq!(same.stdout, b"No recipe changes.\n");
}

#[test]
fn catalog_and_tree_distinguish_build_methods_and_shared_inputs() {
    let output = lithra(&["list"]);
    let list = String::from_utf8(output.stdout).unwrap();
    assert!(list.contains("jq 1.8.2  [source]"));
    assert!(list.contains("toolbox 1  [toolkit]"));
    let output = lithra(&["plan", "root", "--tree", "--recipes", "tests/fixtures"]);
    let tree = String::from_utf8(output.stdout).unwrap();
    assert!(tree.contains("│   └── leaf 1  [nixpkgs]"));
    assert!(tree.contains("└── leaf 1  [nixpkgs] (shared)"));
}

#[test]
fn invalid_sources_and_ambiguous_edits_fail_before_nix() {
    for (args, reason) in [
        (
            vec![
                "archive",
                "--recipes",
                "tests/fixtures",
                "--set",
                r#"archive.hash="deadbeef""#,
            ],
            "SHA-256",
        ),
        (
            vec![
                "archive",
                "--recipes",
                "tests/fixtures",
                "--set",
                r#"archive.url="file:///tmp/x""#,
            ],
            "HTTPS",
        ),
        (
            vec![
                "toolbox",
                "--set",
                "toolbox.json=false",
                "--set",
                "jq.regex=false",
            ],
            "unused options",
        ),
        (vec!["toolbox", "--set", "jq.regx=false"], "options.regx"),
        (
            vec![
                "toolbox",
                "--set",
                "jq.regex=false",
                "--set",
                "jq.regex=true",
            ],
            "duplicate",
        ),
        (
            vec!["jq", "--set", "jq.regex=false", "--options", "{}"],
            "either",
        ),
    ] {
        let output = lithra(&[&["install"][..], &args].concat());
        assert_eq!(output.status.code(), Some(1));
        assert!(output.stdout.is_empty());
        let err = String::from_utf8(output.stderr).unwrap();
        assert!(err.contains(reason), "{err}");
    }
}

#[test]
fn exported_nix_carries_exact_plan_without_interpolating_recipe_content() {
    let flag = r#"--enable-test='' ${builtins.abort "should stay data"}"#;
    let options = serde_json::json!({"flag": flag}).to_string();
    let args = [
        "archive",
        "--recipes",
        "tests/fixtures",
        "--options",
        &options,
    ];
    let expected = lithra(&[&["plan"][..], &args].concat());
    let exported = lithra(&[&["export"][..], &args].concat());
    let text = String::from_utf8(exported.stdout).unwrap();
    let (_, body) = text.split_once("let planJSON = ''\n").unwrap();
    let (json, adapter) = body.split_once("\n'';\n").unwrap();
    assert!(!json.contains("${") && !json.contains("''"));
    assert!(adapter.contains(include_str!("../src/build.nix")));
    let actual: serde_json::Value = serde_json::from_str(json).unwrap();
    assert_eq!(
        actual["packages"][0]["build"]["Configure"]["configure"][0],
        flag
    );
    assert_eq!(
        actual,
        serde_json::from_slice::<serde_json::Value>(&expected.stdout).unwrap()
    );
}
