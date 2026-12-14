<h1 align="center">Lithra</h1>
<p align="center"><strong>Build a toolbox. See what changes. Share it as one file.</strong></p>

Lithra turns typed [Morrow](https://morrow-lang.org/) recipes into a build plan. Inspect the plan offline, change a dependency's options, then send a teammate a single Nix file they can build without Lithra.

## Try it in a minute

Build the CLI with Rust 1.97.1. Only installation and building an exported file require Nix.

```sh
cargo build --release --locked
export PATH="$PWD/target/release:$PATH"
lithra list
lithra plan toolbox --tree
```

```text
toolbox 1  [toolkit]
├── fd 10.5.2  [nixpkgs]
├── ripgrep 15.2.0  [nixpkgs]
│   └── pcre2 10.49  [nixpkgs]
├── jq 1.8.2  [source]
│   └── oniguruma 6.9.10  [source]
├── bat 0.26.1  [nixpkgs]
└── fzf 0.75.0  [nixpkgs]
```

Remove regular expression support from jq. See which recipes that affects before downloading anything.

```sh
lithra diff toolbox --set jq.regex=false
```

```text
- oniguruma 6.9.10  [source]
~ jq
  dependencies: ["oniguruma"] -> []
  configure: ["--with-oniguruma"] -> ["--without-oniguruma"]
~ toolbox (via jq)
```

The [jq recipe](src/recipes/jq.mr) changes the library and build argument together. The toolkit changes because it includes jq. The tree and diff cover explicit recipe inputs. Other packages from nixpkgs may still use the same library internally.

## Let jq inspect its own build

With `nix-build` on your PATH, install the default toolbox and ask its copy of jq which packages Lithra builds from source.

```sh
lithra install toolbox
./result/bin/jq -r '.packages[] | select(.build | type == "object") | .name' result/share/lithra/plan.json
# oniguruma
# jq
```

Try a second configuration alongside the first. The default jq returns `true`. The smaller variant reports that regular expression support is unavailable.

```sh
lithra install toolbox --set jq.regex=false -o minimal
./result/bin/jq -n '"lithra" | test("^lith")'
./minimal/bin/jq -n '"lithra" | test("^lith")'
```

Each installation creates a local Nix result link. Your shell profile and system packages stay unchanged.

## Share a build

```sh
lithra export toolbox --set toolbox.interactive=false > toolbox.nix
nix-build toolbox.nix -o shared
```

Send just `toolbox.nix`. It includes the resolved plan, source hashes, pinned nixpkgs revision and build instructions. The recipient needs Nix and access to any missing inputs. Nix builds for the recipient's platform. Review recipes, exported files and upstream sources before building. Keep secrets out of the plan.

## Write or customize a recipe

- [Source builds](src/recipes/oniguruma.mr) use `Build::Configure`. Supply an HTTPS release archive, its SHA-256 hash in SRI format and any configure arguments. The archive must ship a configure script and support make and make install. Nix checks the hash and runs upstream build code.
- [Nixpkgs recipes](src/recipes/ripgrep.mr) select a top-level package by name. Dependencies and Boolean flags become override arguments. The version must match the pinned snapshot.
- [Toolkits](src/recipes/toolbox.mr) combine the executables and manual pages of their direct dependencies. Each toolkit includes its plan at `share/lithra/plan.json`.

Each `NAME.mr` imports the provided [lithra module](src/lithra.mr) and exports a pure `package` function. Use `--recipes DIR` to replace the bundled catalog with a trusted directory. Rust loads only reachable recipes, rejects cycles and limits a plan to 256 packages and 64 levels.

Run `lithra plan toolbox` for JSON. Repeat `--set package.key=JSON` to edit several options. A shared package has one configuration throughout the plan. Unknown fields, duplicate edits and edits to packages outside the graph fail. The root also accepts `--options '{"json":false}'` in place of its own `--set` arguments.

By default, `diff` compares the selected catalog's defaults with your edits. Use `--from-options` to set the baseline root options or `--from-recipes` to compare two directories.

```sh
lithra diff ripgrep --options '{"pcre2":false}'
lithra diff toolbox --from-recipes src/recipes --recipes ./my-recipes
```

Read the design decisions on [planning](decisions/2026-12-14_101256761_plan-packages-with-morrow.md) and [source builds](decisions/2026-12-14_103323092_build-packages-from-pinned-source-archives.md).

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
