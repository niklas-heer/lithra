# Start Lithra from hexadecimal source

## Build TinyCC without host utilities

Start with a trusted static Lithra binary on x86-64 Linux. The kernel must allow 32-bit x86 programs and unprivileged user namespaces. Lithra needs a writable filesystem that allows execution, `/proc` and basic device nodes. You can leave the checkout, SDK, compilers and host libraries behind.

```sh
lithra bootstrap --fetch-only --cache sources
lithra bootstrap --offline --cache sources -o first
```

The first command downloads and verifies [three pinned archives](../src/plan/native/bootstrap/sources). You can move the cache to an offline machine or mount it read-only. The second command checks the hashes again and builds in a temporary directory beside the destination. Choose a new destination. Without `--offline`, Lithra fetches missing archives itself.

Lithra decodes the annotated hex0 source, verifies the 256 bytes and uses them to build kaem. Kaem runs the source archive’s recipe to reconstruct hex0 and build a 32-bit TinyCC. Lithra checks both programs against pinned hashes. The [cross compiler](../src/plan/native/bootstrap/cross.rs) then builds the first native 64-bit TinyCC with a small subset of musl. The seed’s parser handles only a few floating-point constants. A [second pass](../src/plan/native/bootstrap/musl.rs) rebuilds musl and TinyCC with the new runtime. As in the original build, musl omits complex math and uses generic math routines.

Before publishing `first/usr`, Lithra makes TinyCC reproduce itself byte for byte and compile a static C program. It runs that program in an empty root. It also checks the paths and SHA-256 hashes of all 234 installed files against the `./usr/` entries in the [full bootstrap manifest](../tests/fixtures/boots/full/outputs.sha256).

To repeat the isolation test from a checkout, run the [test harness](../scripts/check-initial) with a static CLI and populated cache.

```sh
scripts/check-initial ./lithra sources
```

The harness uses host utilities to set up the test and compare the results. Inside the private filesystem, Lithra sees only its own executable, the three archives, empty work directories and kernel process and device files. There is no network and `PATH` points to a missing directory.

