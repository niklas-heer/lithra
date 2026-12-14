<h1 align="center">Lithra</h1>
<p align="center"><strong>Reproducible systems and images, described in a language you can read.</strong></p>

Lithra uses [Morrow](https://morrow-lang.org/) recipes to plan a package installation. Rust loads the requested recipes and resolves their dependencies. Nix builds the resulting package or retrieves it from its binary cache.

## Try ripgrep

Build Lithra with Rust 1.97.1. Planning runs locally and needs no Nix installation.

```sh
cargo build --release --locked
./target/release/lithra plan ripgrep
```

The JSON plan lists PCRE2 10.49 before ripgrep 15.2.0. The [recipe](src/recipes/ripgrep.mr) uses one option to select the dependency and set the corresponding build flag. Try the same plan without PCRE2.

```sh
./target/release/lithra plan ripgrep --options '{"pcre2":false}'
```

To install, put `nix-build` on your PATH. Lithra creates a local Nix result link. Your shell profile and system packages stay unchanged.

```sh
./target/release/lithra install ripgrep
./result/bin/rg --version
printf 'ripgrep\n' | ./result/bin/rg -P '(?<=rip)grep'
```

Use `--out-link PATH` to choose another link. Installation accepts the same options as planning. Disabling PCRE2 may trigger a source build and a large toolchain download.

## How recipes work

Pass `--recipes DIR` to replace the bundled catalog with your own trusted directory. Start with `--recipes src/recipes` to run the checked-out recipes. Each `NAME.mr` imports the provided [lithra module](src/lithra.mr) and exports a pure `package` function. See [pcre2.mr](src/recipes/pcre2.mr) for the simplest case.

- The root recipe can take a record parameter named `options`. Morrow checks the JSON fields and fills in defaults. Dependencies receive their own defaults.
- Lithra visits each reachable package once and reports missing dependencies and cycles. The prototype limits a plan to 256 packages and 64 levels.
- The [Nix adapter](src/build.nix) reads the plan as JSON. Package names select top-level attributes in the [pinned nixpkgs snapshot](src/plan.rs). Dependency names and Boolean flags become arguments to the package's `override` function. Every version must match the snapshot.
- The plan covers explicit recipe dependencies. Nixpkgs supplies the underlying build definitions, sources, toolchains and remaining dependencies.

This prototype installs one package at a time. System configuration, generations, rollback and image builds are future work. See the [design decision](decisions/2026-12-14_101256761_plan-packages-with-morrow.md).

## Development

Install [mise](https://mise.jdx.dev/), then run `mise install` in the checkout. It installs the pinned Rust toolchain, Dagger, cargo-nextest, and the local helpers: Bacon, watchexec, cargo-generate, cargo-seek, and git-cliff.

```sh
mise run check      # formatting, compilation, Clippy, nextest, doc tests
mise run test       # tests only
mise run build      # release binary at target/release/lithra
mise run dev        # continuous compiler and Clippy feedback with Bacon
mise run watch      # rerun all checks on every change with watchexec
mise run bench      # Criterion benchmark of CLI startup
mise run changelog  # regenerate CHANGELOG.md with git-cliff
mise run ci         # the Linux CI pipeline in Dagger (needs a running container engine such as Colima)
```

GitHub Actions runs the Dagger pipeline on Linux and the same mise tasks natively on Apple Silicon and Intel macOS.

## License

[MIT](LICENSE)
