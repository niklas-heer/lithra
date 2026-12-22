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
        (&[("package.json", "{}")], &[], "package.json bin"),
        (
            &[("package.json", r#"{"bin":{"x":"../escape"}}"#)],
            &[],
            "entry path",
        ),
        (
            &[("package.json", r#"{"bin":{"a":"x","b":"y"}}"#)],
            &[],
            "--binary",
        ),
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
                "all: prepared\n\tprintf '#!/bin/sh\\necho $(GREETING)\\n' > demo\n\tchmod +x demo\n",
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
    fs::write(
        p.path("recipes/demo.mr"),
        recipe.replace(
            "args: [",
            r#"prepare: ["touch", "prepared"],
        args: ["-f", "Makefile", "#,
        ),
    )
    .unwrap();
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

#[test]
fn out_of_tree_projects_pin_their_tool_inputs() {
    let p = Project::new();
    archive(
        &p.path("project.tgz"),
        &[
            ("Makefile", "all:\n\tfalse\n"),
            ("meson.build", "project('tool', 'c')"),
            ("CMakeLists.txt", "project(tool)"),
        ],
    );
    for (name, method) in [("cmake", "CMake"), ("meson", "Meson")] {
        let package = format!("demo-{name}");
        p.ok(&[
            "package",
            "init",
            &package,
            "--build",
            name,
            "--configure=-Danswer=42",
            "--version",
            "1",
            "--url",
            "https://example.org/project-1.tgz",
            "--archive",
            "project.tgz",
            "--offline",
        ]);
        let recipe = p.read(&format!("recipes/{package}.mr"));
        assert!(recipe.contains(&format!("Build::{method}(source)")));
        assert!(recipe.contains(r#"configure: ["-Danswer=42"]"#));
        let tree = p.ok(&["plan", &package, "--recipes", "recipes", "--tree"]);
        if name == "meson" {
            for dep in ["meson", "python3", "sqlite3", "zlib"] {
                assert!(tree.contains(&format!("{dep} ")), "{tree}");
                assert!(p.path(&format!("recipes/{dep}.mr")).is_file());
            }
        }
    }
}

#[test]
fn node_selects_the_command_and_refuses_a_moved_entry_on_update() {
    let p = Project::new();
    archive(
        &p.path("cli.tgz"),
        &[
            (
                "package.json",
                r#"{"bin":{"tool":"./bin/cli.js","other":"other.js"}}"#,
            ),
            ("bin/cli.js", "process.exit(0)"),
        ],
    );
    p.ok(&[
        "package",
        "init",
        "demo",
        "--version",
        "1",
        "--binary",
        "tool",
        "--url",
        "https://example.org/cli-1.tgz",
        "--archive",
        "cli.tgz",
        "--offline",
    ]);
    let text = p.read("recipes/demo.mr");
    assert!(text.contains(r#"entry: "bin/cli.js""#));
    assert!(text.contains(r#"dependencies: ["nodejs"]"#));
    let runtime = p.read("recipes/nodejs.mr");
    archive(
        &p.path("cli.tgz"),
        &[
            (
                "package.json",
                r#"{"name":"@team/different","bin":"other.js"}"#,
            ),
            ("other.js", "process.exit(1)"),
        ],
    );
    p.fails(
        &[
            "package",
            "update",
            "demo",
            "--version",
            "2",
            "--archive",
            "cli.tgz",
            "--offline",
        ],
        "moved",
    );
    assert_eq!(text, p.read("recipes/demo.mr"));
    p.ok(&[
        "package",
        "init",
        "another",
        "--version",
        "2",
        "--url",
        "https://example.org/cli-2.tgz",
        "--archive",
        "cli.tgz",
        "--offline",
    ]);
    assert!(
        p.read("recipes/another.mr")
            .contains(r#"binary: "different""#)
    );
    assert_eq!(runtime, p.read("recipes/nodejs.mr"));
}

#[test]
fn node_cli_carries_its_declared_runtime_and_requires_vendored_modules() {
    // A small interpreter fixture makes runtime selection visible without building V8.
    let p = Project::new();
    archive(
        &p.path("node.tgz"),
        &[(
            "Makefile",
            "all:\n\tprintf '#!/bin/sh\\ncat \"$$1\"\\necho \"$$2\"\\n' >node\n\tchmod +x node\n",
        )],
    );
    p.ok(&[
        "package",
        "init",
        "nodejs",
        "--binary",
        "node",
        "--version",
        "1",
        "--url",
        "https://example.org/node-1.tgz",
        "--archive",
        "node.tgz",
        "--offline",
    ]);
    let runtime = p.read("recipes/nodejs.mr");
    let manifest = (
        "package.json",
        r#"{"bin":{"tool":"cli.js"},"dependencies":{"@team/lib":"1"}}"#,
    );
    for name in ["missing", "complete"] {
        let mut files = vec![manifest, ("cli.js", "declared interpreter\n")];
        if name == "complete" {
            files.push(("node_modules/@team/lib/package.json", "{}"));
        }
        archive(&p.path("tool.tgz"), &files);
        p.ok(&[
            "package",
            "init",
            name,
            "--version",
            "1",
            "--url",
            "https://example.org/tool-1.tgz",
            "--archive",
            "tool.tgz",
            "--offline",
        ]);
    }
    assert_eq!(runtime, p.read("recipes/nodejs.mr"));
    p.fails(
        &["package", "test", "missing", "--offline"],
        "missing Node.js dependency",
    );
    let out = p.ok(&[
        "package",
        "test",
        "complete",
        "--offline",
        "--",
        "tool",
        "two words",
    ]);
    assert!(out.contains("declared interpreter\ntwo words"), "{out}");
}

#[test]
fn npm_inputs_are_pinned_checked_and_never_implicitly_executed() {
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    use serde_json::json;
    use sha2::Sha512;
    let p = Project::new();
    // These local tool recipes let the receipt path inspect all sources without an SDK.
    for name in ["nodejs", "npm"] {
        archive(&p.path("tool.tgz"), &[("Makefile", "all:\n\tfalse\n")]);
        p.ok(&[
            "package",
            "init",
            name,
            "--version",
            "1",
            "--url",
            "https://example.org/tool.tgz",
            "--archive",
            "tool.tgz",
            "--offline",
        ]);
    }
    let integrity = format!("sha512-{}", STANDARD.encode(Sha512::digest(b"original")));
    let url = "https://registry.npmjs.org/answer/-/answer-1.0.0.tgz";
    let install = |name: &str, file: &str, lock: serde_json::Value| {
        archive(
            &p.path("project.tgz"),
            &[
                ("package.json", r#"{"bin":{"tool":"cli.js"}}"#),
                ("cli.js", "console.log(42)"),
                (file, &lock.to_string()),
            ],
        );
        p.ok(&[
            "package",
            "init",
            name,
            "--version",
            "1",
            "--url",
            "https://example.org/project.tgz",
            "--archive",
            "project.tgz",
            "--offline",
        ]);
        assert!(
            p.read(&format!("recipes/{name}.mr"))
                .contains(r#"dependencies: ["nodejs", "npm"]"#)
        );
    };
    for (name, file, version) in [
        ("locked", "package-lock.json", 3),
        ("shrunk", "npm-shrinkwrap.json", 2),
    ] {
        install(
            name,
            file,
            json!({"lockfileVersion":version,"packages":{
                "":{}, "node_modules/dev":{"dev":true}, "node_modules/mac":{"optional":true,"os":["darwin"]},
                "node_modules/scope/node_modules/answer":{"resolved":url,"integrity":integrity}
            }}),
        );
        let args = ["package", "test", name, "--offline"];
        p.fails(&args, &format!("offline: missing source {url}"));
        let key = URL_SAFE_NO_PAD.encode(Sha256::digest(&integrity));
        let cached = p.path(&format!(".lithra/downloads/{key}"));
        fs::write(&cached, b"tampered").unwrap();
        p.fails(&args, "SHA-512 mismatch");
        fs::remove_file(cached).unwrap();
    }
    for (name, dep, error) in [
        ("unhashed", json!({"resolved":url}), "integrity"),
        (
            "weak",
            json!({"resolved":url,"integrity":"sha1-legacy"}),
            "integrity",
        ),
        (
            "linked",
            json!({"link":true,"resolved":"../local"}),
            "Workspace",
        ),
        (
            "untrusted",
            json!({"resolved":"https://registry.npmjs.org.invalid/pkg.tgz","integrity":integrity}),
            "registry tarball",
        ),
    ] {
        install(
            name,
            "package-lock.json",
            json!({"lockfileVersion":3,"packages":{"":{},"node_modules/answer":dep}}),
        );
        p.fails(&["package", "test", name, "--offline"], error);
    }
    install("native", "binding.gyp", json!({"targets":[]}));
}

#[test]
fn adding_a_lock_on_update_requires_the_new_tool_dependency() {
    let p = Project::new();
    let pkg = ("package.json", r#"{"bin":{"cmd":"cli.js"}}"#);
    archive(&p.path("tool.tgz"), &[pkg, ("cli.js", "")]);
    p.ok(&[
        "package",
        "init",
        "tool",
        "--version",
        "1",
        "--url",
        "https://example.org/tool-1.tgz",
        "--archive",
        "tool.tgz",
        "--offline",
    ]);
    let before = p.read("recipes/tool.mr");
    archive(
        &p.path("tool.tgz"),
        &[
            pkg,
            ("cli.js", ""),
            (
                "package-lock.json",
                r#"{"lockfileVersion":3,"packages":{"":{}}}"#,
            ),
        ],
    );
    p.fails(
        &[
            "package",
            "update",
            "tool",
            "--version",
            "2",
            "--archive",
            "tool.tgz",
            "--offline",
        ],
        "needs npm",
    );
    assert_eq!(before, p.read("recipes/tool.mr"));
}

#[test]
fn go_proxy_pins_fail_closed_before_compilation() {
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    let p = Project::new();
    archive(
        &p.path("cmd.tgz"),
        &[
            ("go.mod", "module example.org/cmd\n\ngo 1.23\n"),
            ("main.go", "package main\nfunc main() {}\n"),
        ],
    );
    p.ok(&[
        "package",
        "init",
        "cmd",
        "--version",
        "1",
        "--url",
        "https://example.org/cmd.tgz",
        "--archive",
        "cmd.tgz",
        "--offline",
    ]);
    let path = p.path("recipes/cmd.mr");
    let original = p.read("recipes/cmd.mr");
    let pin = format!("sha256-{}", STANDARD.encode(Sha256::digest(b"original")));
    let key = "example.org/tool/@v/v1.0.0.zip";
    let recipe = original.replace(
        "binary:",
        &format!("proxy: [\"{key}\": \"{pin}\"], directory: \"cmd/tool\", binary:"),
    );
    for (from, to, message) in [
        ("cmd/tool", "../tool", "invalid Go command directory"),
        (key, "../bad/@v/v1.zip", "invalid Go proxy path"),
        (key, "a/@v/v1.zip/other.mod", "invalid Go proxy path"),
        (pin.as_str(), "bad", "expected a SHA-256 hash"),
    ] {
        fs::write(&path, recipe.replace(from, to)).unwrap();
        p.fails(&["plan", "cmd", "--recipes", "recipes"], message);
    }
    fs::write(&path, recipe).unwrap();
    let args = ["package", "test", "cmd", "--offline"];
    p.fails(
        &args,
        &format!("offline: missing source https://proxy.golang.org/{key}"),
    );
    let cached = URL_SAFE_NO_PAD.encode(Sha256::digest(&pin));
    fs::write(p.path(&format!(".lithra/downloads/{cached}")), b"changed").unwrap();
    p.fails(&args, "SHA-256 mismatch");
}
