# Move a Nix development shell to Lithra

`lithra migrate` reads a `flake.nix` and writes a `dev.mr` with the tools that Lithra can build. It also lists everything you need to handle yourself. Your Nix files stay as they are.

```sh
lithra migrate --dry-run
lithra migrate
lithra dev --plan
```

The command reads the file as text. It does not need Nix, start any program, follow imports or use the network. It never replaces an existing file. Use `--output` to choose another path.

## Convert a Python project

This `shell.nix` uses only tools in the [native catalog](catalog.md).

```nix
{ pkgs ? import <nixpkgs> {} }:
pkgs.mkShell {
  packages = with pkgs; [ git curl python3 sqlite jq ripgrep pkg-config gnumake tree zstd ];
}
```

Run `lithra migrate shell.nix --strict`. It maps `sqlite` to `sqlite3`, `pkg-config` to `pkgconf` and `gnumake` to `make`. With a trusted cache or the SDK you can then run `lithra dev -- python3 -c 'import sqlite3; print(sqlite3.sqlite_version)'`.

## Choose a Linux guest

Run `lithra search git` to see which catalogs contain a tool. If you want isolation or need a guest package such as BusyBox, convert the package list to a Linux guest. You can inspect the result offline before deciding whether to build anything.

```sh
lithra migrate flake.nix --guest --dry-run
lithra migrate flake.nix --guest
lithra preview --dry-run
```

This writes `system.mr` with the guest packages. The converter selects the x86-64 Linux shell, leaves scripts for manual review and skips unsupported names. Use `--strict` to stop before writing if any manual work remains. It never interprets a NixOS configuration. See the [systems guide](systems.md) for the next steps.

## Example

```nix
{
  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
  outputs = { nixpkgs, ... }:
    let pkgs = nixpkgs.legacyPackages.x86_64-linux; in {
      devShells.x86_64-linux.default = pkgs.mkShell {
        packages = with pkgs; [
          jq
          gnumake
          nodejs
          (writeShellScriptBin "count" ''jq length "$@"'')
        ];
        shellHook = "echo ready";
      };
    };
}
```

Lithra generates this project.

```
// Converted from flake.nix, shell default.
// TODO line 12: shellHook does not run in Lithra. Put its commands in a task
import lithra

pub pure fn dev() -> lithra.Dev {
    lithra.Dev(
        packages: ["jq", "make", "nodejs"],
        tasks: [
            lithra.Task(name: "count", command: ["bash", "-c", "jq length \"$@\"", "count"]),
        ],
    )
}
```

Run the script with `lithra dev --task count -- file.json`. Run `lithra dev -- node --version` to check the selected Node.js version. Both `nodejs` and `nodejs_22` map to Node.js 22. Add `npm` separately if you use it. Lithra accepts `typescript`, `eslint` and `prettier` both directly and under `nodePackages`. The `typescript` recipe provides `tsc`. Lithra also recognizes `cmake`, `meson` and `ninja`.

Lithra evaluates the new file and resolves every package before writing it. If no tool has a recipe, it reports the list and writes nothing. Add `--strict` to stop whenever anything needs manual work.

## Options

| Option | Use |
| --- | --- |
| `--shell ci` | Convert `devShells.*.ci`. The default is `default`, or the only shell in the file. |
| `--system aarch64-linux` | Read the shell for another Nix system. The default is this host. |
| `--recipes DIR` | Match packages against your own recipes instead of the bundled catalog. |
| `--output FILE` | Write to another new file. |

You can also pass a `shell.nix`. If a flake imports its shell from another file, the error names that file so you can convert it directly.

## What Lithra converts

- `mkShell`, `mkShellNoCC` and `mkDerivation` shells from nixpkgs, including `mkShell.override`
- Flakes that use plain systems, flake-utils, flake-parts or a `genAttrs` helper
- `packages`, `buildInputs`, `nativeBuildInputs` and their propagated versions
- Lists joined with `++`, names from `let`, `with` and `inherit`, attribute sets joined with `//`, and `builtins.attrValues`
- `lib.optional`, `lib.optionals` and `if` when the condition only checks the platform, such as `stdenv.isLinux`
- `writeShellScriptBin` and `writeShellApplication` with literal text, as tasks

An argument named `pkgs` counts as nixpkgs. Lithra does not check whether an overlay changed one of its packages.

## What needs manual work

Each item appears in the terminal with its line number and in `dev.mr` as a `TODO` comment.

- Packages without a recipe. [Write one](packaging.md) or install the tool on the host.
- `shellHook`, `inputsFrom` and environment variables. Lithra names each variable but does not copy its value.
- Computed packages, such as `python3.withPackages`, overrides, and scripts that contain `${...}`
- Shells from devenv, numtide/devshell or your own wrapper functions

These differences have no separate `TODO`:

- **Versions can change.** Lithra uses the version in its recipe and ignores `flake.lock`. Check them with `lithra dev --plan`.
- **The compiler comes from the host.** `mkShell` adds a C compiler and standard build tools. `lithra dev` does not.
- **Libraries are not on the compiler's search path.** `lithra dev` only exposes programs. The converter adds a `TODO` when it selects a library such as PCRE2.

The converter recognizes native package names and common nixpkgs aliases. Run `lithra list` for current versions. System images and the combined toolbox have no nixpkgs mapping.
