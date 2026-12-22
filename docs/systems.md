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

The first lock needs network access. Commit the recipe and its sibling lock together. Use `-f name.mr` to choose a different pair. `lock`, `preview` and `switch` also take the recipe name directly, as in `lithra os lock name.mr`. Keep the project store in place while using its profiles.

## Choose packages

Run `lithra os search` to list every package, or add a word to search names and descriptions. For example, `lithra os search json` finds jq. The [source catalog](../src/plan/native/os/catalog.json) ships with Lithra and works offline. Each lock records the sources for the requested programs, their libraries, the kernel and the bootstrap tools. Lithra verifies SHA-256 digests before building. Bash runs project commands.

**Upgrading an existing project** requires a format 3 lock. Remove distribution package names such as `libc6-dev`. Use `gcc` for the C example. Run `lithra os lock` and rebuild signed caches.

`plan`, `lock` and `preview` check package names before they open the store or download anything. The error points at the line in your recipe and suggests a close match:

```text
error[L0001]: unknown source package "rg"
 --> system.mr:6:26
  |
6 |         packages: ["jq", "rg", "git"],
  |                          ^^^^
  = help: Did you mean "ripgrep"?
```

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

## Try a change in a fork

```sh
lithra os fork experiment.mr
sed -i 's/"studio"/"experiment"/' experiment.mr
lithra os preview experiment.mr
```

A fork copies the current recipe, its lock if present, and a merge base. Keep the three files together. Lithra adds `.mr` when you leave it out.

`preview` lists what the fork changes and boots it in a temporary guest. Type `exit` to stop the guest. Your boot profile stays the same, and the guest never sees your state disk. The built image stays in the store, so a later `switch` can reuse it. Preview needs `qemu-system-x86_64` on your PATH.

If the lock is missing or out of date, `preview` refreshes it and downloads the sources. With `--offline`, it stops instead.

| Option | Effect |
| --- | --- |
| `--dry-run` | Check the recipe and show the changes. This needs no network, store or QEMU. |
| `--check` | Run the boot checks and shut down. |
| `--console` | Use the serial console for a desktop system. |

Without a recipe name, `preview` uses `system.mr`. For a recipe that isn't a fork, it prints a short description instead of changes.

Then keep the change, combine it with other edits, or throw it away:

```sh
lithra os switch experiment.mr
lithra os merge experiment.mr
lithra os discard experiment.mr
```

`switch` boots the candidate, runs service readiness probes and checks, then atomically replaces the local `current` symlink. Use `-o NAME` with `switch` and `rollback` to manage separate profiles.

`merge` combines the fork with the current recipe and saves `merged.mr`. Use `-o NAME.mr` to choose another new file. If only one side changed since the fork, the result is that file with its functions and comments. Otherwise Lithra writes a new recipe with plain values and leaves both originals alone. It combines package, source and user membership and checks named services for conflicts. Ordered build and check lists merge as whole values. On a conflict, Lithra lists every setting with its three values and writes nothing. Preview the result before you use it.

`discard` deletes the fork's recipe, lock and merge base. **You cannot undo this.** It only accepts recipes made by `fork`, and it refuses links and unrelated lock files. Saved images stay.

`lithra os diff experiment.mr` compares two recipes without booting. It reports archive bytes for new or changed pins when both locks match their recipes. Cache hits can reduce downloads.

## Roll back a system

```sh
lithra os rollback
lithra os boot --profile current --check
```

`rollback` verifies and swaps the two most recent generations. Booting a profile works even with a broken working recipe.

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
lithra os -f examples/desktop.mr --offline preview
```

`preview` picks a free loopback port from 5900 and opens `vncviewer`, `remote-viewer` or `gvncviewer` once the desktop answers. Without one of these, or without a graphical session on the host, it prints the address to connect to. Choose the port and program with `--port` and `--viewer`, or use `--no-viewer`. Lithra closes the viewer it opened when the guest stops. Use `lithra os boot --vnc 5900` to boot a desktop on a fixed port without opening a viewer.

**Use a trusted single-user host.** Other local users can connect without a password until you type `exit` at the serial prompt. This mode uses restricted QEMU networking and requires `desktop: true` and `network: false`. For a desktop recipe with `network: true`, `preview` uses the serial console.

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

The server works with any editor that supports the Language Server Protocol. For Neovim 0.11 or later, add this to `init.lua` with your own path:

```lua
vim.filetype.add({ extension = { mr = "morrow" } })
vim.lsp.config("lithra", {
  cmd = { "/path/to/lithra/target/editor/release/lithra", "os", "lsp" },
  filetypes = { "morrow" },
  root_markers = { "morrow.toml" },
})
vim.lsp.enable("lithra")
```

Inside the `packages` list, the editor completes package names with versions and descriptions. Hover over a name to see what it installs. The server marks unknown packages and invalid settings as you type, and a quick fix replaces a misspelled name. At the start of an argument in `lithra.System` or `lithra.Service`, it offers the remaining settings with their documentation.

`init` writes the system schema and a Morrow project manifest. In an existing project, run `lithra os bindings` to write or refresh them.

`bindings` also creates `pkgs.mr`, with one documented function per package in the catalog. Use it if you prefer checked names to strings: add `import pkgs` and replace `"jq"` with `pkgs.pkg_jq()`. Run the command again after upgrading Lithra. It replaces its own generated file and stops if you have added code there.

## Repeat the checks

The [Studio lock](../examples/studio.lock) fixes the inputs for the integration test. From the checkout, run `lithra os -f examples/studio.mr build` to populate the download cache. Then run `mise run test-os`. Set `LITHRA_OS_STORE` to use a different local cache. The test copies sources and cached compiler and application builds into a temporary directory, boots both generations and exercises failed activation and signed cache imports.
