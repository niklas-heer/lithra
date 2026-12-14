# Build and test a Linux system

[Studio](../examples/studio.mr) serves a page as an unprivileged user. Its boot check fetches the page over loopback, parses the response with jq and checks the text with ripgrep. A broken response stops the upgrade.

Use x86-64 Linux, Bubblewrap with unprivileged user namespaces and `qemu-system-x86_64`. KVM is optional. Build the CLI with `mise run build` and add `target/release` to your PATH. Start in an empty project directory.

```sh
lithra os init
lithra os plan
lithra os search darkhttpd
lithra os lock
lithra os why oniguruma
# jq -> oniguruma
lithra os --offline dev -- git --version
lithra os --offline switch
lithra os --offline reproduce
```

The first lock needs network access. Commit the recipe and its sibling lock together. Use `-f name.mr` before the subcommand to choose a different pair. Keep the project store in place while using its profiles.

## Choose packages

List exact package names from the Alpine 3.23 main and community repositories. Run `lithra os lock` after changing those names or to refresh versions. Lithra runs Alpine’s resolver against signed indexes, downloads up to eight archives concurrently and checks signatures before publishing the lock. The lock records package versions, archive URLs, SHA-256 digests and dependency edges. It also pins the base filesystem and kernel by digest.

Run `lithra os --offline lock` to verify every cached input. Keep a copy of the downloads for long-term builds. Mirrors can remove old versions. The base filesystem includes its own packages. The dependency report covers the requested graph, including shared-library providers, and can miss implicit or ambiguous providers.

The builder installs packages without running their installation scripts. Some packages need extra setup or ownership information. The guest uses a virtual-machine kernel and a RAM filesystem. Start with the [schema](../src/plan/native/os/schema.mr) for the available settings.

## Develop and build offline

`lithra os --offline dev` opens a shell with the project mounted read-only at `/work`. Use `/tmp` for temporary writes. The shell can read everything in the project directory, so keep secrets elsewhere.

The [C example](../examples/project/system.mr) declares one source file and the compiler packages. Run these commands from the checkout.

```sh
lithra os -f examples/project/system.mr lock
lithra os -f examples/project/system.mr --offline dev -- hello
lithra os -f examples/project/system.mr --offline reproduce
lithra os -f examples/project/system.mr --offline boot --check
```

Each build step runs in a fresh shell in a Bubblewrap namespace with no external network. The builder mounts only declared project files at `/src`. Steps share `/out`, which becomes `/opt/project` in the guest. The build key includes source contents. A hostname change can reuse the development environment.

`reproduce` assembles a second system from the cached archives in a fresh store and compares the SHA-256 digests of the kernel and initramfs. This includes project builds. It reuses Alpine binaries. The [Forge workflow](../README.md#rebuild-the-kernel-inside-the-guest) compiles Linux and userspace from source. The older Configure, Go and Cargo builders still use host tools.

## Change and roll back a system

```sh
lithra os fork experiment.mr
sed -i 's/studio/experiment/' experiment.mr
lithra os diff experiment.mr
lithra os -f experiment.mr --offline switch
lithra os rollback
lithra os boot --profile current --check
lithra os merge experiment.mr -o combined.mr
```

A fork copies the current recipe, its lock if present, and a merge base. Keep the files together. The diff reports archive bytes for new or changed pins when both locks match their recipes. Cache hits can reduce downloads.

Merge compares evaluated settings against the base. It combines package, source and user membership and checks named services for conflicts. Ordered build and check lists merge as whole values. The output is a new literal Morrow recipe. The original files keep their functions, comments and formatting. Review and lock the result before use.

`switch` boots the candidate, runs service readiness probes and checks, then atomically replaces the local `current` symlink. `rollback` verifies and swaps the two most recent generations. Use `-o NAME` with both commands to manage separate profiles. Booting a profile works even with a broken working recipe.

## Try a desktop

From the checkout, lock and test the [desktop](../examples/desktop.mr). The guest starts TigerVNC, twm and xterm as the user `dev`. It checks for a terminal window before declaring success.

```sh
lithra os -f examples/desktop.mr lock
lithra os -f examples/desktop.mr --offline boot --check
lithra os -f examples/desktop.mr --offline boot --vnc 5900
```

Open a VNC viewer on 127.0.0.1 port 5900. **Use a trusted single-user host.** Other local users can connect without a password until you type `exit` at the serial prompt. This mode uses restricted QEMU networking and requires `desktop: true` and `network: false`.

Ordinary boots have only loopback by default. Set `network: true` for a virtio network adapter and DHCP. Memory is in MiB. Service commands must stay in the foreground. Readiness probes run as root. The current init script checks startup and has no restart policy.

## Share a signed image

Keep the signing key outside your project and cache. Give recipients the public key through a trusted channel. Run the first two commands on the builder.

```sh
lithra os keygen --secret ../sign.key --public ../verify.pub
lithra os --offline push shared --secret ../sign.key
lithra os --store recipient --offline pull shared --public ../verify.pub
lithra os --store recipient --offline boot --check
```

You can serve the shared directory from an HTTPS mirror. Pass its base URL to `pull` and omit `--offline`. The receiver needs the same build key, including recipe values, lock, builder and declared sources. Lithra checks an Ed25519 signature over the key and both file digests before publishing the image. A signed image lets you boot without the package downloads. Development and independent rebuilds still need them. Trust the builder and review recipes before running them.

## Stage boot entries

```sh
lithra os --offline install --boot-dir ./staging
```

After a successful QEMU test, Lithra writes a versioned kernel and initramfs under `staging/lithra` and Boot Loader Specification entries under `staging/loader/entries`. A later install preserves the prior entry. An existing compatible loader can select either generation.

Use a disposable boot tree. The installer leaves partitioning, EFI loader setup and firmware defaults to the operator. Both entries boot a temporary RAM system with a root console. There is no persistent home directory, user authentication at the console or general hardware support. We tested both entries with systemd-boot and OVMF in QEMU.

## Editor support

Build `mise run build-editor` in the Lithra checkout. Configure your editor to launch `target/editor/release/lithra os lsp` using an absolute path. This build enables Morrow’s language server and its standard library separately from the normal CLI.

`init` writes the system schema and a Morrow project manifest. Run `lithra os bindings` with a current lock to create `pkgs.mr`. Add `import pkgs` and replace a package string such as `"jq"` with `pkgs.pkg_jq()` to get package completion and type diagnostics. Bindings are a snapshot. Move the old generated module aside before regenerating it.

## Repeat the checks

The [Studio lock](../examples/studio.lock) fixes the inputs for the integration test. From the checkout, run `lithra os -f examples/studio.mr build` to populate the download cache. Then run `mise run test-os`. Set `LITHRA_OS_STORE` to use a different local cache. The test copies downloads into a temporary directory, boots both generations and exercises failed activation and signed cache imports.
