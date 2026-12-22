//! Author, test and publish recipes offline from locally generated archives.
#![expect(
    clippy::unwrap_used,
    reason = "Test helpers should stop at the first setup failure"
)]
use base64::{Engine, engine::general_purpose::STANDARD};
use flate2::{Compression, write::GzEncoder};
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};
use tempfile::TempDir;

struct Project(TempDir);

const CONFIGURE: &str = r#"#!/bin/sh
set -eu
for option in "$@"; do
  case "$option" in --prefix=*) prefix=${option#--prefix=} ;; esac
done
cat > Makefile <<MAKE
all:
install:
	mkdir -p "\$(DESTDIR)$prefix/bin"
	cp demo "\$(DESTDIR)$prefix/bin/demo"
	chmod +x "\$(DESTDIR)$prefix/bin/demo"
MAKE
"#;

fn archive(file: &Path, files: &[(&str, &str)]) -> String {
    let mut tar = tar::Builder::new(GzEncoder::new(Vec::new(), Compression::fast()));
    for (name, text) in files {
        let mut header = tar::Header::new_gnu();
        header.set_mode(if *name == "configure" { 0o755 } else { 0o644 });
        header.set_size(text.len().try_into().unwrap());
        header.set_cksum();
        tar.append_data(&mut header, format!("source/{name}"), text.as_bytes())
            .unwrap();
    }
    let data = tar.into_inner().unwrap().finish().unwrap();
    fs::write(file, &data).unwrap();
    format!("sha256-{}", STANDARD.encode(Sha256::digest(&data)))
}

impl Project {
    fn new() -> Self {
        Self(tempfile::tempdir().unwrap())
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.path().join(name)
    }

    fn read(&self, name: &str) -> String {
        fs::read_to_string(self.path(name)).unwrap()
    }

    fn run(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_lithra"))
            .args(args)
            .current_dir(self.0.path())
            .env_remove("LITHRA_SDK")
            .env("LITHRA_HOST_TOOLS", "1")
            .env("HOME", self.0.path())
            .output()
            .unwrap()
    }

    fn ok(&self, args: &[&str]) -> String {
        let output = self.run(args);
        assert!(output.status.success(), "{args:?}: {output:?}");
        String::from_utf8(output.stdout).unwrap()
    }

    fn fails(&self, args: &[&str], reason: &str) {
        let output = self.run(args);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success(), "{args:?} succeeded");
        assert!(stderr.contains(reason), "{args:?}: {stderr}");
    }

    /// Create a configure release whose program prints its version.
    fn release(&self, version: &str) -> String {
        let script = format!("#!/bin/sh\necho demo {version} \"$@\"\n");
        archive(
            &self.path(&format!("demo-{version}.tar.gz")),
            &[("configure", CONFIGURE), ("demo", &script)],
        )
    }

    fn init(&self, name: &str) -> String {
        self.release("1.0");
        self.ok(&[
            "package",
            "init",
            name,
            "--version",
            "1.0",
            "--url",
            "https://example.org/v1.0/demo-1.0.tar.gz",
            "--archive",
            "demo-1.0.tar.gz",
            "--description",
            "Prints a greeting",
            "--offline",
        ])
    }

    fn kit(&self) {
        self.ok(&[
            "package",
            "init",
            "kit",
            "--toolkit",
            "--dependency",
            "demo",
        ]);
    }

    fn publish(&self, name: &str, extra: &[&str]) -> String {
        self.ok(&[&["package", "publish", name, "--offline"], extra].concat())
    }
}

const REGISTRY: &[&str] = &["--recipes", "registry"];

