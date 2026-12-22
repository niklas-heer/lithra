<h1 align="center">Lithra</h1>
<p align="center"><strong>See what changes before you build.</strong></p>

Lithra turns typed [Morrow](https://morrow-lang.org/) recipes into command-line tools and bootable x86-64 Linux systems. Trace a dependency, see which tools a change affects and test an update in a disposable guest. You can try it alongside Nix. Lithra is an early experiment with a small package catalog.

Try the [interactive playground](website/README.md) to see what happens when you disable regular expressions in jq. The page replays recorded CLI results. For a separate experiment, see how two computers [built matching Linux systems, compilers and Lithra](docs/bootstrap.md#compare-complete-bootstraps-across-hosts).

## Try a project alongside Nix

Put the [CLI](#build-tools-from-source) on your PATH. Start in an empty directory. These commands create a project, inspect it and preview adding two tools. They need no SDK, network or Nix store.

```sh
lithra init
lithra plan
lithra why oniguruma
# dev -> jq -> oniguruma
lithra add --dry-run ripgrep fd
```

Already have a flake? In that project, try `lithra migrate flake.nix --dry-run` before creating `dev.mr`. [Migration](docs/migration.md) reads common development shells as text and reports what needs manual work. It leaves Nix files alone. Native projects can use Git, curl, Python 3, Node.js, npm, CMake, Meson and Ninja. Use `lithra migrate --guest` when you want a separate Linux environment.

To review a change before committing it, save the plan and compare it with the edited project.

```sh
lithra plan --json > before.json
lithra add ripgrep fd
lithra plan --against before.json
lithra why pcre2
# dev -> ripgrep -> pcre2
```

`add` edits a literal list of package names and preserves your tasks. Edit computed lists by hand. The plan reports changes to recipes and their consumers. Unchanged recipes can still need a build in an empty store. Archive counts reflect local paths and known source sizes. Lithra verifies the actual files before use.

## Try a JavaScript project

Copy [javascript.mr](examples/javascript.mr) to `dev.mr` beside your `package.json`. With a trusted cache or the native SDK, run the following commands.

```sh
lithra dev --task scripts
lithra dev --task check
lithra why nodejs
```

The first task lists the scripts without running them. The second runs Node’s built-in test runner. You manage dependencies in your working directory. When you [package a JavaScript command](docs/packaging.md#package-a-nodejs-command), Lithra can install its locked npm dependencies and compile supported Node-API addons. The exported command carries its own runtime.

Lithra builds [TypeScript 7](src/recipes/typescript.mr) from the compiler’s Go source. The standalone `tsc` executable includes its standard library declarations. It needs neither Node.js nor Go to check a project.

```sh
lithra plan typescript --tree
lithra run typescript -- --version
```

For TypeScript with ESLint and Prettier, copy [typescript.mr](examples/typescript.mr) to `dev.mr` in an empty directory. These checks use the compiler and formatter from the recipe.

```sh
echo 'const answer: number = 42;' >answer.ts
lithra dev --task typecheck -- answer.ts
lithra dev --task format -- answer.ts
```

Change `42` to `"42"` and run the first check again. TypeScript reports the mismatch. The same recipe provides ESLint and two [SQLite tools for project notes](docs/catalog.md#keep-project-notes-in-sqlite).

## Try a Python project

The [development example](examples/dev-tools.mr) includes Git, curl, Python 3, jq, ripgrep, tree and SQLite. Start with a trusted signed cache or the native SDK. From the repository root, try the following commands.

```sh
lithra dev -f examples/dev-tools.mr --plan
lithra dev -f examples/dev-tools.mr --task check
# Python runs a SQLite query and prints 42.
printf '{"ready":true}\n' | lithra dev -f examples/dev-tools.mr --task json
```

Search by package, command or nixpkgs name. For example, `lithra search sha256sum` finds `coreutils`, and `lithra search pkg-config` finds `pkgconf`. [See the catalog and its limits](docs/catalog.md).

## Run a project task from one file

For the initial [dev.mr](examples/dev.mr), use a [trusted signed cache](docs/native-cache.md) or [prepare a native SDK](#prepare-the-native-sdk). Run `lithra doctor` to check your setup. A source build downloads jq and Oniguruma on the first run.

```sh
lithra dev --task hello
# { "message": "Hello from Lithra" }
lithra shell -- jq --version
```

Use `lithra shell jq ripgrep` to select tools temporarily. Run `lithra build` to build the project without switching your active installation. For a single package, try `lithra run ripgrep -- --version`. You can still select a binary explicitly with `lithra run toolbox -- rg --version`.

To bypass prebuilt binaries, run `lithra build --from-source` with a local SDK. Lithra verifies the SDK and pinned sources and compiles every native dependency. Add `--offline` to require local archives. Each successful run keeps a separate `.lithra/from-source-*` directory so absolute paths stay valid. You can remove that directory when you no longer need its tools.

Edit [dev.mr](examples/dev.mr) to choose packages and name tasks. The preview resolves the recipes without downloading or building anything. Run `lithra dev` for a shell or `lithra dev -- jq --version` for one command. A task passes its arguments directly to the program. Append more arguments after `--`.

Lithra puts the selected tools first on PATH and sets `LITHRA_ROOT` to their store directory. Commands inherit your working directory, environment and remaining host tools. They run with your permissions. Use `lithra os dev` below for an isolated Linux environment.

### Check the exact tools a project used

```sh
lithra dev --receipt > dev.json
lithra verify dev.json
lithra dev --locked dev.json --task hello
lithra verify dev.json --rebuild
```

The receipt records the host OS and architecture, SDK digest, evaluated tasks, package graph, source URLs, SHA-256 pins and BLAKE3 hashes of output trees. For a single package, use `lithra receipt jq > jq.json`.

`verify` checks the SDK contents, local archives and outputs offline. It runs no build scripts. A locked launch compares the SDK identifier, project and recipes against the receipt and verifies the cached sources and outputs. It skips rehashing the unused compiler files. The command itself still has normal host access.

Only use `--rebuild` with trusted receipts and sources. It executes the recorded builds in a fresh temporary store using cached archives. It compares all outputs and reports the first package that differs. Receipts are unsigned. Get the reference copy from someone you trust.

### Reproduce a problem on another machine

`lithra compare colleague.json local.json` explains differences between two receipts without building anything. To share the actual tools with someone on a compatible machine, run `lithra capture -o bug.lithra` in a trusted source build. Inspect the result with `lithra open bug.lithra`. Run `lithra open bug.lithra --task hello` only if you trust the sender. [Check the contents before sharing](docs/debugging.md). The project file, recipes and built tools can contain private information.

### Make an offline starter

On x86-64 Linux with a prepared SDK and the sample's sources in the store, run `mise run starter`. It builds a static CLI and tests a new `scratch/lithra-starter.tar.gz` with an empty environment and no SDK. The archive contains the CLI, example project and a signed local cache for jq and its dependencies. The temporary signing key stays outside the archive. Verify the archive checksum through a trusted channel before running the included CLI or trusting its cache key.

After extracting the archive, enter `lithra-starter` and run the following commands. Configure the cache in its final location. The project saves the absolute path.

```sh
./lithra cache add cache --public cache.pub --offline
./lithra dev --offline --task hello
```

For the complete native set, use [`mise run pack-catalog`](docs/catalog.md#make-an-offline-copy).

To add another package, see [how to generate and test a recipe](docs/packaging.md). You can share recipes through a local registry and binaries through a [signed cache](docs/native-cache.md).

## Run a development shell and a bootable system from one lock

[Studio](examples/studio.mr) uses the same packages for a local shell and a Linux guest. Set up the [host build tools](#build-and-boot-the-source-system) and put the CLI on your PATH. Start in an empty directory.

```sh
lithra os init
lithra os lock
lithra os why oniguruma
lithra os --offline dev -- git --version
lithra os --offline switch
lithra os --offline reproduce
```

The lock pins 28 upstream inputs for Studio, including Linux, GCC and the build tools. The first build compiles them locally. Later projects in the same store can reuse those tools. The switch boots a web service as an unprivileged user and tests the response before updating the profile. Reproduce reruns the project build offline and compares both boot files.

To keep home directories across boots, create a private disk outside the project. This requires `mkfs.ext4`. Set the root password in the guest on first boot.

```sh
lithra os state ../homes.img
lithra os --offline boot --profile current --state ../homes.img
```

To experiment, run `lithra fork trial`, edit `trial.mr`, then run `lithra preview trial --dry-run`. Drop `--dry-run` to boot the guest. The current profile stays selected. Use `lithra merge trial` to write a new recipe or `lithra discard trial` to delete the fork. Review the merged recipe before switching. Use `lithra os rollback` for system profiles and `lithra rollback` for native tools.

See the [systems guide](docs/systems.md) for a graphical desktop, source builds, branches, rollback, signed caches and editor support. The [configuration benchmark](docs/configuration-benchmark.md) measures one part of the workflow against Nix.

## Make a machine that can make another

Start with the [static CLI](#build-and-boot-the-source-system) on x86-64 Linux. The first `pack` builds Forge in Linux namespaces and downloads about 306 MiB. If you already built Forge, add `--offline`.

```sh
lithra pack -o ember
./ember demo -o nova
```

[Ember](examples/ember.mr) boots in QEMU, rebuilds its C compiler and runtime library, then assembles [Nova](examples/nova.mr). Nova boots in a fresh VM, compiles a program that draws a triangle of stars and uses Ember’s recipe to reconstruct the original executable. Lithra compares every byte before saving `nova`. Both files can repeat the process.

Copy either file to another x86-64 Linux host with `qemu-system-x86_64`. It includes Lithra, Morrow, Linux and the compiler. You can leave the build store, bootstrap archives and source checkout behind. Each guest uses 384 MiB of RAM and has no disk or network.

### Change it from the inside

```sh
./ember fork -o studio
```

At the guest prompt, try a change and see it run.

```sh
sed -i 's/ember/studio/;s/Now try changing this line./Welcome to my studio./' machine.mr
preview
save
```

Use `vi machine.mr` for more edits. If compilation or startup fails, `preview` keeps the last working hostname and programs. Fix the recipe and try again. `save` sends the recipe and a BLAKE3 digest through a second serial port. Lithra checks the digest and repeats the two-boot test before creating the file. It refuses to overwrite an existing path. Only the recipe travels to the next machine. Other edits stay in RAM.

You can also edit on the host.

```sh
./studio source > machine.mr
vi machine.mr
./studio fork -f machine.mr -o next
./next check
./next
```

The [machine record](src/lithra.mr) maps program names to C source. The guest compiles every entry and runs `start`, which must exit successfully within ten seconds. Recipes can contain up to 16 KiB and 32 programs. Use `lithra pack -f machine.mr -o custom` to pack directly from Forge. Run `./custom check` to test the first boot.

**Use trusted files and recipes.** A machine is a native executable. Its digest detects damage and cannot authenticate the author. The guest rebuilds TinyCC from the included compiler and source. It reuses the Linux kernel, musl, BusyBox, Make and the static Lithra executable. The [full offline rebuild](#rebuild-the-kernel-inside-the-guest) covers the kernel and userspace.

## Build and boot the source system

Use x86-64 Linux with unprivileged user namespaces. Booting also requires `qemu-system-x86_64`. KVM speeds up the full rebuild.

For the **first build**, provide GCC and G++, static C and C++ libraries and Linux headers. Forge also uses Bash, Make, Perl, rsync, GNU tar, gzip, bzip2, xz and standard build utilities under `/usr`. It compiles a musl toolchain from 21 verified source archives. Neither a distribution package repository nor Nix is involved. Studio also needs Rust, Cargo and the musl target. The five-tool guest adds Go. The VNC terminal needs CMake.

If you need to build Lithra itself, use Rust 1.97.1, Clang and mise.

```sh
rustup target add x86_64-unknown-linux-musl
mise run build-static
export PATH="$PWD/target/x86_64-unknown-linux-musl/release:$PATH"
```

Preview the inputs and build the guest. The first install downloads about 306 MiB and compiles the kernel. Allow time to build GCC and Linux, and reserve at least 8 GiB of working space.

```sh
lithra plan forge --tree
lithra install forge -o live
lithra boot forge --offline --check
```

The guest compiles TinyCC twice, compares both results with the installed compiler and builds a C program with Make. A successful run prints `LITHRA CHECK PASSED` and powers down.

Omit `--check` for a root shell. The guest starts in `/root` with a small C program you can edit. Try these commands inside the guest.

```sh
make hello && ./hello
# Hello from lithra on Linux 6.12.122-lithra (x86_64)
vi hello.c
make hello && ./hello
```

Type `exit` to shut down. The guest keeps changes in RAM.

You can also try the guest’s toolchain directly in an isolated Linux process. It starts in an empty, temporary working directory.

```sh
lithra run forge --offline -- recompile
printf '#include <stdio.h>\nint main(void){puts("Hello from Lithra");return 0;}\n' |
  lithra run forge --offline -- sh -ec 'cat > app.c; make -f /dev/null app; ./app'
```

### Build the emulator from source

You can also build the host runner locally. The [optional build](scripts/build-emulator) checks the source hashes for QEMU and libslirp. It compiles SeaBIOS, VGA firmware and Linux boot ROMs from the QEMU source tree. It only installs files under `target/emulator`.

This runner requires x86-64 Linux with access to `/dev/kvm`. It links against the host’s GLib, zlib and C runtime. Provide their development headers, GCC, binutils, Make, Ninja, pkg-config, curl and Python with venv support.

```sh
python3 -m venv scratch/emulator-python
. scratch/emulator-python/bin/activate
python3 -m pip install distlib==0.4.5 meson==1.7.2 pycotap==1.3.1
mise run build-emulator
export PATH="$PWD/target/emulator/bin:$PATH"
```

## Start without an installed compiler

On x86-64 Linux, a static Lithra binary and three source archives can [build TinyCC and musl from a 256-byte seed](docs/bootstrap.md#build-tinycc-without-host-utilities). The offline build runs without a shell, host utilities, runtime libraries, SDK or saved machine. The kernel must support 32-bit x86 programs and unprivileged user namespaces.

```sh
lithra bootstrap --fetch-only
lithra bootstrap --offline -o scratch/first
```

Lithra checks that TinyCC can rebuild itself and run a static C program. It publishes the toolchain only if all 234 files match the [full bootstrap manifest](tests/fixtures/boots/full/outputs.sha256).

You can [build a bootable Linux machine](docs/bootstrap.md#build-a-linux-machine-from-tinycc) from that first compiler. Lithra builds the shell, GNU tools, both GCC stages and Linux itself. The machine boots without a compiler, disk or network and reproduces the seed from hex0.

```sh
lithra bootstrap --through builder --fetch-only
lithra bootstrap --from-tinycc scratch/first --through builder --offline -o scratch/seed-machine
scripts/boot-builder scratch/seed-machine
```

To [build the Rust environment](docs/bootstrap.md#build-the-rust-machine-from-tinycc), run these commands from a trusted Lithra checkout. The seed builds glibc, Python, Perl, CMake and the other prerequisites. The resulting machine starts without a compiler. Building Rust itself is a separate step.

```sh
lithra bootstrap --through rust-builder --fetch-only
lithra bootstrap --from-tinycc scratch/first --through rust-builder --project . --offline -o scratch/rust-builder
scripts/boot-builder scratch/rust-builder
```

[A ThinkPad and a Fly.io Machine](docs/bootstrap.md#compare-complete-bootstraps-across-hosts) each built their own Linux environment, eight Rust releases through 1.97.1 and Lithra from hex0. Neither used a saved compiler. All [13,419 retained files](tests/fixtures/boots/chain/chain.report) matched byte for byte, including the kernel, both GCC versions, Rust and Cargo.

You can also [start from TinyCC](docs/bootstrap.md#compare-two-rust-machines) to reproduce the Linux environment or [rebuild just Rust 1.97.1](docs/bootstrap.md#compare-rust-releases-across-hosts) from the previous release.

If you have a checkout and no Lithra binary, use the [script](docs/bootstrap.md#start-without-lithra) to build the first C and C++ compilers and prepare a build machine.

```sh
scripts/bootstrap --forge -o scratch/source
scripts/check-bootstrap scratch/source
```

This script uses host utilities, headers and runtime libraries. You can then boot a [disconnected builder](docs/bootstrap.md#start-again-without-the-host-filesystem) with its own kernel and tools. It rebuilds TinyCC from the hexadecimal seed and runs a C program without a disk or network.

```sh
scripts/toolroot --seed scratch/source -o scratch/builder
scripts/boot-builder scratch/builder
```

The [builder can also rebuild itself](docs/bootstrap.md#rebuild-the-builder). Run `scripts/renew scratch/builder -o scratch/next` with the original source cache. The new machine includes a standalone kernel with its own filesystem and a separate archive of pinned sources. Boot them together to rebuild the SDK, kernel and tools from hex0 in a disconnected guest.

Two [independent offline boots](docs/bootstrap.md#compare-two-full-rust-builds) went from the 256-byte hex0 program to GCC 4.7.4, GCC 10.5.0, Rust and Cargo 1.97.1 and Lithra. All [1,979 installed files](tests/fixtures/boots/full/outputs.sha256) matched byte for byte. You can [compare both GCC stages](docs/bootstrap.md#compare-two-gcc-builds) without waiting for Rust.

For a quick [cross-machine check](docs/bootstrap.md#reproduce-tinycc-and-musl-on-another-machine), run `scripts/check-cross-host`. A Linux ThinkPad and an M4 MacBook Air reproduced all 234 TinyCC and musl files from those boots. The same machines also [rebuilt 22 GCC runtime files and six Rust outputs](docs/bootstrap.md#rebuild-gcc-runtimes-and-the-rust-lexer-on-two-machines) using the saved compilers.

You can [pack the resulting compiler and sources into two boot files](docs/bootstrap.md#take-the-build-to-another-machine) to rebuild Lithra in a diskless guest. A [shorter experiment](docs/bootstrap.md#build-lithra-with-the-first-compiler) stops at Rust 1.90 and overrides the minimum Rust version.

## Rebuild the kernel inside the guest

```sh
lithra boot forge --offline --rebuild
```

This command gives the VM six CPUs and 6.5 GiB of RAM. It boots a seed containing the source archives, pinned build tools and expected image hashes. The guest verifies the inputs and runs the [same build script](src/plan/forge/build) in a fresh filesystem. It compares the new kernel and initial RAM filesystem with the host build using SHA-256. The CLI fails if either hash differs or the guest stops before confirming both checks.

By default the first compiler and its runtime libraries come from the host. Set `LITHRA_SOURCE_CC` to a [bootstrap directory](docs/bootstrap.md) to use the GCC you built from source. The seed contains the [tools Forge built](src/plan/forge/bootstrap), including GCC and binutils. The guest rebuilds Linux, musl, BusyBox, Make and TinyCC. This smaller seed reuses GCC. Use the development guest below to build Morrow and Lithra. See the [source build decision](decisions/2026-12-15_000010593_build-guests-from-upstream-source.md).

## Rebuild Lithra inside Lithra

A Forge development guest can compile Lithra and its Morrow compiler, then use the new CLI to build the next boot image. The guest starts with an empty build directory. It has no network adapter, host directory or precompiled Lithra binary.

Start in a trusted Git checkout with the [host build tools](#build-and-boot-the-source-system) and Cargo. Choose new output directories.

```sh
mise run build
scripts/self-host prepare -o scratch/first
scripts/self-host rebuild scratch/first scratch/second
scripts/self-host check scratch/second scratch/third
cmp scratch/second/lithra scratch/third/lithra
```

- **Prepare** snapshots tracked sources with your working edits, vendors the dependencies in Cargo.lock and verifies the upstream Rust archives. Add `--offline` once Cargo and the Lithra store have the inputs.
- **Rebuild** runs TinyCC’s compiler check and recompiles Linux and userspace. Cargo builds the static CLI with `--frozen`. The new CLI evaluates the Forge recipe and writes a new image. The host compares both boot files byte for byte before saving them and the guest-built `lithra`.
- **Check** boots the returned image and compiles the CLI from scratch again. It reuses the kernel and userspace. It also compares the executable if the parent directory contains one.

To run the same checks from warm caches in temporary directories, use `mise run test-self-host`. For an interactive build, run `scripts/self-host shell scratch/second`. Try changing the CLI version inside the guest. The shell opens in `/project` after the first compile.

```sh
sed -i 's/^#\[command(version)\]$/#[command(version="guest-edit")]/' src/main.rs
cargo build --frozen --release --bin lithra --target x86_64-unknown-linux-musl
target/x86_64-unknown-linux-musl/release/lithra --version
```

The last command prints `lithra guest-edit`. Shell changes disappear on shutdown.

The development image is about 500 MiB. The runner requests six CPUs and 7 GiB of RAM. Copy the image directory and [runner](scripts/self-host) to another x86-64 Linux host with Bash, GNU utilities, tar and QEMU to repeat the offline builds.

**Bootstrap trust.** The guest reuses Forge’s GCC and binutils plus upstream Rust 1.97.1, Cargo and the Rust standard library. It builds the shared musl runtime locally. The first preparation still needs host build tools. Matching bytes show repeatability with these inputs. Use only trusted seeds and sources.

## Keep an offline copy

The static CLI can pack the verified build, the CLI itself, the saved plan, the compiled toolchain and all 21 source archives. Keep the hidden `.lithra` directory when moving the extracted bundle. Other projects’ downloads and rollback history stay behind.

```sh
lithra export forge --with-inputs --offline -o forge.tar.gz
tar -xzf forge.tar.gz
cd lithra-forge
./lithra boot forge --offline --check
./lithra boot forge --offline --rebuild
```

To name the machine, add `--set 'forge.hostname="studio"'` to the build and boot commands. For a custom plan, run `./lithra restore plan.json --offline -o guest` in the extracted directory. The included instructions explain how to boot that exact configuration.

## Boot the source-built toolbox

The [system recipe](src/recipes/system.mr) uses Forge’s kernel and BusyBox. It builds jq, ripgrep, fd, bat and fzf as static executables. The first build needs the Rust musl target and Go, plus network access for any missing source dependencies.

```sh
lithra plan system --tree
lithra install system -o guest
lithra run system --offline -- jq -n '"lithra" | test("^lith")'
```

The saved plan lists the complete set of upstream archive pins. The kernel, compiler and applications have separate cache entries. A guest with a new hostname can reuse all of them. Use `--offline` once the store and language caches are populated.

`run system` runs the guest’s static binaries directly on x86-64 Linux. To boot the kernel, use QEMU. This guest runs in memory with a local root console. It has no network interface or persistent disk. Type `exit` to shut it down.

```sh
qemu-system-x86_64 -m 768 -nic none -nographic -no-reboot \
  -kernel guest/boot/vmlinuz -initrd guest/boot/initramfs.gz \
  -append 'console=ttyS0 quiet'
```

Set `--set system.toolbox=false` for a kernel and shell alone. Use `--set 'system.hostname="workbench"'` to name the guest.

### Verify an offline toolbox rebuild

The toolbox seed carries the static Lithra executable, the saved build plan and a verified copy of the locally compiled kernel and tools. This check covers image assembly. Use [Forge](#rebuild-the-kernel-inside-the-guest) to test compilation inside the guest.

```sh
lithra seed guest/share/lithra/plan.json --offline -o seed.img
sha256sum seed.img
qemu-system-x86_64 -m 768 -nic none -nographic -no-reboot \
  -kernel guest/boot/vmlinuz -initrd seed.img \
  -append 'console=ttyS0 quiet panic=-1 lithra.check'
```

The guest runs the tools, extracts the kernel, regenerates the RAM filesystem and checks both SHA-256 hashes. It then builds another seed and prints the hash of `next.img`. Compare that value with the host’s `seed.img`. Changing the embedded CLI changes the seed.

Omit `lithra.check` for an interactive shell in `/seed`. Run `lithra restore plan.json --offline -o rebuilt` there to inspect the rebuilt files.

## Build tools from source

The `toolbox` recipe builds command-line tools for the local machine. Its versions can differ from the guest’s. Use a prebuilt Lithra CLI or build the CLI itself with Rust 1.97.1. You can inspect every recipe before preparing any compilers.

```sh
rustup target add x86_64-unknown-linux-musl
mise run build-static
export PATH="$PWD/target/x86_64-unknown-linux-musl/release:$PATH"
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

### Prepare the native SDK

On x86-64 Linux, use a trusted copy of the native SDK or build one from the [completed Rust bootstrap](docs/bootstrap.md#continue-through-rust). The SDK contains GCC, Rust, Cargo, Go, build utilities, system libraries and the registry sources for the bundled packages. You can move it between compatible machines. Preserve file modes and symbolic links.

The static CLI can prepare the SDK without a checkout, host utilities or host libraries. It runs the saved build machine’s Bash, Python and file utilities in private Linux namespaces. Setup and native builds need a writable workspace, `/proc`, basic device nodes and a kernel that allows unprivileged user namespaces.

With the static CLI on PATH and the bootstrap outputs above, fetch the inputs and build offline.

```sh
lithra sdk scratch/builder --fetch-only
lithra sdk scratch/builder --from-rustc scratch/from-source --offline -o .lithra/sdk
export LITHRA_SDK="$PWD/.lithra/sdk"
```

For a single online run, skip the first command and omit `--offline` from the second. Lithra downloads missing archives over HTTPS. Use `--cache DIR` to replace the default `scratch/native-sources`. Use `--fetch-only --offline` to check a cache before moving it to another machine.

Allow about 2.3 GiB for the SDK plus temporary build space. Choose a new output directory. Lithra verifies the pinned sources, builds Go from source and hashes the completed SDK before publishing it. See [how to reproduce the standalone check](docs/bootstrap.md#use-the-compilers-for-native-builds).

Lithra looks in `$LITHRA_SDK` first, then in the selected store’s `sdk` directory if the variable is unset. You can leave the variable unset when building in this checkout with the default store.

A missing SDK stops the build. For an older store or an unsupported platform, unset `LITHRA_SDK` and set `LITHRA_HOST_TOOLS=1` to opt into the previous host builder. That mode runs build scripts with your environment and network access. The full toolbox then needs a C/C++ toolchain, Make, pkg-config, Rust, Cargo, Go and zlib development files.

### Build a native package

The first build fetches each recipe’s pinned release archive into the store. Once those downloads are present, `--offline` works without a network connection. Custom Cargo and Go recipes need all their registry dependencies in the SDK.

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

You can also select Bash, GNU Awk, grep, gzip, GNU Make, rsync, sed, SQLite and GNU tar in a native project. Use these names in `dev.mr` or with `lithra install`.

```morrow
packages: ["bash", "gawk", "grep", "gzip", "make", "rsync", "sed", "sqlite3", "tar"],
```

The tar recipe disables ACL support. The rsync recipe omits xxHash, zstd and LZ4.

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

Each distinct installation gets a number for that link. Use `lithra history` to find the active installation marked with `*`. Compare generation 1 with the active one using `lithra changes 1`, or compare two saved plans with `lithra changes 1 2`. Run `lithra rollback --to 1` to restore the verified output without reading the working recipes. A plain `lithra rollback` undoes the switch.

## Share a build

```sh
lithra export toolbox -o toolbox.tar.gz
mkdir unpacked
tar -xzf toolbox.tar.gz -C unpacked
./unpacked/bin/rg --version
```

The recipient needs a compatible OS and CPU. SDK-built catalog commands link statically. Programs from the optional host builder may need matching runtime libraries. The archive includes binaries, available manual pages, the resolved plan and top-level upstream license files for the explicit packages. Lithra prints a SHA-256 digest and refuses to overwrite an existing archive.

To rebuild from a saved plan, use Lithra on the destination machine. Restore validates the graph and uses the pinned source URLs and hashes in the JSON file. It can run without the original recipes.

```sh
lithra plan toolbox --set toolbox.interactive=false > tools.json
lithra restore tools.json -o small
```

## How builds work

Each `NAME.mr` imports the [lithra module](src/lithra.mr) and exports a pure `package` function. Morrow checks options before the build. Rust resolves reachable recipes, rejects cycles and limits the graph to 256 packages and 64 levels.

| Recipe | What Lithra runs |
| --- | --- |
| [Forge](src/recipes/forge.mr) | Compiles a kernel and userspace in a fresh Linux filesystem and verifies that the C compiler reproduces itself |
| [Linux](src/recipes/system.mr) | Builds static tools and assembles the boot files, or selects files from custom gzip archives |
| [Configure](src/recipes/oniguruma.mr) | The archive’s configure script with static libraries enabled, then make and a staged install with DESTDIR |
| [Make](src/recipes/lua.mr) | Runs make with explicit targets, then copies the files named in the recipe |
| [CMake](src/recipes/ninja.mr) and [Meson](docs/packaging.md) | Configure a separate build directory, compile with Ninja and stage the install under `/usr` |
| [Node](src/recipes/npm.mr) and [Python](src/recipes/meson.mr) | Install a script with its own interpreter and a launcher that works after moving the tools |
| [Cargo](src/recipes/ripgrep.mr) | A locked release build of one named binary with the selected features |
| [Go](src/recipes/fzf.mr) | A module build with read-only module metadata and cgo disabled |
| [Toolkit](src/recipes/toolbox.mr) | Combines executables, runtime data and manual pages from direct inputs and rejects file collisions |

In the SDK, configure scripts see a fixed `/usr` prefix. Make installs into a private staging directory. In host mode, `fixed_prefix: true` selects this behavior for jq and Oniguruma. Other host recipes default to the actual store path.

Use `--recipes DIR` to replace the bundled catalog. Repeat `--set package.key=JSON` to edit several inputs. Each package has one configuration per plan. The root also accepts `--options '{"json":false}'` in place of its own `--set` arguments. Use `diff --from-options` or `diff --from-recipes` to change the baseline.

The project’s `.lithra` store keeps verified archives and completed builds. Each build key includes resolved recipes, dependency output hashes, builder version, OS, CPU architecture and the selected SDK digest. Lithra checks cached contents before reuse and serializes writers to the same store. Use `--store DIR` to choose another store. Keep the store in place while using its links.

**Use trusted SDKs, plans and sources.** Lithra checks SHA-256 hashes before extraction. It verifies the SDK tree before running its tools. Native build commands run in a private Linux filesystem with read-only inputs, a writable build directory and no network. Builds still share the host kernel. The SDK supplies its own libraries. Lithra checks installed ELF commands for a dynamic loader and shared library dependencies before adding a build to the store. Older builds use separate cache keys.

The [catalog check](scripts/check-native-catalog) exercises the native tools without a host library tree. With the source archives cached, run [`scripts/check-native-catalog "$(command -v lithra)"`](scripts/check-native-catalog) to test them offline. Auxiliary scripts such as `zgrep` still need a shell and the commands they call. Tasks can invoke external tools. Features such as DNS and user lookups can depend on system configuration and glibc modules. The ordinary `cargo build --release` binary uses host libraries. Use the static CLI above for a standalone installation.

See the decisions on the [local store](decisions/2026-12-14_112849447_build-packages-in-a-local-store.md), [isolated builds](decisions/2026-12-20_153308740_isolate-native-builds-from-host-toolchains.md) and [static commands](decisions/2026-12-20_155824502_run-builds-in-linux-namespaces-and-link-native-commands-statically.md).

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
mise run test-machines  # offline QEMU round trip with a cached Forge build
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
