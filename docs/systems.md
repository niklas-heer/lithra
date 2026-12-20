# Build and test a Linux system

[Studio](../examples/studio.mr) serves a page as an unprivileged user. Its boot check fetches the page over loopback, parses the response with jq and checks the text with ripgrep. A broken response stops the upgrade.

Install the [host build tools](../README.md#build-and-boot-the-source-system) on x86-64 Linux, including the Rust musl target. KVM is optional. Build the CLI with `mise run build` and add `target/release` to your PATH. Start in an empty project directory.

```sh
lithra os init
lithra os plan
lithra os search ripgrep
lithra os lock
lithra os why oniguruma
# jq -> oniguruma
lithra os --offline dev -- git --version
lithra os --offline switch
lithra os --offline reproduce
```

The first lock needs network access. Commit the recipe and its sibling lock together. Use `-f name.mr` before the subcommand to choose a different pair. Keep the project store in place while using its profiles.

## Choose packages

Use names from `lithra os search`. The [source catalog](../src/plan/native/os/catalog.json) ships with Lithra and works offline. Each lock records the sources for the requested programs, their libraries, the kernel and the bootstrap tools. Lithra verifies SHA-256 digests before building. Bash runs project commands.

**Upgrading an existing project** requires a format 3 lock. Remove distribution package names such as `libc6-dev`. Use `gcc` for the C example. Run `lithra os lock` and rebuild signed caches. An unknown package stops resolution before Lithra replaces your lock.

The catalog covers the examples and a small set of static utilities. Git includes the HTTP and HTTPS helpers and the curl command. Both programs use mbed TLS and the Mozilla CA bundle pinned in your lock. Run `lithra os why ca-certificates` to see which package needs it. Refresh older locks with `lithra os lock`. External access requires `network: true` in the booted system. Development shells and build steps stay offline.

Git supports local repositories and smart HTTP transport. The image omits SSH and Perl. Python has a static standard library with SQLite and no pip. Build and test the commands your project needs. A new release of an upstream package requires a catalog update.

`lithra os --offline lock` verifies the top-level source archives. For Rust and Go programs, an online lock also fetches dependencies from the upstream Cargo.lock or go.sum into the host language caches. Preserve those caches for offline compilation. A signed image lets another host boot without compilers.

## Develop and build offline

`lithra os --offline dev` opens a shell with the project mounted read-only at `/work`. Use `/tmp` for temporary writes. The shell can read everything in the project directory, so keep secrets elsewhere.

The [C example](../examples/project/system.mr) declares one source file and the compiler packages. Run these commands from the checkout.

```sh
lithra os -f examples/project/system.mr lock
lithra os -f examples/project/system.mr --offline dev -- hello
lithra os -f examples/project/system.mr --offline reproduce
lithra os -f examples/project/system.mr --offline boot --check
```

Each build step runs in a fresh shell in a private Linux namespace with no external network. The builder mounts only declared project files at `/src`. Steps share `/out`, which becomes `/opt/project` in the guest. The build key includes source contents. A hostname change can reuse the development environment.

`reproduce` starts with the verified compiled kernel and programs. It runs project build steps in a fresh store and compares SHA-256 digests of the kernel and initramfs. The [Forge rebuild](../README.md#rebuild-the-kernel-inside-the-guest) also compiles Linux and userspace in the guest.

The [workbench](../examples/workbench.mr) tests Git, compression tools, Python and SQLite together. It builds a ZIP file, unpacks it in the guest and queries the result.

```sh
lithra os -f examples/workbench.mr lock
lithra os -f examples/workbench.mr --offline boot --check
lithra os -f examples/workbench.mr --offline reproduce
```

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

### Recover a saved system

Each distinct image gets a stable number for that profile. The star marks the active image. You can compare and restore saved images even after losing the recipe or lock file.

```sh
lithra os history
lithra os changes 1 2
lithra os rollback --to 1
lithra os boot --profile current --check
lithra os rollback
```

Replace the numbers with entries from your history. Omit the second number to compare with the active system. Lithra verifies the saved files before switching. The last command returns to the image you just left. A rollback leaves persistent home directories alone.

### Verify a boot image

```sh
lithra os receipt 1 > studio.json
lithra os verify studio.json 1
lithra os verify studio.json 1 --sources
```

Omit the generation number to use the active profile. A receipt records the evaluated system, lock, build key and SHA-256 hashes of the kernel and initramfs. Verification compares them with the saved image. Add `--sources` to check every pinned archive in the local store. A missing archive fails that check.

Use a trusted reference receipt. For publisher authentication, use the [signed cache](#share-a-signed-image). To build the working project again and compare boot files, use `lithra os --offline reproduce`.

## Keep homes across upgrades

Create an ext4 disk outside the project. The command needs `mkfs.ext4` and refuses to replace an existing file. The default size is 256 MiB.

```sh
lithra os state ../homes.img --mib 512
lithra os --offline boot --profile current --state ../homes.img
```

Set a root password at the guest console on first boot. Log in as root and use `exit` to shut down. The next boot uses the same password and mounts the saved `/home` and `/root`. User IDs remain stable across recipe edits. Add `--nvme` to present the same disk through NVMe instead of virtio.

**Keep the disk private and backed up.** It contains the password hash and unencrypted files. Attach it only to trusted images. Rolling back a system leaves the disk unchanged. Automated checks, activation, VNC sessions and signed cache operations never attach it. A boot without a disk still gives anyone at the console a disposable root shell.

## Try a desktop

The [desktop example](../examples/desktop.mr) runs one graphical shell as `dev`. Lithra builds a small terminal with LibVNCServer, libvterm and a bitmap font. It checks that the shell has produced output before reporting readiness. This console handles ASCII text and basic keyboard navigation. There is no X11 server or window manager.

```sh
lithra os -f examples/desktop.mr lock
lithra os -f examples/desktop.mr --offline boot --check
lithra os -f examples/desktop.mr --offline boot --vnc 5900
```

Open a VNC viewer on 127.0.0.1 port 5900. **Use a trusted single-user host.** Other local users can connect without a password until you type `exit` at the serial prompt. This mode uses restricted QEMU networking and requires `desktop: true` and `network: false`.

Ordinary boots have only loopback by default. Set `network: true` for a virtio network adapter and DHCP. Memory is in MiB. Service commands must stay in the foreground. Readiness probes run as root. Set `retries: 2` on a service to restart it after a nonzero exit up to twice. The default is zero and the limit is ten. Each restart repeats the readiness check. A timeout or exhausted retries during startup fails the boot check. The guest keeps logs under `/run/service-NAME.log`.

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

Use a disposable boot tree. The installer leaves partitioning, EFI loader setup and firmware defaults to the operator. Both entries boot a temporary RAM system with a root console. The state disk and password login currently apply to QEMU boots with `--state`. We tested Studio with systemd-boot and OVMF in QEMU. Physical machines may need additional drivers and firmware.

## Editor support

Build `mise run build-editor` in the Lithra checkout. Configure your editor to launch `target/editor/release/lithra os lsp` using an absolute path. This build enables Morrow’s language server and its standard library separately from the normal CLI.

`init` writes the system schema and a Morrow project manifest. Run `lithra os bindings` with a current lock to create `pkgs.mr`. Add `import pkgs` and replace a package string such as `"jq"` with `pkgs.pkg_jq()` to get package completion and type diagnostics. Bindings are a snapshot. Move the old generated module aside before regenerating it.

## Repeat the checks

The [Studio lock](../examples/studio.lock) fixes the inputs for the integration test. From the checkout, run `lithra os -f examples/studio.mr build` to populate the download cache. Then run `mise run test-os`. Set `LITHRA_OS_STORE` to use a different local cache. The test copies sources and cached compiler and application builds into a temporary directory, boots both generations and exercises failed activation and signed cache imports.