#[test]
fn authors_tests_and_updates_a_recipe() {
    let p = Project::new();
    assert!(p.init("demo").contains("Check that https://example.org"));
    let recipe = p.read("recipes/demo.mr");
    assert!(recipe.contains("f\"https://example.org/v{version}/demo-{version}.tar.gz\""));
    let again = [
        "package",
        "init",
        "demo",
        "--version",
        "1",
        "--url",
        "https://example.org/a",
        "--offline",
    ];
    p.fails(&again, "already exists");
    assert_eq!(p.read("recipes/demo.mr"), recipe);

    let test = [
        "package",
        "test",
        "demo",
        "--offline",
        "--rebuild",
        "--",
        "demo",
        "hi",
    ];
    let output = p.ok(&test);
    assert!(
        output.contains("demo 1.0 hi") && output.contains("Rebuilt all"),
        "{output}"
    );
    p.fails(
        &["package", "test", "demo", "--offline", "--", "sh"],
        "does not provide",
    );

    let update = ["package", "update", "demo", "--version", "2.0", "--offline"];
    p.fails(&update, "Pass a local copy with --archive");
    let hash = p.release("2.0");
    let local = [&update[..], &["--archive", "demo-2.0.tar.gz"]].concat();
    p.fails(
        &[&local[..], &["--sha256", &"0".repeat(64)]].concat(),
        "SHA-256 mismatch",
    );
    assert_eq!(p.read("recipes/demo.mr"), recipe);
    let output = p.ok(&local);
    assert!(output.contains("\"1.0\" -> \"2.0\""), "{output}");
    assert!(p.read("recipes/demo.mr").contains(&hash));
    let output = p.ok(&["package", "test", "demo", "--offline", "--", "demo"]);
    assert!(output.contains("demo 2.0"));
    assert!(p.ok(&local).contains("already pinned"));
}

#[test]
fn updates_refuse_computed_pins_and_missing_versions() {
    let p = Project::new();
    p.init("demo");
    p.release("2.0");
    let update = [
        "package",
        "update",
        "demo",
        "--version",
        "2.0",
        "--offline",
        "--archive",
        "demo-2.0.tar.gz",
    ];
    let original = p.read("recipes/demo.mr");
    let computed = original.replace("version = \"1.0\"", "version = f\"{1}.0\"");
    fs::write(p.path("recipes/demo.mr"), &computed).unwrap();
    p.fails(&update, "Edit it by hand");
    assert_eq!(p.read("recipes/demo.mr"), computed);
    let fixed = original.replace("v{version}/demo-{version}", "latest/demo");
    fs::write(p.path("recipes/demo.mr"), &fixed).unwrap();
    p.fails(&update, "Pass --url");
    p.ok(&[
        &update[..],
        &["--url", "https://example.org/next/demo.tar.gz"],
    ]
    .concat());
    p.kit();
    p.fails(
        &["package", "update", "kit", "--version", "2", "--offline"],
        "no source archive",
    );
}

