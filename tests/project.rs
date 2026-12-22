use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

#[allow(clippy::expect_used, reason = "test harness requires the compiled CLI")]
fn cli(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_lithra"))
        .current_dir(dir)
        .env_clear()
        .args(args)
        .output()
        .expect("launch lithra")
}

fn ok(dir: &Path, args: &[&str]) -> String {
    let output = cli(dir, args);
    assert!(
        output.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

#[test]
fn preview_a_project_without_a_store_or_sdk() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    ok(dir, &["init"]);
    let initial = ok(dir, &["plan"]);
    assert!(initial.contains("oniguruma"));
    assert!(initial.contains("0/2 present locally"));
    fs::write(dir.join("before.json"), ok(dir, &["plan", "--json"])).unwrap();
    let preview = ok(dir, &["add", "--dry-run", "jq", "ripgrep", "fd"]);
    assert_eq!(ok(dir, &["plan"]), initial);
    let change = ok(dir, &["add", "jq", "ripgrep", "fd"]);
    assert_eq!(change, preview);
    assert!(change.contains("3 added"));
    assert_eq!(ok(dir, &["plan", "--against", "before.json"]), change);
    assert_eq!(ok(dir, &["why", "pcre2"]).trim(), "dev -> ripgrep -> pcre2");
    assert!(ok(dir, &["dev", "--plan"]).contains("task  hello"));
    assert!(ok(dir, &["add", "fd"]).contains("already selected"));
    assert!(!dir.join(".lithra").exists());
}

#[test]
fn rejected_changes_leave_the_source_intact() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    ok(dir, &["init"]);
    let path = dir.join("dev.mr");
    let original = fs::read_to_string(&path).unwrap();
    let typo = cli(dir, &["add", "fd", "jqq"]);
    assert!(!typo.status.success());
    assert!(String::from_utf8_lossy(&typo.stderr).contains("did you mean `jq`"));
    assert_eq!(fs::read_to_string(&path).unwrap(), original);
    let complex = original
        .replace(
            "    lithra.Dev(",
            "    let tools = [\"jq\"]\n    lithra.Dev(",
        )
        .replace("packages: [\"jq\"]", "packages: tools");
    fs::write(&path, &complex).unwrap();
    ok(dir, &["plan"]);
    let edit = cli(dir, &["add", "fd"]);
    assert!(!edit.status.success());
    assert!(String::from_utf8_lossy(&edit.stderr).contains("edit packages manually"));
    assert_eq!(fs::read_to_string(&path).unwrap(), complex);
}

#[test]
fn explains_a_dependency_and_its_removal_before_building() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    assert_eq!(
        ok(dir, &["why", "oniguruma", "--root", "toolbox"]).trim(),
        "toolbox -> jq -> oniguruma"
    );
    fs::write(dir.join("old.json"), ok(dir, &["plan", "toolbox"])).unwrap();
    let delta = ok(
        dir,
        &[
            "plan",
            "toolbox",
            "--set",
            "jq.regex=false",
            "--against",
            "old.json",
        ],
    );
    assert!(delta.contains("1 removed, 2 may rebuild, 5 unchanged"));
    assert!(delta.contains("~ toolbox (via jq)"));
    assert!(
        !cli(dir, &["plan", "jq", "--against", "old.json"])
            .status
            .success()
    );
    assert!(!dir.join(".lithra").exists());
}

#[test]
fn distinguishes_guest_packages_from_native_packages() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let results = ok(dir, &["search", "jq"]);
    assert!(results.contains("dev.mr     jq"));
    assert!(results.contains("system.mr  jq"));
    ok(dir, &["init"]);
    ok(dir, &["add", "git", "python3", "curl"]);
    let guest = cli(dir, &["add", "busybox"]);
    assert!(!guest.status.success());
    assert!(String::from_utf8_lossy(&guest.stderr).contains("lithra os search busybox"));
    assert!(!dir.join(".lithra").exists());
}

#[test]
fn a_missing_sdk_explains_both_setup_choices() {
    let temp = tempfile::tempdir().unwrap();
    let result = cli(temp.path(), &["doctor"]);
    assert!(!result.status.success());
    let error = String::from_utf8_lossy(&result.stderr);
    assert!(error.contains("LITHRA_SDK") && error.contains("cache add"));
}