I ran this test on x86-64 Linux with two static CLIs. One came from `mise run build-static`. The other came from the [source-built Rust 1.97.1 toolchain](#compare-two-full-rust-builds). Both reproduced all 234 files. The SHA-256 of the sorted manifest was `51735898ca5f87d6303cd23d9c206610c4b2e87a90f21448f982df4d4a86d4c5`.

## Build a Linux machine from TinyCC

Use the static CLI and the `first` directory from the previous step. The build needs [24 pinned archives](../src/plan/native/bootstrap/builder/sources), about 379 MiB. Allow several GiB for temporary files. You can move the cache to an offline machine after the first command.

```sh
lithra bootstrap --through builder --cache sources --fetch-only
lithra bootstrap --from-tinycc first --through builder --offline --cache sources -o builder
```

Omit `--from-tinycc first` to start at hex0. With a saved seed, Lithra copies `first/usr` and verifies all 234 files before running the compiler. A successful build writes a Linux kernel to `builder/boot/vmlinuz`, a compressed root filesystem to `builder/boot/initramfs.gz` and an unpacked copy to `builder/root`. Use a new destination each time.

### Boot the two files

The guest needs no network, disk or shared filesystem. From the checkout, run `scripts/boot-builder builder`. On another x86-64 machine with QEMU, boot the two files directly.

```sh
qemu-system-x86_64 -machine accel=kvm:tcg -nic none -no-reboot -nographic \
  -smp 4 -m 2560 -kernel builder/boot/vmlinuz -initrd builder/boot/initramfs.gz \
  -append 'console=ttyS0 quiet panic=-1 lithra.check lithra.stage=tinycc'
```

The machine starts without a compiler. It verifies the three source archives in its root filesystem and reconstructs TinyCC and musl from hex0. It checks every path and file hash against the reference manifest, then compiles and runs a static C program. Look for `LITHRA BOOTSTRAP PASSED (tinycc)` and `LITHRA SEED PASSED` before poweroff. Use `scripts/boot-builder builder --shell` to inspect the result in `/out/usr`. The serial shell has no job control. Run `tcc -static hello.c -o hello` to compile a program and `exit` to power off.

You can also run the [guest recipe](../src/plan/native/bootstrap/builder/rebuild) under Linux namespaces with a trusted machine directory. This uses the machine’s own archives.

```sh
lithra bootstrap --machine builder --offline -o rebuilt
```

### How Lithra builds the machine

1. TinyCC compiles bzip2. Lithra reads BusyBox’s configuration and applet declarations directly from source. TinyCC then builds the first shell and file utilities.
2. That shell [builds GNU Make, binutils, Bash, GNU Awk and the arithmetic libraries](../src/plan/native/bootstrap/builder/build). The initial linker uses file reads because memory mapping gave incorrect relocations in this build. GNU Awk generates GCC’s language option tables.
3. TinyCC builds GCC 4.7.4. The new C compiler rebuilds musl before linking the C++ standard library. The C++ compiler then builds GCC 10.5.0. Both stages compile and run a test program.
4. The [kernel recipe](../src/plan/native/bootstrap/builder/kernel) builds the parser generators, ELF tools and other prerequisites. GCC 10.5 compiles Linux and the [first process](../src/plan/native/bootstrap/builder/init.c). Lithra removes all three compilers, packs the filesystem and checks that its independent shell recipe reproduces the seed before publishing the directory.

The build trusts the static CLI and the host Linux kernel. The [isolation test](../scripts/check-initial) uses host utilities for setup and QEMU for the boot. Run `scripts/check-initial ./lithra sources --builder` to repeat the complete test. It gives the build no host programs, headers or libraries.

### Compare a second build

Start at hex0 with the same cache and compare the files you would boot. This rebuilds both compilers and Linux in a fresh directory.

```sh
lithra bootstrap --through builder --offline --cache sources -o from-hex0
cmp builder/boot/config from-hex0/boot/config
cmp builder/boot/vmlinuz from-hex0/boot/vmlinuz
cmp builder/boot/initramfs.gz from-hex0/boot/initramfs.gz
```

On December 20, 2026, the [saved TinyCC build](../tests/fixtures/boots/seed/from-tinycc.log) and the [hex0 build](../tests/fixtures/boots/seed/from-hex0.log) produced byte-identical [boot files](../tests/fixtures/boots/seed/machine.sha256). Both ran on the same x86-64 Linux host. Each build started in an empty directory with the same static CLI and 24 read-only archives. Only the first had access to a saved seed. I built that CLI with the source-built Rust 1.97.1 toolchain.

The first comparison exposed timestamps in the indexes of 20 static libraries. Enabling deterministic archives in binutils removed the differences. Both unpacked filesystems now match across all 2,494 regular files and 95 symbolic links.

### Keep a compiler checkpoint

Use `--through tools` to stop after the first GNU utilities or `--through gcc4` after the C++ test. For a reusable GCC 10.5 checkpoint, split the build in two.

```sh
lithra bootstrap --from-tinycc first --through gcc --offline --cache sources -o compilers
lithra bootstrap --from-gcc compilers --through builder --offline --cache sources -o second-builder
```

Only resume from a trusted GCC directory. Lithra executes its tools in an isolated copy. The checkpoint contains `/g4/bin` and `/compiler/bin` inside its root filesystem. The compiler tests use static linking.

The diskless machine checks the C seed. With the full cache, the CLI can take the seed from `--machine builder` through the same `tools`, `gcc4`, `gcc` and `builder` stages. These builds use musl.

## Build the Rust machine from TinyCC

Use a trusted static Lithra CLI and a trusted Lithra source checkout on x86-64 Linux. The kernel requirements are the same as for the [first compiler](#build-tinycc-without-host-utilities). From the checkout, point `--from-tinycc` at the verified seed and `--project` at the source tree.

```sh
lithra bootstrap --through rust-builder --fetch-only --cache sources
lithra bootstrap --from-tinycc first --through rust-builder --project . \
  --cache sources --offline -o rust-builder
scripts/boot-builder rust-builder
```

The cache holds 39 pinned source archives, about 512 MiB. The offline build runs without host utilities, compilers, runtime libraries or a previous machine. The CLI copies `Cargo.toml`, `Cargo.lock`, `LICENSE` and the contents of `src`, `benches`, `examples` and `scripts/seed`. The build executes recipes from the checkout. Use a clean source tree because the machine includes local changes and untracked files under those directories.

Omit `--from-tinycc first` to start at hex0. You can also use `--from-gcc compilers` with a trusted [GCC checkpoint](#keep-a-compiler-checkpoint). Choose a new output directory for each build.

### How the machine gets its tools

1. The [musl stages](#how-lithra-builds-the-machine) build both GCC versions, Linux and the kernel headers. A temporary static Python lets [glibc build its own runtime](../src/plan/native/bootstrap/builder/runtime). The new root gets a full BusyBox and GNU coreutils.
2. GCC 10.5 targets glibc to compile [GMP, MPFR, MPC and ISL](../src/plan/native/bootstrap/builder/math). The new filesystem starts again at hex0 and builds both GCC versions against glibc. This second compiler build costs time and gives the C++ tools a matching standard library.
3. The [final stage](../src/plan/native/bootstrap/builder/finish) builds Perl, Python, OpenSSL, Ninja, CMake and the other tools. Lithra removes the compiler mount and runs the [Rust prerequisite checks](../scripts/seed/root/check). It rebuilds and verifies all 234 seed files before packing the machine.

The result is a compiler-free build environment. The default boot runs the TinyCC check without a disk or network. Building Rust itself needs the [additional source archives and locked crates](#continue-through-rust). Keep the checkout and lockfile consistent with the machine.

To repeat the isolation test, run `scripts/check-initial ./lithra sources --rust-builder`. The script uses host tools for setup and comparison. It gives the CLI read-only access to the seed, sources and selected project paths, then boots the result with QEMU.

### Compare two Rust machines

On December 20, 2026, the [TinyCC build](../tests/fixtures/boots/rust-builder/repeated/from-tinycc.log) and [hex0 build](../tests/fixtures/boots/rust-builder/repeated/from-hex0.log) produced [identical boot files](../tests/fixtures/boots/rust-builder/repeated/machine.sha256). All 10,713 regular files in the root and all three boot files matched byte for byte. The 489 symlink targets and all modes matched too.

I ran both builds concurrently in separate empty directories on one x86-64 Linux host. They used the same static CLI and 39 read-only source archives. I gave them separate copies of the same project with different permissions on `examples/studio.lock` (`0600` and `0644`). Both archives stored it as `0644`. The builds took 73 minutes 45 seconds and 74 minutes 37 seconds, respectively.

Both machines booted in QEMU without a disk or network and rebuilt TinyCC from hex0. With a read-only disk containing GCC, mrustc and the Rust standard library, each guest compiled and ran C++ and Rust programs. The Rust program printed `Lithra 28`.

I then used [scripts/rebuild](../scripts/rebuild) with each machine, the same source-built Rust 1.97.1 toolchain and 151 locked crates. The two static Lithra executables matched byte for byte. The logs include the boot output and CLI hashes. These runs did not rebuild the Rust release compilers or test different hosts.

To repeat the machine comparison, use a static CLI, a trusted checkout and a populated cache. The script runs the two builds in sequence on x86-64 Linux.

```sh
scripts/check-initial ./lithra sources --reproduce-rust-builder
```

The script verifies the initial TinyCC seed and mounts it read-only for the first build. The second build starts from hex0 in an empty directory. It cannot see the seed or the first machine. The script compares both results, boots each in QEMU without disks or networking, then removes its temporary files.

To keep the outputs, build one machine with `--from-tinycc` as shown above. Omit that argument for the second build and choose a different output directory.

```sh
lithra bootstrap --through rust-builder --project . --cache sources --offline -o from-hex0
scripts/compare-rust-machines rust-builder from-hex0 > matched.sha256
```

The [comparison script](../scripts/compare-rust-machines) checks every file byte for byte, including the compressed initramfs. It also checks paths, types, permissions and symlink targets. It rejects regular files shared between the two machines and ignores host ownership and modification times on unpacked files. On success it prints six hashes for the boot files, project archive and input lists.

Lithra copies project files with mode `0644` or `0755` according to the owner execute bit that Git tracks. It leaves the checkout untouched. This keeps local read and write permissions out of the project archive. Changing the source, lockfile or recipes can still change the image.

### Compare Rust machines on separate hosts

On December 20, 2026, a ThinkPad and a Fly.io Machine built byte-identical Rust build environments from hex0. I downloaded the Fly output and [compared the directories](../tests/fixtures/boots/rust-builder/cross-host/comparison.log). All 10,716 files matched byte for byte, including the kernel and compressed initramfs. All modes and 489 symlink targets matched too.

The [ThinkPad](../tests/fixtures/boots/rust-builder/repeated/from-hex0.log) ran Linux `7.3.6-17-omarchy` on a Ryzen 7 PRO 7840U. The [Fly build](../tests/fixtures/boots/rust-builder/cross-host/fly.log) ran Linux `6.12.122-fly` on four AMD EPYC vCPUs with 8 GiB of RAM. It took 84 minutes and 15 seconds.

Both builds used the same static Lithra launcher, 39 pinned source archives and project files. Each started with an empty output directory. The Fly host used Debian tools to launch the job and collect the results. Only the launcher, project files, archives, kernel interfaces and writable scratch space were visible inside the offline build. The Fly build had no access to the ThinkPad outputs or expected hashes.

I booted the downloaded Fly image locally in QEMU without disks or networking. It rebuilt TinyCC from hex0. On a second boot with a saved compiler disk attached read-only, GCC and mrustc compiled the C++ and Rust probes. Both programs ran successfully.

This comparison covers the compiler-free environment that can build Rust. A [separate experiment](#compare-rust-releases-across-hosts) compared the complete Rust 1.97.1 release on the same two host types.

To repeat the recorded comparison, use a clean checkout of `43c8464` on x86-64 Linux and build the static CLI with `mise run build-static`. Put `target/x86_64-unknown-linux-musl/release` on PATH. The ThinkPad and Fly project inputs were identical at `ad9f231` and `43c8464`.

```sh
lithra bootstrap --through rust-builder --fetch-only --cache sources
lithra bootstrap --through rust-builder --project . --cache sources --offline -o from-hex0
scripts/compare-rust-machines --manifest from-hex0 > local.manifest
diff -u tests/fixtures/boots/rust-builder/repeated/thinkpad.manifest local.manifest
```

For another revision, build it independently on both hosts and compare their reports with each other. Only the small reports need to travel between hosts. A matching report verifies the outputs by SHA-256. Keep each host's build log and record the revision and starting point to document how it was built.

The first six lines identify the boot files, project archive and input lists. Three more SHA-256 hashes cover the unpacked machine, including the boot directory.

- `machine.tree` covers relative paths, types and permission bits.
- `contents` covers the SHA-256 and relative path of every regular file.
- `targets` covers symlink targets in link path order, without following them.

The script uses GNU tools, byte ordering and NUL separators. Host ownership, timestamps and inode numbers do not enter the report. If the reports differ, [compare the two directories](#compare-two-rust-machines) on one host to locate the changed files.

### Check the temporary GCC compilers across hosts

The Rust machine removes its temporary compilers before packing the image. To check those compilers directly, use a CLI built with the archive ordering fix and the same source cache.

```sh
lithra bootstrap --through gcc --cache sources --offline -o gcc-checkpoint
scripts/check-gcc-checkpoint gcc-checkpoint
```

On December 20, 2026, the initial musl builds on the ThinkPad and Fly differed in GCC 4.7.4’s `libstdc++.a`. All 124 extracted object files matched. Libtool added them to the archive in filesystem order. Fifteen installed GCC 10.5.0 executables also differed.

The [musl bootstrap](../src/plan/native/bootstrap/builder/build) now sorts each group of objects before archiving it, as the [glibc bootstrap](../scripts/seed/gcc) already did. I rebuilt the GCC checkpoint from hex0 on both hosts with this change. The [checkpoint check](../scripts/check-gcc-checkpoint) covers 2,017 regular files, including 720 under `g4` and 933 under `compiler`. Both checkpoints matched the [same manifest](../tests/fixtures/boots/rust-builder/cross-host/gcc.manifest), including paths, modes and symlink targets.

I also built the complete machine locally from the corrected checkpoint. Only `root/recipe/project.tar` and the initramfs containing it changed because the project includes the updated recipe. The two-host image comparison above used the earlier recipe.

### Compile a Rust program from source

To test the machine without building LLVM or the release compilers, add the pinned mrustc and Rust 1.90 source archives. The first command uses host utilities for the download. The second runs offline with the machine's own tools.

```sh
scripts/bootstrap --rust-std --cache sources --fetch-only
lithra bootstrap --machine rust-builder --cache sources --through rust-std --offline -o first-rust
```

The [Rust recipe](../scripts/seed/rust) starts after both GCC stages. It compiles mrustc with C++, builds the Rust standard library, and runs a Rust program twice. The second run uses the installed library under `/out/rust/lib`. Look for `LITHRA BOOTSTRAP PASSED (rust-std)`.

On December 20, 2026, the [isolated test](../tests/fixtures/boots/rust-builder/rust-std.log) took 16 minutes and 55 seconds on x86-64 Linux. I used the compiler-free prototype built during development, seven pinned archives and a static CLI. This test stopped at the standard library.

### What the published machine ran

The [complete build and diskless boot](../tests/fixtures/boots/rust-builder/build.log) took 47 minutes and 16 seconds on December 20, 2026. The build started with the standalone TinyCC seed. It used the 39 pinned archives, a static CLI and the read-only project inputs listed above. The [recorded hashes](../tests/fixtures/boots/rust-builder/machine.sha256) identify this build.

I booted the published machine again with the prototype's GCC, mrustc and standard library on a read-only test disk. I used the host's `mke2fs` to prepare that disk. The guest [compiled and ran C++ and Rust programs](../tests/fixtures/boots/rust-builder/rust-vm.log) without a network. The Rust program printed `Lithra 28`.

In a separate offline check, the machine [rebuilt the static CLI](../tests/fixtures/boots/rust-builder/cli.log) with 151 locked crates and the existing [source-built Rust 1.97.1 toolchain](#compare-two-full-rust-builds). That CLI reproduced all 234 seed files. See [the full Rust builds](#compare-two-full-rust-builds) for the separate compiler comparison.

### Rebuild with a Rust machine

For a trusted machine prepared for Rust, supply the offline cache for its recipe. This starts again at hex0 and uses the machine’s project snapshot.

```sh
lithra bootstrap --machine scratch/rust-builder --through rust --offline --cache scratch/compiler-sources -o scratch/rust
```

This run can take hours. The machine cache covers the build tools and Linux. Follow [the Rust instructions](#continue-through-rust) to prepare the remaining sources.

## Start without Lithra

Use [scripts/bootstrap](../scripts/bootstrap) to build the first compiler before you have Lithra, Cargo, GCC or Clang. Run it from a trusted checkout. Start with the short test.

```sh
scripts/bootstrap --tinycc -o scratch/first
scripts/bootstrap --tinycc --offline -o scratch/second
cmp scratch/first/usr/bin/tcc scratch/second/usr/bin/tcc
```

Each run starts in an empty directory. The script downloads [pinned sources](../scripts/seed/sources) into `scratch/compiler-sources`. Change the location with `--cache DIR`. Offline mode verifies each archive again and fails if any input is missing or damaged. Choose a new output directory for each run. The script publishes it after all requested stages pass. If compilation fails, look for the path to the saved log in the error output.

## Reproduce TinyCC and musl on another machine

On December 20, 2026, a Linux ThinkPad and an Apple M4 MacBook Air independently built the same x86-64 Linux toolchain. All 234 files (3,664,840 bytes) matched the `./usr/` entries in the [full bootstrap manifest](../tests/fixtures/boots/full/outputs.sha256). The [Linux](../tests/fixtures/boots/cross-host/linux.log) and [macOS](../tests/fixtures/boots/cross-host/macos.log) reports show three SHA-256 hashes. They cover TinyCC, musl’s static library and the manifest of all 234 files.

Run this from a trusted checkout on each host. You need Bash, a C compiler, GNU Make, tar, curl and either sha256sum or shasum. On Apple Silicon, install the Xcode command line tools and Rosetta first.

```sh
scripts/check-cross-host
```

The [check](../scripts/check-cross-host) downloads only the [pinned TinyCC and musl sources](../scripts/seed/sources) and verifies both archives. For an offline run, use `scripts/check-cross-host scratch/compiler-sources` with both archives already in that directory.

Each host builds a temporary compiler. The ThinkPad used GCC 16.2.1 on an AMD Ryzen 7 PRO 7840U. The Mac used Apple Clang 21.0.0 on macOS 27.0. Rosetta ran the Mac’s x86-64 helper so TinyCC could evaluate `long double` constants with x86 precision. The Mac run used `shasum -a 256` because its `sha256sum -c` rejected input from a pipe. The script now selects shasum on macOS.

The helper builds the runtime libraries, headers and static TinyCC. The check compares sorted paths and file contents, prints a diff on mismatch and removes the temporary tree. On x86-64 Linux it also uses the new toolchain to compile and run a C program.

This check starts with the host compiler and stops at TinyCC and musl. Both [full builds from hex0 through Rust](#compare-two-full-rust-builds) ran on the same Linux machine. The [checkpoint test](#rebuild-gcc-runtimes-and-the-rust-lexer-on-two-machines) covers parts of both toolchains on two physical machines.

## Rebuild GCC runtimes and the Rust lexer on two machines

On December 20, 2026, a Linux ThinkPad and an M4 MacBook Air rebuilt **28 identical files**. Both booted the [same diskless x86-64 Linux guest](../tests/fixtures/boots/replay/SHA256SUMS) without a network or shared directories. The [ThinkPad](../tests/fixtures/boots/replay/linux.log) used KVM. The [Mac](../tests/fixtures/boots/replay/macos.log) used QEMU 11.2.0 with software emulation.

The guest started with GCC 4.7.4, GCC 10.5.0 and Rust 1.97.1 from an earlier hex0 build. It rebuilt two sets of files.

- Each GCC compiled its runtime library, coverage library and nine startup objects. All 22 files also matched the [two full builds](../tests/fixtures/boots/full/outputs.sha256). GCC 10 records header paths in debug data. The [guest script](../scripts/replay-init) maps the include path back to the original spelling, including the `/./` component.
- Rust compiled `rustc_lexer`, its three dependencies and a program that runs the lexer on its own source. The program checked that the tokens covered every byte. The four libraries, executable and list of 8,403 tokens matched across machines.

The Mac replay used existing GCC and Rust compiler executables. The [GCC checkpoint](#check-the-temporary-gcc-compilers-across-hosts) and [full Rust release](#compare-rust-releases-across-hosts) comparisons ran separately on x86-64 Linux hosts.

### Check the recorded results

```sh
reports=tests/fixtures/boots/replay
scripts/compare-replays "$reports/linux.log" "$reports/macos.log"
```

The [comparison](../scripts/compare-replays) checks the GCC hashes against the full builds and compares all 28 paths and hashes. It rejects missing outputs, failed boots and repeated boot IDs. Boot IDs distinguish guest runs. They cannot establish which physical machines ran them.

### Repeat the check from saved builds

On Linux, use a trusted [builder](#start-again-without-the-host-filesystem), the extracted `/out` from a [full build](#compare-two-full-rust-builds) and a saved [GCC work disk](#compare-two-gcc-builds). The GCC disk retains generated headers and Makefiles that the full Rust boot deletes. The source cache must contain the pinned `gcc`, `gcc10` and `rustc-1.97.1` archives.

```sh
mkdir scratch/gcc-inputs
debugfs -R 'rdump /src scratch/gcc-inputs' scratch/gcc-b.img
scripts/pack-replay scratch/builder scratch/first/out scratch/gcc-inputs/src \
    scratch/compiler-sources scratch/replay-image
```

The [packer](../scripts/pack-replay) verifies the installed compiler files and source archives, then removes the runtime outputs before packing. It uses Bash, GNU core utilities, GNU tar, gzip, bzip2, xz and Python 3. Use trusted build trees because the guest runs their Makefiles.

Copy the image directory to the other host and check its hashes against the sender’s copy. On each host, run the [launcher](../scripts/boot-replay) with `qemu-system-x86_64` on your path. It allocates three virtual CPUs and 2,560 MiB of RAM and limits the run to ten minutes.

```sh
scripts/boot-replay scratch/replay-image >scratch/replay.log
```

Keep each log under a distinct name and pass both paths to `scripts/compare-replays`. After the cross-machine run, I added a check that the guest script runs only as process 1. Packing from two separate compiler checkpoints then produced [identical boot files](../tests/fixtures/boots/replay/second.sha256). Only `/init` changed in the guest. The [second Linux run](../tests/fixtures/boots/replay/linux-second.log) reproduced all 28 outputs.

## Host requirements for the first machine

These requirements apply to the shell scripts that prepare the Rust machine. With a static CLI, use the [TinyCC route](#build-the-rust-machine-from-tinycc) to prepare the Rust machine without these host utilities.

I tested on x86-64 Linux with 32-bit x86 execution and unprivileged user namespaces enabled. The scripts assume the merged `/usr` layout used by Arch Linux, with glibc startup objects in `/usr/lib` and the dynamic loader at `/lib64/ld-linux-x86-64.so.2`. A kernel that cannot execute 32-bit ELF files will stop at the first program.

The [launcher](../scripts/isolate) uses the static Lithra CLI when available, then the release CLI. Set `LITHRA_LAUNCHER` to select another Lithra executable. Before the first CLI exists, the launcher uses Bash and the util-linux commands `unshare`, `mount` and `setpriv`.

Install Bash, curl, GNU tar, gzip, bzip2, xz, GNU Make, binutils, Bison, Flex, Perl and the [listed utilities](../src/plan/forge/sandbox). Install Python, CMake, Ninja and pkg-config for the sandbox. The compiler builds use system headers and libraries including glibc, GMP, MPFR, MPC and zlib. The full Rust build also uses OpenSSL, libssh2 and libcurl. The full Rust experiment needs Git and Python 3.11 or newer. The first builds can occupy several cores for minutes. Forge also builds a second GCC and a Linux kernel.

## How to check the chain

These steps describe the `scripts/bootstrap` path. The [standalone CLI](#build-tinycc-without-host-utilities) handles decoding and linking itself.

1. Bash decodes the 256-byte [hex0 program](https://github.com/cosinusoidally/tcc_bootstrap_alt/tree/2b4d39d0cb2346566d84d995d25b2a3131321ec0) and checks its SHA-256. The first programs run with only the source tree and a device filesystem. They recreate the seed and produce a 32-bit TinyCC whose digest must match the pin.
2. That compiler builds a cross compiler. It emits x86-64 code for a native TinyCC. The [recipe](../scripts/seed/build) compiles the revision used by Forge twice and compares the binaries. It repeats the comparison with a static build and runs a C program in a separate root containing only the new toolchain. This small musl build omits complex math and architecture-specific math optimizations.
3. `--gcc4` continues through GCC 4.7.4 and its C++ standard library. The default continues through GCC 10.5 and runs a C++17 program. Use the latter compiler in `modern/bin`.
4. `--mrustc` builds [mrustc](https://github.com/thepowersgang/mrustc) with that C++ compiler. `--rust-std` builds the Rust 1.90 standard library and runs a Rust program. This compiler has its own metadata format. Keep the files in `rust/lib` together.

The script uses the header sources bundled with tcc_bootstrap_alt. The seed and compiler checks detect changes in the pinned chain. They cannot establish that the source code, host kernel, assembler, linker, shell or system libraries are trustworthy. The later stages mount host libraries and headers read-only. The sandbox exposes selected utilities under `/usr/bin` and hides the host GCC back ends and C++ headers.

## Build a bootable system

```sh
scripts/bootstrap --forge -o scratch/source
qemu-system-x86_64 -m 384 -nographic -nic none -no-reboot \
  -kernel scratch/source/boot/vmlinuz -initrd scratch/source/boot/initramfs.gz \
  -append 'console=ttyS0 quiet panic=-1 lithra.check'
```

The [source list](../scripts/seed/forge-sources) lets this command run without the Morrow evaluator. A [test](../tests/system.rs) checks every URL and digest against the evaluated Forge recipe. The script uses the regular [SDK builder](../src/plan/forge/bootstrap), then builds Linux in a fresh root with the new SDK. The guest rebuilds TinyCC and compiles a C program. Look for `LITHRA CHECK PASSED`.

If you already have the CLI, you can select the same initial compiler for ordinary Forge builds.

```sh
scripts/bootstrap -o scratch/compilers
LITHRA_SOURCE_CC="$PWD/scratch/compilers" lithra install forge -o live
```

The store keys include the contents of `modern` and the sandbox script. The CLI fails if you select an incomplete toolchain. It trusts the directory you supply. Leave the variable unset to use the usual host compiler.

## Start again without the host filesystem

Prepare the machine once. The first command builds the Forge seed. Skip it if you already have that directory. The second uses Git to take a project snapshot. The machine runs its own Python and gzip to write the boot archive. It builds a kernel with 32-bit execution enabled, a C library, arithmetic libraries and the [tools for the Rust build](../scripts/seed/root/sources). It removes the temporary GCC compilers before packing the image.

```sh
scripts/bootstrap --forge -o scratch/source
scripts/toolroot --seed scratch/source -o scratch/builder
scripts/boot-builder scratch/builder
```

[The launcher](../scripts/boot-builder) runs QEMU with four CPUs, 2.5 GiB of RAM, no disks and no network adapter. The guest carries three source archives. It decodes hex0, rebuilds TinyCC, runs a C program and powers off. Look for `LITHRA SEED PASSED`. The process also checks which stage passed. To inspect the running system, omit `lithra.check` from the kernel command line.

```sh
qemu-system-x86_64 -machine accel=kvm:tcg -m 2560 -smp 4 -nic none -nographic -no-reboot \
  -kernel scratch/builder/boot/vmlinuz -initrd scratch/builder/boot/initramfs.gz \
  -append 'console=ttyS0 quiet panic=-1'
```

The guest uses its own kernel, shell, headers, libraries, assembler and linker. The host still prepares the first machine and launches QEMU. This test cannot establish that the original build tools were trustworthy. See the [decision](../decisions/2026-12-16_030342361_rebuild-compilers-inside-a-disconnected-machine.md).

## Rebuild the builder

Once you have a builder, it can [make its successor](../scripts/seed/root/renew) offline. Each generation keeps the previous project snapshot. It rebuilds the SDK, Linux, glibc, arithmetic libraries, Python, Perl, CMake and the other tools. It removes both temporary compilers before packing the new machine.

To upgrade an existing machine, use the same source cache you populated with `scripts/bootstrap --forge` and `scripts/toolroot`. The [local launcher](../scripts/renew) uses Bash, core utilities, the namespace launcher and the host Linux kernel. The build sees only the previous machine, pinned archives, recipes, kernel configuration and a private workspace.

```sh
scripts/renew scratch/builder -o scratch/next
scripts/boot-builder scratch/next
```

By default the first command builds GCC from hex0. To reuse a trusted GCC 10 checkpoint from [scripts/rebuild](../scripts/rebuild), add `--from-gcc DIR`. The directory must contain `modern/bin/g++`. Either way, the next machine carries the sources to start again from hex0. Missing or damaged inputs stop the build before compilation.

### Boot without a host build environment

Find `EFI/BOOT/BOOTX64.EFI` and `boot/renew.cpio` in the new machine. The first file contains the Linux kernel and a compiler-free filesystem. It can run the TinyCC bootstrap by itself. The second holds the pinned sources for another generation. No host directory, compiler, headers, libraries, archive tools or network are needed in the guest.

```sh
scripts/boot-builder scratch/next --renew --disk scratch/generation.img
```

This command needs the complete machine directory, including `root/sdk/bin/busybox` to create the sparse 24 GiB work disk. It assigns 8 GiB of RAM to the guest. Look for `LITHRA BOOTSTRAP PASSED (renew)` and `LITHRA SEED PASSED`. The disk holds the new machine in `next/` and logs for the individual builds. Add `--shell` to inspect `/work/next` before poweroff. Supply a fresh path for each run.

After shutdown, you can copy the new machine out of a trusted work disk with Linux `debugfs`. This step only retrieves the output. The guest has already built and packed it. When run as a regular user, `rdump` may report that it could not restore root ownership. Check the extracted tree by repacking it and comparing the result with the guest archive.

```sh
mkdir scratch/retrieved
debugfs -R 'rdump /next scratch/retrieved' scratch/generation.img
bash scripts/seed/root/archive scratch/retrieved/next/root | cmp - scratch/retrieved/next/boot/initramfs.gz
scripts/boot-builder scratch/retrieved/next
```

Compare the machine you booted with the one it built.

```sh
for file in boot/config boot/vmlinuz boot/initramfs.gz boot/renew.cpio EFI/BOOT/BOOTX64.EFI; do
    cmp "scratch/next/$file" "scratch/retrieved/next/$file" || exit 1
done
```

On December 17, 2026, all five files matched byte for byte. I made the first machine in a namespace with a saved GCC 10.5.0 compiler. That machine booted in QEMU and rebuilt everything from hex0, including GCC. The rebuilt machine booted and reproduced the TinyCC hash. Its standalone EFI file had SHA-256 `747240a1c34cbf6387b5cf503120aca6acf0bd5098706c429842984ce8027e92`.

This comparison used a fixed snapshot of the builder before the Rust run. Replacing the recipes or project snapshot changes the initramfs and EFI file. The two generations used the same target architecture, Perl configuration and archive timestamps. Bison and Flex could find M4 after the temporary SDK was gone.

To rebuild elsewhere, copy just the two boot files and omit `--disk`. The launcher requests 24 GiB of RAM. You can also boot them directly.

```sh
qemu-system-x86_64 -machine accel=kvm:tcg -m 24576 -smp 4 -nic none -nographic -no-reboot \
  -kernel scratch/next/EFI/BOOT/BOOTX64.EFI -initrd scratch/next/boot/renew.cpio \
  -append 'lithra.stage=renew'
```

The diskless machine loses its work when it shuts down. Omitting `-initrd` and `-append` boots the shorter TinyCC test. Both commands use QEMU's Linux boot protocol.

This [rebuild](../decisions/2026-12-16_161517548_rebuild-the-builder-offline.md) still trusts the first machine and its recipes. Its own shell, assembler and linker participate in making their replacements. Rebuilding the machine does not rebuild Rust. Use the resulting machine for the [full Rust bootstrap](#continue-through-rust).

### Boot from UEFI firmware

[Pack the standalone file](../scripts/pack-efi) into a 256 MiB FAT32 volume. Lithra's own BusyBox formats a private file and its Python installs the application at `EFI/BOOT/BOOTX64.EFI`. The command refuses an existing output path. Two runs with the same application produced identical volumes.

```sh
scripts/pack-efi scratch/next -o scratch/lithra.img
```

I tested with the x86-64 EDK II firmware bundled in the [pinned QEMU 10.0.2 source archive](../scripts/build-emulator). Extract and decompress `pc-bios/edk2-x86_64-code.fd.bz2` and `pc-bios/edk2-i386-vars.fd.bz2` into `scratch/`. Use a private copy for the writable variables.

```sh
cp scratch/edk2-i386-vars.fd scratch/test-vars.fd
qemu-system-x86_64 -machine accel=kvm -smp 3 -m 2560 -nic none -no-reboot \
  -nodefaults -serial stdio -display none \
  -drive if=pflash,unit=0,format=raw,readonly=on,file=scratch/edk2-x86_64-code.fd \
  -drive if=pflash,unit=1,format=raw,file=scratch/test-vars.fd \
  -drive format=raw,if=virtio,readonly=on,file=scratch/lithra.img
```

The firmware found the application on the read-only disk. The guest printed `LITHRA BOOTSTRAP PASSED (tinycc)` and `LITHRA SEED PASSED`, then opened a shell. Type `exit` to power off. The default application is unsigned.

### Test Secure Boot in a VM

On December 18, 2026, EDK II rejected the unsigned volume with `Access Denied`. The same firmware accepted a volume signed with the test certificate. That guest rebuilt TinyCC and reproduced its hash. This test covered the standalone builder in QEMU. I have yet to test physical hardware. The two full Rust builds used direct kernel boot.

Use `--sign KEY CERT` to sign a private copy of the EFI application before packing. This option needs `sbsign` and `sbverify` on the host. A failed signature check stops publication. The signing key stays outside the guest. The original EFI file stays unchanged.

For a disposable test, extract `edk2-x86_64-secure-code.fd` from the same QEMU archive as above. Use OpenSSL and `virt-fw-vars` from virt-firmware 26.4. The following commands create a test key and enroll its certificate in a private copy of the VM variables. They leave the host firmware alone.

```sh
(
    set -eu
    umask 077
    keys=$(mktemp -d)
    trap 'rm -rf "$keys"' EXIT
    openssl req -new -x509 -newkey rsa:2048 -nodes -days 2 -subj '/CN=Lithra test/' \
        -keyout "$keys/key" -out "$keys/cert"
    guid=520edec6-5073-4f20-ab67-1dedeb3d6201
    virt-fw-vars -i scratch/edk2-i386-vars.fd -o scratch/enrolled.fd --sb \
        --set-pk "$guid" "$keys/cert" --add-kek "$guid" "$keys/cert" --add-db "$guid" "$keys/cert"
    scripts/pack-efi scratch/next -o scratch/signed.img --sign "$keys/key" "$keys/cert"
)
```

Boot each volume with a fresh copy of the enrolled variables. Stop QEMU after firmware rejects the unsigned image. Use `exit` at the shell prompt after the signed guest passes.

```sh
for volume in lithra signed; do
    cp scratch/enrolled.fd "scratch/$volume-vars.fd"
    qemu-system-x86_64 -machine q35,accel=kvm,smm=on -global driver=cfi.pflash01,property=secure,value=on \
        -smp 3 -m 2560 -nic none -no-reboot -nodefaults -serial stdio -display none \
        -drive if=pflash,unit=0,format=raw,readonly=on,file=scratch/edk2-x86_64-secure-code.fd \
        -drive "if=pflash,unit=1,format=raw,file=scratch/$volume-vars.fd" \
        -drive "format=raw,if=virtio,readonly=on,file=scratch/$volume.img"
done
```

## Keep the compiler

Run [the same recipe](../scripts/seed/root/rebuild) in Linux namespaces to publish the result directly to a directory. This shares the host kernel, so it requires 32-bit execution. The build can see its own processes, the prepared filesystem, offline cache, working directory, temporary files and device nodes. It refuses to start if a compiler is on its path.

```sh
scripts/rebuild scratch/builder --gcc4 -o scratch/closed
cmp scratch/source/usr/bin/tcc scratch/closed/usr/bin/tcc
```

For a VM with persistent output, supply a new disk image name. The launcher creates an empty filesystem in a private file and attaches the sources as a second, read-only disk. The guest leaves the compiler in `out/` and the build log in `log` on the work disk. The launcher refuses an existing destination.

```sh
scripts/boot-builder scratch/builder --gcc4 --disk scratch/gcc4.img
scripts/boot-builder scratch/builder --gcc4 --run scratch/gcc4.img
```

The second boot uses only the saved work disk, mounted read-only. It compiles a fresh C++ program in RAM. Supply a trusted disk and the stage you want to test. With `--rust-std`, the guest also compiles a Rust program. Look for `Lithra 28` followed by `LITHRA REUSE PASSED (rust-std)`. A reuse check tests an existing toolchain. It cannot certify how the toolchain was built.

### Compare two GCC builds

Two offline x86-64 VMs started at hex0 and built GCC 4.7.4 and 10.5.0 on December 18, 2026. All 1,899 regular files matched byte for byte. The comparison covered both GCC installations, TinyCC and musl. The paths, permissions and symlink targets matched too. The [first log](../tests/fixtures/boots/gcc-a.log) and [second log](../tests/fixtures/boots/gcc-b.log) show different boot IDs. Both guests printed the same SHA-256 for the file manifest.

To repeat the check without building Rust, use a [compiler-free builder](#start-again-without-the-host-filesystem) with the current recipes. The two guests need separate blank work disks. Use Bash, GNU core utilities, GNU find and `debugfs`. Extract only your own trusted images after shutdown. The extraction can report that it could not restore root ownership.

```sh
set -eo pipefail
for run in gcc-a gcc-b; do
    mkdir "scratch/$run"
    scripts/boot-builder scratch/builder --gcc --disk "scratch/$run.img" | tee "scratch/$run.log"
    debugfs -R "rdump /out scratch/$run" "scratch/$run.img"
done
scripts/compare-gcc-boots scratch/gcc-a.log scratch/gcc-a/out \
    scratch/gcc-b.log scratch/gcc-b/out >scratch/gcc.sha256
sha256sum scratch/gcc.sha256
```

The [comparison tool](../scripts/compare-gcc-boots) checks each extracted tree against the manifest hash printed by its guest. It then compares each pair of regular files with `cmp`. For the [recorded builder](../tests/fixtures/boots/gcc-builder.sha256), the manifest hash was `07c63f3f5bdad931a0391f9b5df6bc23fae49f4f0073b3edd4670af1d12deda0`. The two VMs ran on the same physical host.

Earlier builds differed in 27 GCC files. Libtool collected objects for GCC 4.7's C++ library in filesystem order. The [GCC recipe](../scripts/seed/gcc) now sorts each group of objects before archiving it. Both builds also use deterministic mode in `ar` and `ranlib`. This matters before linking because GCC includes a checksum of its build libraries in its compiler front ends.

### Run from hex0 through Lithra

Start with the compiler-free machine above. Fetch the Rust 1.90 sources and locked crates, then disconnect. The last command builds the compiler and the CLI in the same workspace. It checks the crate archives before starting the compiler. This path uses the [Rust 1.90 compatibility build](#build-lithra-with-the-first-compiler).

```sh
scripts/bootstrap --rustc --fetch-only
scripts/bootstrap --crates --fetch-only
scripts/rebuild scratch/builder --lithra --work scratch/cli-work -o scratch/complete
scratch/complete/lithra/bin/lithra plan forge
```

If the Rust stage fails, retry with `--resume scratch/cli-work` in place of `--work scratch/cli-work`. The output contains both the compiler and the CLI. You can pass `scratch/complete` to `scripts/pack-rust --from-rustc`.

To run the same sequence in a VM, replace the last two commands with the one below. Allow 12 GiB of RAM and space for a 48 GiB sparse disk. The guest has a read-only source disk and an empty work disk. Its shell opens after the build succeeds.

```sh
scripts/boot-builder scratch/builder --lithra --disk scratch/complete.img --shell
```

### Build rustc and Cargo 1.90

Use `--rustc` to stop at the first self-built Rust toolchain. This goes beyond the `--rust-std` check, which uses mrustc directly. The [Cargo check](../scripts/seed/cargo-check) creates a Rust 2024 project in a temporary directory, builds it offline with an empty Cargo home and checks its output.

```sh
scripts/bootstrap --rustc --fetch-only
scripts/rebuild scratch/builder --rustc --work scratch/rust90-work -o scratch/rust90
```

For a VM, use the two commands below instead of the second command above. The first boot builds the tools and the second uses a read-only disk. The work disk can grow to 48 GiB. The first boot requests 12 GiB of RAM.

```sh
scripts/boot-builder scratch/builder --rustc --disk scratch/rust90.img
scripts/boot-builder scratch/builder --rustc --run scratch/rust90.img
```

Add `--shell` to stay in the guest after the check. Try `vi sum.rs`, then `rustc sum.rs -o demo && ./demo`. Type `exit` to power off. The shell starts in RAM and leaves the work disk untouched. The launcher can use the local emulator from `mise run build-emulator` when QEMU is absent from your path.

### Build Lithra with the first compiler

Use the machine and the Rust 1.90 output from the previous section. Fetch the locked crates from the checkout you used to prepare the machine. Only the fetch needs network access.

```sh
scripts/bootstrap --crates --fetch-only
scripts/rebuild scratch/builder --from-rustc scratch/rust90 --jobs 1 -o scratch/cli
scratch/cli/bin/lithra plan forge
```

The [build script](../scripts/seed/root/lithra) starts with an empty Cargo home. It verifies the crates against the machine's copy of Cargo.lock and builds the CLI offline. It runs the CLI and evaluates the Forge recipe before publishing the directory. The Rust 1.97.1 release build links statically. The earlier Rust 1.90 debug checkpoint still needs compatible glibc libraries.

If you have a release build, [compare the two executables](../scripts/check-source-cli). This optional check runs both with an empty environment and a missing tool path. It compares all bundled plans, a changed option, a local recipe and three error cases.

```sh
scripts/check-source-cli scratch/cli/bin/lithra target/release/lithra
```

For the VM, use the saved Rust 1.90 work disk instead of the directory. The launcher attaches the disk and the crate archives read-only. The guest builds Lithra in RAM. With `--shell`, you can run `lithra plan forge` yourself. Exit to discard the build.

```sh
scripts/boot-builder scratch/builder --lithra --run scratch/rust90.img --shell
```

This is a compatibility experiment. Lithra declares Rust 1.97.1 and the locked Morrow crates declare Rust 1.97. Only this build uses Cargo's `--ignore-rust-version` flag. It keeps `--frozen` and uses the development profile with debug symbols disabled. A wrapper removes the compiler's `-stable-mrustc` suffix when the rustversion crate asks for a standard version string. The crate sees the actual version, 1.90.0. A dependency update could require a newer compiler.

### Take the build to another machine

Use the output of the [full bootstrap](#continue-through-rust) for a release build with Rust 1.97.1. The image includes that compiler, the locked crates and the project snapshot from the machine. Packing does not rebuild the compiler. Use a trusted machine and compiler directory.

```sh
scripts/pack-rust scratch/builder --from-rustc scratch/from-source -o scratch/portable
scripts/boot-builder scratch/portable --lithra --shell
```

For the shorter compatibility build, substitute `scratch/rust90` for `scratch/from-source`. Only the 1.90 checkpoint uses the version override.

Copy just `boot/vmlinuz` and `boot/initramfs.gz` from the output. From the directory containing those files, QEMU can start the build directly. It needs no checkout, disks, network adapter or shared folders.

```sh
qemu-system-x86_64 -machine accel=kvm:tcg -m 6144 -smp 4 -nic none -nographic -no-reboot \
  -kernel vmlinuz -initrd initramfs.gz -append 'console=ttyS0 quiet panic=-1 lithra.stage=lithra'
```

The guest checks the crate archives, compiles Lithra and prints the Forge plan. Look for `LITHRA CLI PASSED` and `LITHRA SEED PASSED`. Try `lithra list` and `lithra plan toolbox` in the shell. Add `lithra.check` to the kernel command line for automatic shutdown. All changes live in RAM.

### Continue through Rust

This path builds the release CLI with Rust 1.97.1 and enforces the declared minimum Rust version. Fetch the Rust releases and every crate from the lock file before disconnecting. Use the same checkout for the download and the machine. The machine contains a snapshot of Lithra from the time you ran `scripts/toolroot`.

```sh
scripts/bootstrap --rust --fetch-only
scripts/rebuild scratch/builder --rust --work scratch/long-build -o scratch/from-source
scratch/from-source/lithra/bin/lithra plan forge
```

The output includes the compiler in `rust/bin` and the executable in `lithra/bin`. To compile the project again with a fresh Cargo home and the saved compiler, run the following command.

```sh
scripts/rebuild scratch/builder --from-rustc scratch/from-source -o scratch/rebuilt-cli
```

Use `--cache DIR` consistently if you change the default cache. `--rustc`, `--lithra` and `--rust` accept an explicit workspace. It retains the intermediate files and `log` on failure. Keep the same stage when resuming. After the C++17 check passes and the Rust build starts, you can retry in that trusted workspace.

```sh
scripts/rebuild scratch/builder --rust --resume scratch/long-build --jobs 2 -o scratch/from-source
```

The retry uses two build jobs. The default is four. Lower the count when memory is tight. A single compiler process can still need several GiB.

A retry checks the machine's source list, project archive and original downloads. It trusts the existing build products. Keep the workspace private. The [release script](../scripts/seed/releases) runs each new compiler and Cargo. It checks that a compiled program prints `Lithra 28` before deleting the build tree. The final step builds Lithra with frozen dependencies and evaluates the Forge plan.

### Use the compilers for native builds

The [native SDK](../README.md#prepare-the-native-sdk) combines the build machine’s utilities and libraries with the `modern` and `rust` directories from the compiler run. A VM export works too. Pass `--from-rustc scratch/export/out` when using the export below.

The [Go bootstrap](../src/plan/native/prepare/go) runs without networking. GCC builds the Go 1.4 bootstrap from C. Each compiler then builds the next release through Go 1.17.13, 1.20.14 and 1.23.12. The SDK keeps only the last Go tree.

[TypeScript 7](../src/recipes/typescript.mr) needs Go 1.27. The SDK’s Go 1.23.12 builds [Go 1.25.14](../src/recipes/go-bootstrap.mr), which builds [Go 1.27.5](../src/recipes/go-toolchain.mr). Lithra caches both stages as ordinary recipe outputs. Projects that use the SDK’s original compiler keep their existing keys.

The [dependency loader](../src/plan/native/prepare/inputs.py) checks the source archives for bat, fd, ripgrep and fzf against the Morrow recipes. It uses their Cargo.lock checksums and go.sum hashes to prepare local registries. Rerun SDK preparation when these dependencies change.

The static CLI contains the [setup recipes](../src/plan/native/prepare.rs). Lithra fetches missing archives over HTTPS. The saved machine checks the release pins and registry checksums without network access. A full cache can stay read-only. The older [setup script](../scripts/native-sdk) forwards its arguments to `lithra sdk`.

#### Check SDK preparation without host utilities

Run the [preparation check](../scripts/check-sdk-preparation) from the checkout after preparing a reference SDK. The outer test harness uses Bash, core utilities, grep and Python 3. It starts Lithra in a private filesystem with no host programs or libraries. The CLI sees the saved machine, compilers, source cache, output directory and Linux process and device files.

```sh
cli="$PWD/target/x86_64-unknown-linux-musl/release/lithra"
scripts/check-sdk-preparation "$cli" scratch/builder scratch/from-source scratch/native-sources .lithra/sdk
```

The check removes a Go archive from a temporary cache, then replaces it with damaged data. Both attempts must fail without leaving an SDK. It then uses the original cache to build a fresh SDK and compares its digest with the reference. Omit the last argument to skip the comparison.

To check an existing SDK directly, run `scripts/check-native-sdk "$cli" .lithra/sdk --standalone`. It builds C, Rust and Go programs offline. Each runs as the only file in a fresh root. The check compares a second build byte for byte and confirms that Lithra rejects a deliberately dynamic C binary.

On December 20, 2026, the standalone build verified 369 crates and 11 Go modules on x86-64 Linux. The musl CLI and the CLI built with the bootstrapped Rust compiler both reproduced the earlier setup script’s SDK digest, `blake3-_PE3n-4_GcXxdQnr1vjy5w3xwe4nVWjI6z0ARgXLd4s`. The [catalog check](../scripts/check-native-catalog) ran all 14 primary commands without a system library tree. These checks reused the build machine, GCC 10.5.0 and Rust 1.97.1 from a completed hex0 run.

### Run the whole compiler chain in one boot

Prepare the [compiler-free builder](#start-again-without-the-host-filesystem) and fetch the sources above. Use a new disk path. Keep the log for the boot you want to check.

```sh
set -eo pipefail
scripts/boot-builder scratch/builder --rust --disk scratch/rust.img | tee scratch/rust.log
scripts/check-rust-boot scratch/rust.log scratch/builder/root/recipe/{sources,project.tar}
```

QEMU gives the guest four CPUs, 8 GiB of RAM, a read-only source disk and a blank 96 GiB sparse work disk. Allow extra space for the source disk beside the work disk and leave memory for QEMU and the host. The guest has no network adapter or shared directories. It creates a temporary 6 GiB swap file on the work disk. It deletes each previous Rust toolchain after its successor compiles and runs a program. An interrupted VM run needs a fresh disk.

The guest prints its kernel boot ID at the start and checks it again after building Lithra. The [log checker](../scripts/check-rust-boot) checks the source list and project hashes, the compiler sequence and the matching boot IDs. It requires a SHA-256 line for each output and rejects logs that combine attempts. The log records what a trusted guest reported. Anyone who can edit it can forge the record.

To test the result in a new guest, mount the completed work disk read-only.

```sh
scripts/boot-builder scratch/builder --rust --run scratch/rust.img
```

This separate check uses 6 GiB of RAM. It compiles Lithra again in memory from the locked sources and compares the Forge plans from both executables.

To [pack a diskless guest](#take-the-build-to-another-machine) from this run, extract the output after shutdown. The following commands use the host's `debugfs` on your own trusted disk. By default it opens the image read-only. Run as your normal user. Linux may refuse to restore root ownership. Check the four executable hashes before packing.

```sh
mkdir scratch/export
debugfs -R 'rdump /out scratch/export' scratch/rust.img
(
    cd scratch/export
    tr -d '\r' <../rust.log | sed -nE 's|^([0-9a-f]{64})  /out/|\1  out/|p' | sha256sum -c -
)
scripts/pack-rust scratch/builder --from-rustc scratch/export/out -o scratch/portable
scripts/boot-builder scratch/portable --lithra
```

The [older musl guest](../scripts/self-host) has a separate boot process and a different compiler.

### Compare complete bootstraps across hosts

On December 21, 2026, two x86-64 hosts built Rust 1.97.1 and Lithra from hex0. Each host first built its own Linux environment. The [Ryzen 7 PRO ThinkPad](../tests/fixtures/boots/chain/thinkpad.log) finished in 6 hours 14 minutes. The [AMD EPYC Fly.io Machine](../tests/fixtures/boots/chain/fly.log) took 9 hours 14 minutes.

I downloaded the Fly outputs and [compared all 13,419 files](../tests/fixtures/boots/chain/chain.report) byte for byte. All 7,855,688,309 bytes, file modes and 490 symlink targets matched.

| Compared paths | Regular files |
| --- | ---: |
| [Linux machine](../tests/fixtures/boots/chain/machine.manifest), including kernel and initramfs | 10,716 |
| Installed TinyCC, GCC, mrustc, Rust and Lithra | 1,979 |
| Eight retained Rust toolchains, including a second copy of the final release | 724 |

The [78 files from Rust 1.97.1](../tests/fixtures/boots/rust-release/outputs.sha256) also matched the earlier [checkpoint experiment](#compare-rust-releases-across-hosts). Both complete builds ran the same Rust 2024 package and produced identical executables.

Both hosts ran [the same script](../scripts/bootstrap-chain) offline. Each started with an empty directory, the same static Lithra launcher, a project snapshot and 199 source archives, including 151 locked crates. Neither build received a compiler checkpoint, a saved TinyCC seed or the other host's output.

1. Lithra built a Linux kernel and a compiler-free filesystem from hex0, a small program written in hexadecimal. The build had no host tools on its search path.
2. Inside that filesystem, Lithra started again from hex0. TinyCC built GCC 4.7.4, which built GCC 10.5.0. That compiler built mrustc, the C++ implementation of Rust.
3. mrustc built Rust 1.90.0. Each release built the next through 1.97.1. Every compiler ran a test program. The final compiler built Lithra, which evaluated the Forge recipe. Cargo and rustdoc also passed the [offline package test](../scripts/check-rust-release).

The [selected input hashes](../tests/fixtures/boots/chain/selected-inputs.sha256) identify the launcher, lockfile and scripts. The Fly host checked all 355 inputs before compilation. The logs summarize the crate checks and replace temporary directory names with `.tmp`.

Both builds ran in Linux namespaces. They relied on the host kernel, hardware, static launcher and pinned inputs. Host tools staged the files, started the jobs and collected the outputs. The experiment covers the installed files and saved toolchains. It excludes logs, temporary build trees, disk metadata, host ownership and timestamps on unpacked files.

#### Repeat the full comparison

Start with a clean checkout and a [static CLI](#build-tinycc-without-host-utilities). Prepare the inputs once. Use Bash and a new directory so the snapshot contains only the project files the builder needs.

```bash
set -eo pipefail
mkdir -p scratch/chain/project
git archive HEAD Cargo.lock Cargo.toml LICENSE src benches examples scripts/seed |
    tar -xf - -C scratch/chain/project
cp target/x86_64-unknown-linux-musl/release/lithra scratch/chain/lithra
scratch/chain/lithra bootstrap --through rust-builder --fetch-only --cache scratch/chain/sources
scripts/bootstrap --rust --fetch-only --cache scratch/chain/sources
```

Copy these inputs and the same scripts to both x86-64 Linux hosts. Allow several hours and tens of gigabytes of free disk space per host. Use a new output directory on each. Keep the log outside that directory.

```bash
set -eo pipefail
SEED_JOBS=8 scripts/bootstrap-chain scratch/chain/lithra scratch/chain/project \
    scratch/chain/sources scratch/run |& tee scratch/chain.log
```

Wait for `LITHRA FULL CHAIN PASSED` on both hosts. From the second run, copy `machine`, `machine.manifest`, `installed` and `build/src/toolchains/1.*` to `scratch/other`. Preserve the directory structure, permissions and symlinks. Use GNU tools on Linux for the comparison.

```bash
scripts/compare-chains scratch/run scratch/other > scratch/chain.report
cat scratch/chain.report
```

[The comparator](../scripts/compare-chains) rejects shared files and missing releases. It compares paths, types, permissions, symlink targets and every regular file byte for byte. It then prints a compact report with a digest for each stage. Keep the logs alongside the report. Matching outputs alone cannot establish how the two builds started. See [why we retain intermediate compilers](../decisions/2026-12-21_102912848_compare-every-retained-bootstrap-stage.md).

The recorded report applies to this project snapshot. Changing the source can change the project archive, initramfs and Lithra executable. For another revision, compare two fresh builds of that revision.

#### Restart from each toolchain

I ran [one more check](../tests/fixtures/boots/chain/launchers.log) on the ThinkPad with each host's finished toolchain. Each built the same standalone Lithra executable. Both executables then rebuilt all 234 TinyCC and musl seed files from hex0.

```bash
set -eo pipefail
for run in scratch/run scratch/other; do
    scripts/rebuild "$run/machine" --from-rustc "$run/installed" --jobs 8 \
        --cache scratch/chain/sources -o "$run/cli"
    scripts/check-initial "$run/cli/bin/lithra" scratch/chain/sources
done
cmp scratch/run/cli/bin/lithra scratch/other/cli/bin/lithra
```

### Compare two full Rust builds

Two uninterrupted offline boots built the same 1,979 files from hex0, totaling 967,084,452 bytes. I compared the complete `/out` trees after shutdown. All regular files, paths, permissions and the `modern/bin/cc` symlink matched. That includes all [1,899 files at the GCC stage](#compare-two-gcc-builds), all 79 Rust files and the Lithra executable.

The [first guest](../tests/fixtures/boots/full/first.log) ran on December 19, 2026. The [second guest](../tests/fixtures/boots/full/second.log) ran on December 19 and 20. Each started with a blank work disk, its own boot ID and no compiler checkpoint. Both built and tested eight Rust releases, then built Lithra and evaluated Forge.

I used the original builder filesystem for one guest and its [rebuilt successor](#rebuild-the-builder) for the other. The [starting images and input hashes](../tests/fixtures/boots/full/builder.sha256) matched. Both ran under QEMU with KVM on the same x86-64 host. The comparison covers installed outputs. It excludes disk metadata and temporary build files. Both runs still trust the initial kernel and build tools.

The [initial Rust manifest](../tests/fixtures/boots/outputs.sha256) covered 81 files. I found 27 differences in GCC outside that manifest. After the GCC fixes, another pair matched across both C++ compilers but differed in one Rust library. LLVM gave 61 local symbols in `librustc_driver` different numeric suffixes. The loaded code and data matched.

The [release recipe](../scripts/seed/releases) disabled link-time optimization for Rust 1.97.1 in those runs. It now applies the same setting to every release built with `x.py`, starting at 1.91.1. It keeps the compiler's symbol table intact. This changes the toolchain and downstream executable hashes and may affect performance. The setting applies to the compiler build. It leaves downstream Cargo profiles alone.

To repeat the comparison, prepare the same builder and pinned cache as for [one boot](#run-the-whole-compiler-chain-in-one-boot). Start with two unused disk paths. Allow time for both builds to finish. Run the following in Bash with GNU core utilities and `debugfs`.

```sh
set -eo pipefail
for run in first second; do
    mkdir "scratch/$run"
    scripts/boot-builder scratch/builder --rust --disk "scratch/$run.img" | tee "scratch/$run.log"
    debugfs -R "rdump /out scratch/$run" "scratch/$run.img"
done
scripts/compare-rust-boots scratch/first.log scratch/first/out \
    scratch/second.log scratch/second/out >scratch/outputs.sha256
```

The [comparison script](../scripts/compare-rust-boots) checks both logs, rejects repeated boot IDs and compares the project hashes. It checks the hashes printed by each guest against its extracted files and compares each pair of files with `cmp`. If either log contains a GCC manifest hash, both must have one. Two older logs without that hash still produce the earlier 81-file report. Logs alone cannot verify the bytes of every library.

The [full manifest](../tests/fixtures/boots/full/outputs.sha256) uses the project snapshot from `1c636db` with Morrow 1.4.0. For the recorded inputs, compare the result with `cmp scratch/outputs.sha256 tests/fixtures/boots/full/outputs.sha256`. To verify one extracted tree, run the following command.

```sh
(cd scratch/first/out && sha256sum -c ../../../tests/fixtures/boots/full/outputs.sha256)
```

A newer checkout can change the project archive and Lithra executable. I separately built `31f7240` with Morrow 1.5.0 in two offline namespaces using the two saved toolchains. Both CLI builds matched byte for byte with SHA-256 `439069c8a0485129f697ea8b6fd1742956bced84878715521d0e4fdb7c01a061`. Both passed [the CLI comparison](../scripts/check-source-cli).

### Compare Rust releases across hosts

On December 20 and 21, 2026, a [ThinkPad](../tests/fixtures/boots/rust-release/thinkpad.log) and a [Fly.io Machine](../tests/fixtures/boots/rust-release/fly.log) independently built Rust 1.97.1 for x86-64 Linux. I downloaded the Fly installation and [compared both directories](../tests/fixtures/boots/rust-release/comparison.log). All [78 files](../tests/fixtures/boots/rust-release/outputs.sha256) matched byte for byte, totaling 775,140,185 bytes. Paths and permissions matched too. The files include the stage 2 compiler, its driver library, Cargo, rustdoc, the standard library and LLVM tools.

Both hosts used the same [compiler-free builder](#compare-rust-machines-on-separate-hosts). I supplied the same source-built Rust and Cargo 1.96.1 and GCC 10.5.0 to each host. Each ran four build jobs inside isolated Linux namespaces with no network. The hosts shared no output directory or build cache. Each rebuilt LLVM, the LLD linker and both Rust compiler stages from the pinned 1.97.1 source archive. The [release recipe](../scripts/seed/releases) disables link-time optimization for this compiler.

I compared the packaged inputs with the local originals. Fly verified the contents of all 11,737 files before starting the build. Its log records the hashes of the file list with checksums and the list of paths, types, permissions and link targets. Both installations passed the documentation test and produced the same executable for the sample package.

To repeat the experiment, keep the workspace from [Continue through Rust](#continue-through-rust). Use identical copies of the builder, GCC, 1.96.1 toolchain, source archive and scripts on both x86-64 Linux hosts. The [selected input hashes](../tests/fixtures/boots/rust-release/selected-inputs.sha256) identify the versions used here. On each host, run the following commands with a fresh output path.

```sh
scripts/rebuild-rust scratch/builder scratch/from-source/modern \
    scratch/long-build/src/toolchains/1.96.1 \
    scratch/long-build/src/rustc-1.97.1-src.tar.gz scratch/release
scripts/check-rust-release scratch/builder scratch/from-source/modern scratch/release/out/rust
```

[The rebuild](../scripts/rebuild-rust) checks the source hash and runs a test program with each compiler. [The offline check](../scripts/check-rust-release) mounts the finished release read-only, runs a documentation test and compiles a Rust 2024 package with Cargo. It checks that the program prints `Lithra 28` and reports the executable hash.

Copy the second installation to `scratch/other-rust` with permissions intact. Compare the directories on one host. The last command checks the recorded hashes. A different builder or checkpoint can change them.

```sh
scripts/compare-rust-machines --release scratch/release/out/rust scratch/other-rust >release.sha256
cmp release.sha256 tests/fixtures/boots/rust-release/outputs.sha256
```

This test reused the compiler chain through 1.96.1. The [full cross-host comparison](#compare-complete-bootstraps-across-hosts) started both builds from hex0. [The two complete boots from hex0](#compare-two-full-rust-builds) ran on a single host with a different builder. Compared with the new ThinkPad run, 61 of their 78 release files matched and 17 differed. Those differences were confined to ELF symbol and string tables and the local symbol count. Neither comparison strips or rewrites any file.

## Boot a Rust compiler with no network

Combine `--forge` and `--rust-std` to build a second guest. This requires GNU cpio. It builds a static mrustc, cross-compiles the Rust standard library for musl and packages them with the new SDK. The static compiler links the build host’s C runtime. The Rust programs it creates use musl. The second boot uses 2.5 GiB of RAM.

```sh
scripts/bootstrap --forge --rust-std -o scratch/lab
scripts/check-bootstrap scratch/lab
```

Look for both `LITHRA CHECK PASSED` and `LITHRA RUST CHECK PASSED`. The latter requires the guest to compile a Rust program and check its result. For an interactive shell, boot it without the check flag.

```sh
qemu-system-x86_64 -machine accel=kvm:tcg -m 2560 -smp 2 -nographic -nic none -no-reboot \
  -kernel scratch/lab/boot/vmlinuz -initrd scratch/lab/boot/rust.gz \
  -append 'console=ttyS0 quiet panic=-1 rdinit=/rust/init'
```

Edit `sum.rs` with `vi`, then run `mrustc sum.rs -o sum && ./sum`. The guest loses edits on shutdown. The compiler supports a subset of Rust 1.90. It cannot build the current Lithra CLI.

## Try Rust without rustup

```sh
scripts/bootstrap --rust-std -o scratch/first-rust
export PATH="$PWD/scratch/first-rust/modern/bin:$PATH"
export CC="$PWD/scratch/first-rust/modern/bin/gcc" MRUSTC_TARGET_VER=1.90
echo 'fn main() { println!("{}", (1..=7).sum::<i32>()); }' >scratch/sum.rs
scratch/first-rust/rust/bin/mrustc scratch/sum.rs -L scratch/first-rust/rust/lib -o scratch/sum
scratch/sum
```

The result should be `28`. Lithra targets Rust 1.97.1. The `--rust` path builds rustc and Cargo from 1.90 through 1.97.1, then compiles Lithra from its locked sources. It follows the release sequence documented by [dtolnay/bootstrap](https://github.com/dtolnay/bootstrap). It builds LLVM locally, disables compiler downloads and checks each compiler before deleting its build tree. Reserve substantial disk space and time. The upstream project reports 310 GB through Rust 1.93 with its layout.

The [self-hosting development guest](../scripts/self-host) still uses upstream Rust binaries for musl. Its build process is separate. The [bootstrap decision](../decisions/2026-12-16_021117320_bootstrap-the-first-compiler-from-hexadecimal-source.md) records this boundary.

## One boot from hex0 to Lithra on December 16 and 17, 2026

The [serial log](../tests/fixtures/boots/first.log) records one uninterrupted run from hex0 to Rust and Cargo 1.97.1 and the release build of Lithra. The launcher ran from 20:33 to 05:24 CET, about 8 hours and 51 minutes. QEMU used KVM, four virtual CPUs and 8 GiB of RAM. The guest had no network or access to host directories.

I used the kernel and compiler-free filesystem from a [rebuilt builder](#rebuild-the-builder), updated the recipes and project snapshot, then repacked its initramfs. The guest started with an empty work disk. Its read-only input disk held pinned sources, including all 149 locked crates. The build used the shell, linker and other tools already in the builder. Those tools and the kernel remain part of the trusted starting point.

The guest built TinyCC, GCC 4.7.4 and 10.5.0, mrustc and the Rust 1.90 standard library. It then built rustc and Cargo for eight releases. Each compiler built and ran a test program. The last toolchain built Lithra with `cargo build --frozen --release` and evaluated the Forge recipe.

Two earlier attempts stopped. The host ran out of memory with two VMs running. In the next attempt, two Minicargo jobs wrote the same Rust standard library archive and rustc received SIGBUS. The successful run used a fresh disk, guest swap and one Minicargo worker for that first rustc sysroot.

To check the recorded sequence from the repository root, run `scripts/check-rust-boot tests/fixtures/boots/first.log`. The file contains the guest output from the start marker through the final success marker with Unix line endings. I extracted TinyCC, rustc, Cargo and Lithra from the disk and matched all four hashes. The CLI matched the reference build on all ten bundled plans, a changed option and a local recipe. Both rejected the same three invalid recipes.

A second guest booted with the completed disk mounted read-only. It compiled and ran C++ and Rust programs, rebuilt Lithra in RAM and compared the two Forge plans. The disk’s SHA-256 stayed unchanged. I also packed the new toolchain with the locked sources and booted just the kernel and initramfs. That diskless guest built Lithra in RAM and produced the same Forge plan as the reference CLI.

## Earlier verification on December 16, 2026

I ran `--renew --disk` in a single QEMU boot with four virtual CPUs, 8 GiB of RAM, no network and no shared directories. The guest built GCC 4.7.4 and 10.5.0 from hex0. It rebuilt the SDK, glibc, Linux and the build tools, then packed the next machine. The new standalone file booted without an external initramfs or disk and reproduced the TinyCC digest below. A separate boot rejected a one-byte change in the source archive before compiling.

The kernel and 594 MiB source archive matched their inputs byte for byte. Repacking the extracted filesystem reproduced the guest’s initramfs. I also ran the stages separately in a Linux namespace using a GCC 10.5.0 checkpoint. The earlier builds differed in some tools, including Bash. The [later comparison](#rebuild-the-builder) matched after the fixes.

I tested both filesystems with the same project snapshot and source-built Rust and Cargo 1.97.1. Both produced a release executable identical to the earlier build. It passed all ten plan comparisons and rejected the same three invalid recipes. A diskless boot of the Rust image rebuilt the CLI in RAM and printed the same Forge plan as the reference executable.

The disconnected guest built TinyCC both in memory and on a work disk. Its compiler matched the namespace build and the original Forge bootstrap. All three produced SHA-256 `5595d6aa1b0dcdaa04a085d81ff7bafd92ba507d7d979d62ae80ef863f1f5117`. The namespace also built GCC 4.7.4 and ran the C++ check. A clean run of `scripts/toolroot` from the saved Forge seed also passed the diskless boot and the read-only Rust standard library check.

The longer namespace build started at hex0 with neither temporary GCC installed. It built GCC 10.5, including its atomic library, then compiled mrustc and the Rust 1.90 standard library. The compiler ran the hello program. I copied that toolchain to a disk and booted a fresh guest. The guest compiled and ran the sum program without network access. The disk's SHA-256 stayed the same across the boot. The isolated build then compiled rustc and Cargo 1.90. Rustc compiled a program that printed `Hello, world!`.

The compiler rebuilt itself, its standard library and Cargo. After a link failure, I resumed the build with Cargo's bundled native libraries. I exported the 1.90 checkpoint and booted a fresh guest with that toolchain on a read-only disk. Cargo built the Rust 2024 project offline and the program printed `Lithra 28`. I also compiled and ran it in the interactive shell. This test used the namespace build for compilation and QEMU for reuse.

The isolated Rust 1.90 toolchain built rustc and Cargo 1.91.1. The installer initially followed two links back to the Rust checkout and tried to copy its own build directory. I resumed the build after changing the installer to omit those source links. Once the build directory was gone, I mounted the 707 MiB toolchain read-only at a different path in a fresh namespace. Cargo built a Rust 2024 project offline with an empty Cargo home. The program printed `Lithra 28`.

That checkpoint built Rust 1.92.0. The chain continued through 1.93.1, 1.94.1, 1.95.0, 1.96.1 and 1.97.1. Each compiler built and ran a test program. With Rust and Cargo 1.97.1, the isolated builder ran `cargo build --frozen --release` and evaluated the Forge recipe. I mounted the final compiler at a different path in a fresh namespace and repeated the offline Rust 2024 test. The resulting program printed `Lithra 28`.

I copied the compiler, CLI and locked project to a test disk and booted a fresh guest with the disk mounted read-only. The guest built a new release CLI in RAM and compared both Forge plans. They matched, and the disk's SHA-256 stayed unchanged.

The original snapshot preceded a small source change for Rust 1.90 compatibility. I built the updated checkout twice with the same source-built 1.97.1 toolchain. Each run used a fresh namespace, an empty Cargo home and three build jobs. The two release executables matched byte for byte. Both had SHA-256 `c9a507813ef185df34bad91db8a559d988eba29e9158cae46ff53c7c80cc4f65`. This comparison covers two builds of the CLI with the same compiler and inputs.

The original and updated CLIs matched the reference release on all ten bundled plans, a changed option, a local recipe and three error cases.

I packed the source-built Rust and Cargo 1.97.1 toolchain with the updated checkout. The kernel and initramfs totaled 478 MiB. A diskless VM with 6 GiB of RAM and no network adapter verified all 149 crate archives. It built the release CLI in RAM without a version override. Its Forge plan matched the reference plan byte for byte.

The Rust 1.90 compiler built Lithra with its locked Morrow dependencies in a fresh namespace. The resulting CLI matched the Rust 1.97.1 release build on all ten bundled plans, the option change and the local recipe. Both reported identical errors for the cycle, missing dependency and impure recipe. A fresh VM compiled Lithra from the read-only compiler disk and locked crates. Its Forge plan matched the release build and the disk checksum stayed unchanged.

The two-file guest booted with 6 GiB of RAM, no disks and no network adapter. It verified all 149 locked crate archives and compiled Lithra in RAM with Rust 1.90. Its Forge plan matched the namespace build, the read-only disk run and the release build. All four plans had SHA-256 `6968cc134bbe644ca2ba12f20d5e994816d9c04a59e6abc940321b8ea56d3cd5`. This comparison covers the JSON plans. The builds use different compiler versions and profiles.

I tested the combined `--lithra` command with a test workspace assembled from the Rust 1.90 checkpoint and the updated project. The command finished the build and passed the CLI comparison. Both a fresh namespace and the VM rejected a corrupted crate before compiling. The single-boot test above used `--rust`. The shorter `--lithra` command with Rust 1.90 still needs its own end-to-end boot.

The source-built GCC path produced the same two files as the earlier host-GCC Forge build. Both passed `cmp`. These SHA-256 values identify the files from that run.

| File | SHA-256 |
| --- | --- |
| `boot/vmlinuz` | `bf08991c1094fe74be287ec8119a456442d2b861daa868c239f93b7b8e360d44` |
| `boot/initramfs.gz` | `938e070ff20253bc20897744eff97c862f7d9a0e8e70fdf5115e78fc82953125` |

Both guests passed [the boot checks](../scripts/check-bootstrap) in QEMU with KVM and no network adapter. The Rust guest printed `Lithra from Rust: 28`. The two-file comparison excludes the optional Rust image. The compiler chain through Rust’s standard library ran from a clean directory. I tested the SDK and guest stages separately, including restarts after fixing build issues.
