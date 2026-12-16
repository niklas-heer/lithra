# Start Lithra from hexadecimal source

Use [scripts/bootstrap](../scripts/bootstrap) to build the first compiler before you have Lithra, Cargo, GCC or Clang. Run it from a trusted checkout. Start with the short test.

```sh
scripts/bootstrap --tinycc -o scratch/first
scripts/bootstrap --tinycc --offline -o scratch/second
cmp scratch/first/usr/bin/tcc scratch/second/usr/bin/tcc
```

Each run starts in an empty directory. The script downloads [pinned sources](../scripts/seed/sources) into `scratch/compiler-sources`. Change the location with `--cache DIR`. Offline mode verifies each archive again and fails if any input is missing or damaged. Choose a new output directory for each run. The script publishes it after all requested stages pass. If compilation fails, look for the path to the saved log in the error output.

## Host requirements

I tested on x86-64 Linux with 32-bit x86 execution enabled, unprivileged user namespaces and Bubblewrap. The scripts assume the merged `/usr` layout used by Arch Linux, with glibc startup objects in `/usr/lib` and the dynamic loader at `/lib64/ld-linux-x86-64.so.2`. A kernel that cannot execute 32-bit ELF files will stop at the first program.

Install Bash, curl, GNU tar, gzip, bzip2, xz, GNU Make, binutils, Bison, Flex, Perl and the [listed utilities](../src/plan/forge/sandbox). Install Python, CMake, Ninja and pkg-config for the sandbox. The compiler builds use system headers and libraries including glibc, GMP, MPFR, MPC and zlib. The full Rust build also uses OpenSSL, libssh2 and libcurl. The full Rust experiment needs Git and Python 3.11 or newer. The first builds can occupy several cores for minutes. Forge also builds a second GCC and a Linux kernel.

## How to check the chain

1. Bash decodes the 256-byte [hex0 program](https://github.com/cosinusoidally/tcc_bootstrap_alt/tree/2b4d39d0cb2346566d84d995d25b2a3131321ec0) and checks its SHA-256. The first programs run with only the source tree and a device filesystem. They recreate the seed and produce a 32-bit TinyCC whose digest must match the pin.
2. That compiler builds a cross compiler. It emits x86-64 code for a native TinyCC. The [recipe](../scripts/seed/build) compiles the revision used by Forge twice and compares the binaries. It repeats the comparison with a static build and runs a C program in a separate root containing only the new toolchain. This small musl build omits complex math and architecture-specific math optimizations.
3. `--gcc4` continues through GCC 4.7.4 and its C++ standard library. The default continues through GCC 10.5 and runs a C++17 program. Use the latter compiler in `modern/bin`.
4. `--mrustc` builds [mrustc](https://github.com/thepowersgang/mrustc) with that C++ compiler. `--rust-std` builds the Rust 1.90 standard library and runs a Rust program. This compiler has its own metadata format. Keep the files in `rust/lib` together.

The initial bootstrap uses the header sources bundled with tcc_bootstrap_alt. The seed and compiler checks detect changes in the pinned chain. They cannot establish that the source code, host kernel, assembler, linker, shell or system libraries are trustworthy. The later stages mount host libraries and headers read-only. The sandbox exposes selected utilities under `/usr/bin` and hides the host GCC back ends and C++ headers.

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

The result should be `28`. The current Lithra CLI requires Rust 1.97.1. The experimental `--rust` path attempts to build rustc and Cargo from 1.90 through 1.97.1, then compile Lithra from its locked sources. It follows the release sequence documented by [dtolnay/bootstrap](https://github.com/dtolnay/bootstrap). It builds LLVM locally, disables compiler downloads and removes intermediate trees after their successors build. Reserve substantial disk space and time. The upstream project reports 310 GB through Rust 1.93 with its layout.

**The full Rust chain remains unverified.** The [self-hosting development guest](../scripts/self-host) still uses upstream Rust binaries for musl. The host Rust experiment does not replace them. The [bootstrap decision](../decisions/2026-12-16_021117320_bootstrap-the-first-compiler-from-hexadecimal-source.md) records this boundary.

## Verification on December 16, 2026

The source-built GCC path produced the same two files as the earlier host-GCC Forge build. Both passed `cmp`. These SHA-256 values identify the files from that run.

| File | SHA-256 |
| --- | --- |
| `boot/vmlinuz` | `bf08991c1094fe74be287ec8119a456442d2b861daa868c239f93b7b8e360d44` |
| `boot/initramfs.gz` | `938e070ff20253bc20897744eff97c862f7d9a0e8e70fdf5115e78fc82953125` |

Both guests passed [the boot checks](../scripts/check-bootstrap) in QEMU with KVM and no network adapter. The Rust guest printed `Lithra from Rust: 28`. The two-file comparison excludes the optional Rust image. The compiler chain through Rust’s standard library ran from a clean directory. I tested the SDK and guest stages separately, including restarts after fixing build issues.