#[test]
fn offline_catalog_covers_every_native_recipe() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::write(dir.join("dev.mr"), include_str!("../examples/catalog.mr")).unwrap();
    let plan = ok(dir, &["plan", "--json"]);
    let plan: serde_json::Value = serde_json::from_str(&plan).unwrap();
    let packages = plan["packages"].as_array().unwrap();
    for entry in fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/src/recipes")).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_stem().unwrap().to_str().unwrap();
        if !matches!(name, "forge" | "system") {
            assert!(
                packages.iter().any(|pkg| pkg["name"] == name),
                "add {name} to examples/catalog.mr"
            );
        }
    }
    assert!(ok(dir, &["search", "pkg-config"]).contains("dev.mr     pkgconf"));
    assert!(ok(dir, &["search", "sha256sum"]).contains("dev.mr     coreutils"));
    assert!(!dir.join(".lithra").exists());
}

#[test]
fn eslint_plan_counts_registry_inputs_and_validates_the_catalog_lock() {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    use sha2::{Digest as _, Sha256};

    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::write(
        dir.join("dev.mr"),
        "import lithra\npub pure fn dev() -> lithra.Dev { lithra.Dev(packages: [\"eslint\"]) }",
    )
    .unwrap();
    let plan = ok(dir, &["plan"]);
    assert!(plan.contains("0/79 present locally"), "{plan}");
    let lock = include_bytes!("../src/locks/eslint.json");
    let digest = format!("sha256-{}", STANDARD.encode(Sha256::digest(lock)));
    assert!(ok(dir, &["plan", "--json"]).contains(&digest));
    for name in ["npm", "nodejs"] {
        fs::write(
            dir.join(format!("{name}.mr")),
            lithra::bundled_recipe(name).unwrap(),
        )
        .unwrap();
    }
    let source = lithra::bundled_recipe("eslint").unwrap();
    for (recipe, message) in [
        (source.replace(&digest, "unknown"), "unknown npm lock"),
        (source.replace("10.17.0", "0.1.0"), "lock is for version"),
        (
            source.replace(", \"npm\"", ""),
            "requires a Node recipe with npm",
        ),
    ] {
        fs::write(dir.join("eslint.mr"), recipe).unwrap();
        let out = cli(dir, &["plan", "eslint", "--recipes", "."]);
        assert!(!out.status.success());
        assert!(
            String::from_utf8_lossy(&out.stderr).contains(message),
            "{out:?}"
        );
    }
    assert!(!dir.join(".lithra").exists());
}

#[test]
fn typescript_uses_source_built_go_and_no_node_runtime() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::write(
        dir.join("dev.mr"),
        "import lithra\npub pure fn dev() -> lithra.Dev { lithra.Dev(packages: [\"typescript\"]) }",
    )
    .unwrap();
    let plan = ok(dir, &["plan", "typescript"]);
    let plan: serde_json::Value = serde_json::from_str(&plan).unwrap();
    let packages = plan["packages"].as_array().unwrap();
    assert_eq!(
        packages
            .iter()
            .map(|p| p["name"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["go-bootstrap", "go-toolchain", "typescript"]
    );
    let compiler = packages.last().unwrap();
    assert!(compiler["version"].as_str().unwrap().starts_with("7."));
    let module = &compiler["build"]["Go"];
    assert_eq!(module["binary"], "tsc");
    assert_eq!(module["directory"], "tsc/cmd/tsc");
    let pins = module["proxy"].as_object().unwrap();
    assert!(!pins.is_empty());
    for name in pins.keys() {
        let (stem, ext) = name.rsplit_once('.').unwrap();
        let other = if ext == "zip" { "mod" } else { "zip" };
        assert!(pins.contains_key(&format!("{stem}.{other}")));
    }
    let count = packages.len().checked_add(pins.len()).unwrap();
    assert!(ok(dir, &["plan"]).contains(&format!("0/{count} present locally")));
    assert!(!dir.join(".lithra").exists());
}
