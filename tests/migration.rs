//! Convert Nix development shells through the real CLI, without Nix or a store.
#![expect(
    clippy::unwrap_used,
    reason = "Test helpers should stop at the first setup failure"
)]
use std::{
    fs,
    path::PathBuf,
    process::{Command, Output},
};
use tempfile::TempDir;

struct Project(TempDir);

impl Project {
    fn new(flake: &str) -> Self {
        let project = Self(tempfile::tempdir().unwrap());
        fs::write(project.path("flake.nix"), flake).unwrap();
        project
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.path().join(name)
    }

    /// An empty PATH shows that no Nix or shell command runs.
    fn run(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_lithra"))
            .args(args)
            .current_dir(self.0.path())
            .env("HOME", self.0.path())
            .env("PATH", "")
            .output()
            .unwrap()
    }

    fn ok(&self, args: &[&str]) -> (String, String) {
        let output = self.run(args);
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert!(output.status.success(), "{args:?}: {stderr}");
        (String::from_utf8(output.stdout).unwrap(), stderr)
    }

    fn fails(&self, args: &[&str], reason: &str) {
        let output = self.run(args);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success(), "{args:?} succeeded");
        assert!(stderr.contains(reason), "{args:?}: {stderr}");
        assert!(!self.path("dev.mr").exists());
    }

    fn converts(&self, args: &[&str], packages: &str) -> String {
        let args = [&["migrate", "--dry-run", "--system", "x86_64-linux"], args].concat();
        let (text, notes) = self.ok(&args);
        assert!(text.contains(&format!("packages: {packages},")), "{text}");
        notes
    }
}

const FLAKE: &str = r#"{
  description = "Demo"; # mkShell { packages = [ pkgs.bat ]; }
  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
  inputs.flake-utils.url = "github:numtide/flake-utils";
  outputs = { self, nixpkgs, flake-utils, ... }:
    flake-utils.lib.eachDefaultSystem (system:
      let
        pkgs = import nixpkgs { inherit system; };
        search = with pkgs; [ ripgrep fd ];
        hello = pkgs.writeShellScriptBin "hello" ''
          name=''${1:-"you"}
          printf 'Hello, %s\n' "$name"
        '';
      in {
        devShells.default = pkgs.mkShell {
          packages = search ++ [ pkgs.jq pkgs.nodejs_99 hello ]
            ++ pkgs.lib.optionals pkgs.stdenv.isDarwin [ pkgs.libiconv ]
            ++ pkgs.lib.optional pkgs.stdenv.isLinux pkgs.gnumake;
          nativeBuildInputs = [ (pkgs.python3.withPackages (p: [ p.requests ])) pkgs.jq ];
          API_TOKEN = "do-not-print";
          shellHook = ''
            touch executed
          '';
        };
      });
}
"#;