#[test]
fn a_registry_works_without_the_recipes_that_made_it() {
    let p = Project::new();
    p.init("demo");
    p.kit();
    p.fails(
        &["package", "publish", "kit", "--offline"],
        "--with-dependencies",
    );
    assert!(!p.path("registry/kit.mr").exists() && !p.path("registry/registry.json").exists());
    let output = p.publish("kit", &["--with-dependencies", "--rebuild", "--", "demo"]);
    assert!(output.contains("Published demo 1.0") && output.contains("Published kit 1"));
    assert!(p.publish("kit", &[]).contains("already published"));

    fs::rename(p.path("recipes"), p.path("moved")).unwrap();
    let search = ["package", "search"];
    assert_eq!(
        p.ok(&[&search[..], &["GREETING"]].concat()),
        "demo 1.0  [configure]  Prints a greeting\n"
    );
    assert_eq!(p.ok(&search).lines().count(), 2);
    assert!(
        p.ok(&[&search[..], &["absent"]].concat())
            .contains("No packages match")
    );
    let json: serde_json::Value =
        serde_json::from_str(&p.ok(&[&search[..], &["demo", "--json"]].concat())).unwrap();
    assert_eq!(
        json["demo"]["releases"][0]["source"]["url"],
        "https://example.org/v1.0/demo-1.0.tar.gz"
    );

    let run = [&["run", "kit", "--offline"], REGISTRY, &["--", "demo"]].concat();
    assert_eq!(p.ok(&run), "demo 1.0\n");
    let receipt = fs::read_dir(p.path("registry/versions/kit"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| path.extension().is_some_and(|ext| ext == "json"))
        .unwrap();
    p.ok(&["verify", receipt.to_str().unwrap()]);
}

#[test]
fn releases_are_immutable_and_damage_is_reported() {
    let p = Project::new();
    p.init("demo");
    p.publish("demo", &[]);
    let first = p.read("registry/demo.mr");
    let edited = first.replace("Prints a greeting", "Says hello");
    fs::write(p.path("recipes/demo.mr"), &edited).unwrap();
    p.fails(
        &["package", "publish", "demo", "--offline"],
        "pass --revise",
    );
    assert_eq!(p.read("registry/demo.mr"), first);
    p.publish("demo", &["--revise"]);
    assert_eq!(p.read("registry/demo.mr"), edited);

    // Publishing the first recipe again restores it.
    fs::write(p.path("recipes/demo.mr"), &first).unwrap();
    p.publish("demo", &[]);
    let recipes = fs::read_dir(p.path("registry/versions/demo"))
        .unwrap()
        .filter(|entry| entry.as_ref().unwrap().path().extension().unwrap() == "mr");
    assert_eq!(recipes.count(), 2);

    let index = p.read("registry/registry.json");
    fs::write(p.path("registry/demo.mr"), &edited).unwrap();
    p.fails(&["package", "search"], "does not match registry.json");
    p.kit();
    p.fails(
        &["package", "publish", "kit", "--offline"],
        "does not match",
    );
    assert_eq!(p.read("registry/registry.json"), index);

    // An interrupted publish leaves the new recipe beside the old index. Repeating it finishes.
    fs::write(p.path("recipes/demo.mr"), &edited).unwrap();
    p.publish("demo", &[]);
    assert!(p.ok(&["package", "search"]).contains("Says hello"));
}

#[test]
fn failed_tests_publish_nothing() {
    let p = Project::new();
    p.init("demo");
    fs::create_dir(p.path("mine")).unwrap();
    fs::write(p.path("mine/notes"), "keep").unwrap();
    let publish = ["package", "publish", "demo", "--offline"];
    p.fails(
        &[&publish[..], &["--registry", "mine"]].concat(),
        "is not empty",
    );
    p.fails(
        &[&publish[..], &["--", "missing"]].concat(),
        "does not provide",
    );
    fs::write(
        p.path("recipes/demo.mr"),
        p.read("recipes/demo.mr")
            .replace("::Configure(", "::Cargo("),
    )
    .unwrap();
    assert!(!p.run(&publish).status.success());
    assert!(!p.path("registry").exists());
    assert_eq!(fs::read_dir(p.path("mine")).unwrap().count(), 1);
}

#[test]
fn detects_build_systems_and_explains_unsupported_ones() {
    let p = Project::new();
    let init = |name: &str, files: &[(&str, &str)], extra: &[&str]| {
        archive(&p.path("source.tar.gz"), files);
        let args = [
            "package",
            "init",
            name,
            "--version",
            "1.2",
            "--url",
            "https://example.org/a.tar.gz",
            "--archive",
            "source.tar.gz",
            "--offline",
        ];
        let output = p.run(&[&args[..], extra].concat());
        let stderr = String::from_utf8(output.stderr).unwrap();
        (output.status.success(), stderr)
    };
    let cargo = (
        "Cargo.toml",
        "[package]\nname = \"tool-cli\"\n[[bin]]\nname = \"tool\"\n",
    );
    let lock = ("Cargo.lock", "");
    let (ok, stderr) = init("tool", &[cargo, lock], &["--feature", "tls"]);
    assert!(ok, "{stderr}");
    let recipe = p.read("recipes/tool.mr");
    assert!(recipe.contains("binary: \"tool\"") && recipe.contains("features: [\"tls\"]"));

    let module = ("go.mod", "module example.org/greet/v2\n\ngo 1.27\n");
    let main = ("main.go", "package main\n");
    let (ok, stderr) = init("greet", &[module, main], &["--ldflags", "-s -w"]);
    assert!(ok, "{stderr}");
    let recipe = p.read("recipes/greet.mr");
    assert!(recipe.contains("binary: \"greet\"") && recipe.contains("ldflags: \"-s -w\""));

    for (files, extra, reason) in [
        (&[cargo][..], &[][..], "need a Cargo.lock"),
        (&[module], &[], "need a main package"),
        (&[("CMakeLists.txt", "")], &[], "CMake project"),
        (&[("meson.build", "")], &[], "Meson project"),
        (&[("configure.ac", "")], &[], "release archive"),
        (&[cargo, lock, module, main], &[], "several build systems"),
        (&[cargo, lock], &["--build", "go"], "no go.mod"),
        (&[cargo, lock], &["--configure=--x"], "does not apply"),
        (&[cargo, lock], &["--dependency", "absent"], "absent.mr"),
        (&[cargo, lock], &["--description", "a\nb"], "single line"),
    ] {
        let (ok, stderr) = init("bad", files, extra);
        assert!(!ok && stderr.contains(reason), "{reason}: {stderr}");
        assert!(!p.path("recipes/bad.mr").exists());
    }
    let (ok, stderr) = init("../bad", &[cargo, lock], &[]);
    assert!(!ok && stderr.contains("invalid package name"));
    fs::write(p.path("plain.tar.gz"), "not an archive").unwrap();
    p.fails(
        &[
            "package",
            "init",
            "bad",
            "--version",
            "1",
            "--url",
            "https://example.org/a",
            "--archive",
            "plain.tar.gz",
        ],
        "expected a .tar.gz",
    );
}

#[test]
fn makefile_package_from_bzip2_builds_offline_and_exports_its_notice() {
    use std::io::Read as _;
    let p = Project::new();
    archive(
        &p.path("src.gz"),
        &[
            (
                "Makefile",
                "all:\n\tprintf '#!/bin/sh\\necho $(GREETING)\\n' > demo\n\tchmod +x demo\n",
            ),
            ("LICENSE", "example license"),
        ],
    );
    let gz = fs::File::open(p.path("src.gz")).unwrap();
    let mut bz =
        bzip2::read::BzEncoder::new(flate2::read::GzDecoder::new(gz), bzip2::Compression::fast());
    let mut bytes = Vec::new();
    bz.read_to_end(&mut bytes).unwrap();
    fs::write(p.path("release"), bytes).unwrap();
    p.ok(&[
        "package",
        "init",
        "demo",
        "--version",
        "1",
        "--url",
        "https://example.org/demo.tar.bz2",
        "--archive",
        "release",
        "--make-arg",
        "GREETING=hello",
        "--offline",
    ]);
    let recipe = p.read("recipes/demo.mr");
    assert!(recipe.contains("Build::Make("));
    let report = p.ok(&[
        "package",
        "test",
        "demo",
        "--offline",
        "--rebuild",
        "--",
        "demo",
    ]);
    assert!(report.contains("hello"), "{report}");
    p.ok(&[
        "export",
        "demo",
        "--recipes",
        "recipes",
        "--offline",
        "-o",
        "tools.tar.gz",
    ]);
    let file = fs::File::open(p.path("tools.tar.gz")).unwrap();
    let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(file));
    tar.unpack(p.path("exported")).unwrap();
    assert_eq!(
        p.read("exported/share/lithra/licenses/demo/LICENSE"),
        "example license"
    );
    for path in [
        "../other",
        "/bin/demo",
        "bin/../demo",
        "share/lithra/plan.json",
    ] {
        fs::write(p.path("recipes/demo.mr"), recipe.replace("bin/demo", path)).unwrap();
        p.fails(&["plan", "demo", "--recipes", "recipes"], "invalid make");
    }
}
