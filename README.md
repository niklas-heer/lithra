<h1 align="center">Lithra</h1>
<p align="center"><strong>Build a toolbox from source. Change one option. Roll back offline.</strong></p>

Lithra builds command-line tools from typed [Morrow](https://morrow-lang.org/) recipes. It keeps packages in your project and can export a single archive that runs on a compatible machine. You need no Nix installation, daemon or root access.

## Try it

Build the CLI with Rust 1.97.1 on a Unix host. You can inspect the recipes offline once you have the CLI.

```sh
cargo build --release --locked
export PATH="$PWD/target/release:$PATH"
lithra list
lithra plan toolbox --tree
```

```text
toolbox 1  [toolkit]
├── fd 10.5.2  [cargo]
├── ripgrep 15.2.0  [cargo]
│   └── pcre2 10.49  [source]
├── jq 1.8.2  [source]
│   └── oniguruma 6.9.10  [source]
├── bat 0.26.1  [cargo]
└── fzf 0.75.0  [go]
```

The first build downloads and compiles source. For the full toolbox, install curl, a C/C++ toolchain, make, pkg-config, Rust with Cargo, Go and zlib development files. The full build has been tested on x86-64 Linux.

Start with jq alone. `run` builds the selected package and runs one of its executables. It sets `LITHRA_ROOT` and prepends the package’s bin directory to PATH for that process.

```sh
lithra run jq -- jq -n '"lithra" | test("^lith")'
# true
```

Install all five tools. Lithra reuses the jq build. Ask jq to inspect its own build plan.

```sh
lithra install toolbox
./result/bin/jq -r '.packages[] | select(.name == "jq") | .dependencies[]' result/share/lithra/plan.json
# oniguruma
```

## Change one option and roll back

Preview the effect of removing regular expressions from [jq](src/recipes/jq.mr).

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

After the first build, try the change offline. The other four tools keep their cached builds.

```sh
lithra install toolbox --offline --set jq.regex=false
./result/bin/jq -n '"lithra" | test("^lith")'  # reports missing regex support
lithra rollback
./result/bin/jq -n '"lithra" | test("^lith")'  # true
```

Lithra switches the local `result` symlink only after a successful build. Rollback swaps the current and previous installations. Use `-o NAME` with both commands to manage a separate link. Your shell profile stays unchanged.

## Share a build

```sh
lithra export toolbox -o toolbox.tar.gz
mkdir unpacked
tar -xzf toolbox.tar.gz -C unpacked
./unpacked/bin/rg --version
```

The recipient needs a compatible OS, CPU and runtime libraries. The archive includes binaries, available manual pages, the resolved plan and top-level upstream license files for the explicit packages. Lithra prints a SHA-256 digest and refuses to overwrite an existing archive.

To rebuild from a saved plan, use Lithra on the destination machine. Restore validates the graph and uses the pinned source URLs and hashes in the JSON file. It can run without the original recipes.

```sh
lithra plan toolbox --set toolbox.interactive=false > tools.json
lithra restore tools.json -o small
```

## How builds work

Each `NAME.mr` imports the [lithra module](src/lithra.mr) and exports a pure `package` function. Morrow checks options before the build. Rust resolves reachable recipes, rejects cycles and limits the graph to 256 packages and 64 levels.

| Recipe | What Lithra runs |
| --- | --- |
| [Configure](src/recipes/oniguruma.mr) | The archive’s configure script with static libraries enabled, then make and a staged install with DESTDIR |
| [Cargo](src/recipes/ripgrep.mr) | A locked release build of one named binary with the selected features |
| [Go](src/recipes/fzf.mr) | A module build with read-only module metadata and cgo disabled |
| [Toolkit](src/recipes/toolbox.mr) | Combines executables and manual pages from direct inputs and rejects file collisions |

Use `--recipes DIR` to replace the bundled catalog. Repeat `--set package.key=JSON` to edit several inputs. Each package has one configuration per plan. The root also accepts `--options '{"json":false}'` in place of its own `--set` arguments. Use `diff --from-options` or `diff --from-recipes` to change the baseline.

The project’s `.lithra` store keeps verified archives and completed builds. Lithra keys each build by its resolved recipes, dependency output hashes, builder version, OS and CPU architecture. It checks cached contents before reuse and serializes writers to the same store. Use `--store DIR` to choose another store, for example after changing compilers. Keep the store in place while using its links.

**Build only trusted plans and sources.** Lithra checks SHA-256 hashes before extracting single-directory tar.gz archives. Upstream code runs with your permissions. Host tools and libraries can affect the result. The plan shows explicit recipe dependencies. Cargo and Go manage their own dependencies. `--offline` disables Lithra downloads and requests offline dependency resolution. Build scripts can still access the network.

See the [local store decision](decisions/2026-12-14_112849447_build-packages-in-a-local-store.md) for the tradeoffs.

## Measure repeat installs

Lithra hashes cached files in parallel with BLAKE3. On the first use of an older store it verifies the existing SHA-256 hashes before saving the new digests beside them. Downloads and exported archives retain SHA-256 hashes.

The [median repeat install](decisions/2026-12-14_180101821_verify-cached-outputs-in-parallel.md) took 7.23 ms, down from 55.03 ms at `b22de0d`. This measures warm installs with full verification. It excludes compilation and the first store upgrade.

To compare release binaries, use a disposable copy of a store where the older binary already installed `toolbox`. The [benchmark](benches/warm.rs) warms both binaries and checks that they select the same output. It alternates their order for 31 pairs of offline installs. It rejects runs that rebuild a package.

```sh
LITHRA_BASELINE=/path/to/old/lithra LITHRA_BENCH_STORE=/path/to/store-copy \
  cargo bench --locked --bench warm
```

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