#[test]
fn converts_a_flake_and_lists_manual_work() {
    let p = Project::new(FLAKE);
    let before = fs::read(p.path("flake.nix")).unwrap();
    let (stdout, stderr) = p.ok(&["migrate", "--system", "x86_64-linux"]);
    let recipe = fs::read_to_string(p.path("dev.mr")).unwrap();
    assert!(
        recipe.contains(r#"packages: ["ripgrep", "fd", "jq", "make"]"#),
        "{recipe}"
    );
    for item in ["nodejs_99", "withPackages", "API_TOKEN", "shellHook"] {
        assert!(stderr.contains(item), "{stderr}");
        assert!(recipe.contains(item), "{recipe}");
    }
    assert!(
        stderr.contains("flake.nix:16: no recipe for nodejs_99"),
        "{stderr}"
    );
    assert!(!format!("{stdout}{stderr}{recipe}").contains("do-not-print"));
    assert!(!recipe.contains("libiconv"));
    assert!(
        stdout.contains("Packages: 4. Tasks: 1. Manual items: 4."),
        "{stdout}"
    );

    let (plan, _) = p.ok(&["dev", "--plan"]);
    assert!(
        plan.contains("ripgrep") && plan.contains("task  hello"),
        "{plan}"
    );
    assert_eq!(fs::read(p.path("flake.nix")).unwrap(), before);
    assert!(!p.path("executed").exists() && !p.path(".lithra").exists());
}

#[test]
fn converted_scripts_receive_appended_arguments() {
    let p = Project::new(FLAKE);
    let (text, _) = p.ok(&["migrate", "--dry-run"]);
    let line = text
        .lines()
        .find(|l| l.contains("name: \"hello\""))
        .unwrap();
    // This script uses only escapes that JSON and Morrow write the same way.
    let (_, command) = line.split_once("command: ").unwrap();
    let command: Vec<String> = serde_json::from_str(command.strip_suffix("),").unwrap()).unwrap();
    let run = |extra: &[&str]| {
        let output = Command::new(&command[0])
            .args(&command[1..])
            .args(extra)
            .output()
            .unwrap();
        String::from_utf8(output.stdout).unwrap()
    };
    assert_eq!(run(&[]), "Hello, you\n");
    assert_eq!(run(&["Ada"]), "Hello, Ada\n");
}

#[test]
fn existing_files_and_failed_conversions_are_left_alone() {
    let p = Project::new(FLAKE);
    p.fails(&["migrate", "--strict"], "Nothing was written");
    p.fails(&["migrate", "absent.nix"], "absent.nix");
    fs::write(p.path("mine.mr"), "mine").unwrap();
    p.fails(&["migrate", "-o", "mine.mr"], "already exists");
    assert_eq!(fs::read(p.path("mine.mr")).unwrap(), b"mine");
    std::os::unix::fs::symlink("nowhere", p.path("link.mr")).unwrap();
    p.fails(&["migrate", "-o", "link.mr"], "already exists");
    assert!(!p.path("nowhere").exists());
}

#[test]
fn reads_common_flake_layouts() {
    // A system helper that passes its own pkgs argument.
    let p = Project::new(
        r"{ outputs = { self, nixpkgs }: let
          systems = [ ''x86_64-linux'' ];
          each = f: nixpkgs.lib.genAttrs systems (system: f { pkgs = import nixpkgs { inherit system; }; });
        in { devShells = each ({ pkgs }: { default = pkgs.mkShellNoCC { packages = with pkgs; [ jq bat ]; }; }); }; }",
    );
    p.converts(&["--strict"], r#"["jq", "bat"]"#);

    // Explicit systems, named packages and inherited attributes.
    let p = Project::new(
        r#"{ outputs = inputs: let
          linux = inputs.nixpkgs.legacyPackages.x86_64-linux;
          mac = inputs.nixpkgs.legacyPackages."aarch64-darwin";
          inherit (linux) mkShell;
        in {
          devShells.x86_64-linux = rec {
            default = mkShell { buildInputs = builtins.attrValues { inherit (linux) jq sqlite; }; };
            ci = linux.mkShell.override { stdenv = linux.clangStdenv; } { packages = [ linux.gnutar.out ]; };
          };
          devShells.aarch64-darwin.default = mac.mkShell { packages = [ mac.fzf ]; };
        }; }"#,
    );
    p.converts(&[], r#"["jq", "sqlite3"]"#);
    p.converts(&["--shell", "ci"], r#"["tar"]"#);
    p.fails(
        &["migrate", "--system", "x86_64-linux", "--shell", "docs"],
        "default, ci",
    );
    p.fails(
        &["migrate", "--system", "riscv64-linux"],
        "no development shell for riscv64-linux",
    );
    let (text, _) = p.ok(&["migrate", "--dry-run", "--system", "aarch64-darwin"]);
    assert!(text.contains(r#"packages: ["fzf"]"#));

    // flake-parts, a shared base and an application script.
    let p = Project::new(
        r#"{ outputs = inputs@{ flake-parts, ... }: flake-parts.lib.mkFlake { inherit inputs; } {
          perSystem = { pkgs, lib, ... }: let base = { packages = [ pkgs.jq ]; name = "x"; }; in {
            devShells.default = pkgs.mkShell (base // { packages = base.packages ++ [
              (pkgs.writeShellApplication { name = "lint"; runtimeInputs = [ pkgs.ripgrep ]; text = "rg TODO"; })
            ]; });
          };
        }; }"#,
    );
    p.converts(&["--strict"], r#"["jq", "ripgrep"]"#);

    // A helper that returns pkgs in a set.
    let p = Project::new(
        "{ outputs = { self, x }: let make = s: x s; in { devShells = f (s: let e = make s; in { default = e.pkgs.mkShell { packages = [ e.tool e.pkgs.jq ]; }; }); }; }",
    );
    let notes = p.converts(&[], r#"["jq"]"#);
    assert!(notes.contains("computed package `e.tool`"), "{notes}");

    // A separate shell.nix.
    let p = Project::new("{ }");
    fs::write(
        p.path("shell.nix"),
        "{ pkgs ? import <nixpkgs> { } }: with pkgs; mkShell { packages = [ gnused gawk ]; }",
    )
    .unwrap();
    p.converts(&["shell.nix", "--strict"], r#"["sed", "gawk"]"#);
}

#[test]
fn unsupported_files_explain_the_problem() {
    for (flake, reason) in [
        (
            "{ outputs = { self }: { packages = { }; }; }",
            "no nixpkgs mkShell found",
        ),
        (
            "{ outputs = { devshell, ... }: { devShells.default = devshell.mkShell { packages = [ ]; }; }; }",
            "no nixpkgs mkShell found",
        ),
        (
            "{ outputs = { pkgs }: { devShell = pkgs.mkShell { packages = [ pkgs.nodejs_99 ]; }; }; }",
            "nothing was written",
        ),
        (
            "{ outputs = { nixpkgs, ... }: { devShells = f nixpkgs.x ./nix/shell.nix { }; }; }",
            "refer to ./nix/shell.nix",
        ),
        ("{ outputs =\n [ ; }", "flake.nix: line 2"),
        ("{ outputs = let a = a; in a; }", "no nixpkgs mkShell found"),
        (
            "{ outputs = { pkgs }: { devShell = pkgs.mkShell (let a = a ++ a; in { packages = a; }); }; }",
            "too complex to convert",
        ),
    ] {
        Project::new(flake).fails(&["migrate"], reason);
    }
    let deep = format!("{{ outputs = {}1; }}", "(".repeat(50_000));
    Project::new(&deep).fails(&["migrate"], "nested too deeply");
}

#[test]
fn names_come_from_the_source_and_never_become_code() {
    let p = Project::new(
        "{ outputs = { pkgs }: { devShell = pkgs.mkShell { packages = [ pkgs.jq pkgs.\"x\\n import evil\" (pkgs.writeShellScriptBin \"../up\" \"a\") (pkgs.writeShellScriptBin \"quotes\" \"echo \\\"a\\\\b\\\" \\t #\") ]; }; }; }",
    );
    let (text, stderr) = p.ok(&["migrate", "--dry-run"]);
    assert!(
        text.lines()
            .all(|line| !line.trim_start().starts_with("import evil"))
    );
    assert!(stderr.contains("invalid or repeated name"), "{stderr}");
    assert!(text.contains(r#""echo \"a\\b\" \t #""#), "{text}");
}

#[test]
fn custom_recipes_extend_the_matches() {
    let p = Project::new(
        "{ outputs = { pkgs }: { devShell = pkgs.mkShell { packages = with pkgs; [ hello jq ]; }; }; }",
    );
    fs::create_dir(p.path("recipes")).unwrap();
    fs::write(
        p.path("recipes/hello.mr"),
        include_str!("fixtures/archive.mr").replace("name: \"archive\"", "name: \"hello\""),
    )
    .unwrap();
    // The directory replaces the bundled catalog, so jq is missing from it.
    let notes = p.converts(&["--recipes", "recipes"], r#"["hello"]"#);
    assert!(notes.contains("no recipe for jq"), "{notes}");
}

#[test]
fn convert_a_shell_to_a_linux_guest_without_switching_profiles() {
    let project = Project::new(
        r"{
        outputs = { self, nixpkgs }: {
            devShells.x86_64-linux.default = nixpkgs.legacyPackages.x86_64-linux.mkShell {
                packages = with nixpkgs.legacyPackages.x86_64-linux; [ git curl python3 jq ];
            };
        };
    }",
    );
    let (preview, _) = project.ok(&["migrate", "--guest", "--dry-run"]);
    assert!(preview.contains(r#"["git", "curl", "python3", "jq"]"#));
    assert!(!project.path("system.mr").exists());
    project.ok(&["migrate", "--guest", "--strict"]);
    assert_eq!(
        fs::read_to_string(project.path("system.mr")).unwrap(),
        preview
    );
    project.ok(&["preview", "--dry-run"]);
    assert!(!project.path(".lithra").exists());
    project.fails(&["migrate", "--guest"], "already exists");
}

#[test]
fn migrate_a_python_project_with_native_build_and_archive_tools() {
    let project = Project::new(
        r"{
        outputs = { self, nixpkgs }: {
            devShells.x86_64-linux.default = nixpkgs.legacyPackages.x86_64-linux.mkShell {
                packages = with nixpkgs.legacyPackages.x86_64-linux; [
                    git curl python3 python313 jq sqlite pkg-config gnum4 gnumake
                    coreutils findutils diffutils patch lua5_4 xz zip unzip zstd
                ];
            };
        };
    }",
    );
    project.ok(&["migrate", "--strict", "--system", "x86_64-linux"]);
    let text = fs::read_to_string(project.path("dev.mr")).unwrap();
    assert!(text.contains(r#"["git", "curl", "python3", "jq", "sqlite3", "pkgconf", "m4", "make", "coreutils", "findutils", "diffutils", "patch", "lua", "xz", "zip", "unzip", "zstd"]"#), "{text}");
    assert!(
        project
            .ok(&["why", "mbedtls"])
            .0
            .contains("dev -> git -> mbedtls")
    );
    assert!(!project.path(".lithra").exists());
}

#[test]
fn migrate_javascript_and_native_build_tools_together() {
    let project = Project::new(
        r"{
          outputs = { pkgs }: {
            devShell = pkgs.mkShell {
              nativeBuildInputs = with pkgs; [ nodejs_22 nodejs npm cmake meson ninja nodePackages.typescript nodePackages.eslint nodePackages.prettier ];
            };
          };
        }",
    );
    project.ok(&["migrate", "--strict"]);
    let text = fs::read_to_string(project.path("dev.mr")).unwrap();
    assert!(
        text.contains(
            r#"["nodejs", "npm", "cmake", "meson", "ninja", "typescript", "eslint", "prettier"]"#
        ),
        "{text}"
    );
    assert!(!project.path(".lithra").exists());
}
