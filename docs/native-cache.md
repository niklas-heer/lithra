# Native Binary Cache

A fresh x86-64 Linux checkout can run `lithra dev`, `lithra install`, and `lithra run` without building or installing a local native SDK. A builder machine with the SDK exports signed, statically linked packages into a local directory or an HTTPS mirror. Developers point their project store at that cache and its Ed25519 public key. Lithra verifies every signature, archive hash, and unpacked file tree before publishing entries into `.lithra/store`.

Offline source builds, receipts, and full tree verification stay intact. Automatic SDK downloads are off by default and require explicit opt-in.

A [full offline catalog](catalog.md#make-an-offline-copy) includes the static CLI and a signed local cache for every bundled native recipe with a source archive.

## Quick start

On a machine that already has a prepared native SDK (from `lithra sdk`):

```sh
lithra cache keygen --secret ../cache.key --public ../cache.pub
lithra cache push ./prebuilt-cache --secret ../cache.key --set-default-sdk --skip-toolkits toolbox
```

`--skip-toolkits` leaves out the second copy of the binaries in `toolbox`. Clients assemble the toolkit locally from the verified packages without a compiler. This saves transfer space. Local toolkits still take up disk space and Lithra still verifies every file on reuse.

Keep `cache.key` outside the repository and cache directory. Distribute `cache.pub` (or the printed `ed25519-...` key string) through a trusted channel.

On a fresh developer machine without a native SDK:

```sh
lithra dev --init
lithra cache add ./prebuilt-cache --public ../cache.pub
lithra dev --task hello
```

`lithra cache add` saves the trusted cache source and public key in `.lithra/cache.json`. If you omit `--sdk-id`, Lithra checks the cache for a signed default SDK pointer (`sdks/default-<os>-<arch>.json`), verifies its signature, and pins that SDK digest in `.lithra/cache.json`.

When `lithra dev --task hello` runs, Lithra pulls verified prebuilt entries for each missing package, assembles the project's `dev` toolkit locally in pure Rust, and runs the task. Subsequent runs use the local store and work offline:

```sh
lithra dev --offline --task hello
```

### Environment variable setup

For CI jobs or disposable shells, pass the cache without writing `.lithra/cache.json`:

```sh
LITHRA_CACHE=https://cache.example.org/lithra \
LITHRA_CACHE_PUBLIC_KEY="ed25519-..." \
lithra dev --task hello
```

Supported environment variables:

- `LITHRA_CACHE`: Local directory path or `https://` base URL (plaintext `http://` and embedded credentials are rejected).
- `LITHRA_CACHE_PUBLIC_KEY`: Inline `ed25519-<base64>` string, a text `.pub` file, or a raw 32-byte `.pub` file from `lithra os keygen`. Required whenever `LITHRA_CACHE` is set.
- `LITHRA_SDK_ID`: Explicit `blake3-...` native SDK digest (overrides `.lithra/cache.json`; conflicts with `LITHRA_HOST_TOOLS=1`).
- `LITHRA_AUTO_FETCH_SDK=1`: Opts into automatic verified SDK download if a non-toolkit package misses both the local store and all configured caches.

## Commands

| Command | Purpose |
| --- | --- |
| `lithra cache keygen --secret <file> --public <file>` | Create a PKCS#8 Ed25519 private key (`0600`) and public key file. |
| `lithra cache add <source> --public <key>... [--sdk-id <id>] [--auto-fetch-sdk]` | Register a trusted directory or `https://` cache in `<store>/cache.json`. |
| `lithra cache remove <source>` | Remove a configured cache from `<store>/cache.json`. |
| `lithra cache status [--json]` | Show the active SDK mode (`local-sdk`, `prebuilt-sdk-id`, `host-tools`, or `unconfigured`) and configured caches. |
| `lithra cache sdk-policy [--sdk-id <id> \| --clear-sdk-id] [--auto-fetch-sdk <bool>]` | Pin or clear the target SDK digest and toggle opt-in SDK fetching. |
| `lithra cache push <dir> --secret <key> [--set-default-sdk] [--skip-toolkits] (<pkg> \| --dev [dev.mr] \| --plan <json>)` | Export and sign native packages into `<dir>`. Optionally omit toolkits. |
| `lithra cache pull [--source <src> --public <key>...] [--sdk-id <id>] (<pkg> \| --dev [dev.mr] \| --plan <json>)` | Pull and verify prebuilt entries without falling back to a compiler. |
| `lithra cache push-sdk <dir> --secret <key> [--sdk <dir>] [--set-default]` | Verify, pack, and sign a prepared native SDK into `<dir>`. |
| `lithra cache pull-sdk [--source <src> --public <key>...] [--sdk-id <id>] [-o <dir>]` | Explicitly download and verify a signed native SDK (defaults to `<store>/sdk`). |
| `lithra cache verify <dir> --public <key>...` | Audit all signed manifests, default pointers, and blobs in a local cache offline. |

`--store <dir>` and `--offline` apply to all `lithra cache` subcommands. In `--offline` mode, local directory caches remain usable while `https://` caches fail immediately if a remote read is needed.

## When you need the sources

A signed binary cache lets you run a tool without downloading its source. For `lithra dev --receipt` or `lithra capture`, you also need a local toolchain and the pinned source archives. To rebuild every dependency without using prebuilt binaries, run `lithra build --from-source`. To compare the results with an existing receipt, use `lithra verify dev.json --rebuild` with the sources available locally.

## Opt-in verified SDK acquisition

If a project requests a package that is not in `.lithra/store` or any configured binary cache, Lithra refuses to download an SDK by default and reports how to proceed.

To distribute a verified SDK alongside prebuilt packages, publish it from the builder:

```sh
lithra cache push-sdk ./prebuilt-cache --secret ../cache.key --set-default
```

Developers can then opt in either once or per store:

```sh
# One-shot explicit download into .lithra/sdk
lithra cache pull-sdk --source ./prebuilt-cache --public ../cache.pub

# Or enable opt-in fallback in .lithra/cache.json
lithra cache sdk-policy --auto-fetch-sdk true
```

Before publishing the SDK to `.lithra/sdk`, Lithra checks the Ed25519 signature and verifies the archive BLAKE3 hash and byte count. It then unpacks safely into a staging directory, runs `Store::sdk_id` over the full tree, and renames atomically without overwriting an existing directory or symlink.

## Architecture and integrity

### Cache layout

```text
<cache>/
  entries/<store-key>.json        # Signed package manifest
  sdks/<sdk-id>.json              # Signed SDK bundle manifest
  sdks/default-<os>-<arch>.json   # Signed default SDK pointer
  blobs/<archive-blake3>.tar.gz   # Content-addressed deterministic archive
```

Each package store key is the same SHA-256 Merkle key used by `.lithra/store`:

```text
SHA256("lithra-build-v1/{OS}/{ARCH}/" || "native-sdk-static-v2/{sdk_id}" || plan_json || dep_digests...)
```

Because `sdk_id` is a 50-character BLAKE3 digest string, a developer machine does not need the SDK filesystem on disk to compute exact store keys for prebuilt packages. Pure-Rust `Build::Toolkit` entries (including `dev` toolkits created from `dev.mr`) never invoke a compiler, so Lithra can assemble any new combination of cached tools locally while keeping identical store keys.

### Reuse across projects

When hashing a package, Lithra visits its dependencies in the order that package declares. A project can list Git before Python or after it and reuse the same Python cache entry. Both use zlib. The order of the project itself still matters for its own plan.

Older caches can miss a shared dependency if they recorded it in a different order. Push the plan again with the current CLI to populate the new keys. Existing entries stay on disk.

### Verification chain

Before any pulled package enters `.lithra/store`, Lithra checks every layer in order:

1. **Manifest signature:** Verify an Ed25519 signature over a fixed, domain-separated canonical transcript (`lithra-native-cache-v1`). The transcript covers the store key, package name, version, OS, architecture, SDK digest, `plan.json` SHA-256, output tree BLAKE3 digest, archive BLAKE3 hash, and archive byte size. Manifests support multiple signatures for key rotation.
2. **Request binding:** Confirm the signed manifest matches the exact requested store key, package, version, OS, architecture, SDK digest, and `plan.json` SHA-256. This blocks cross-key replay and cross-SDK substitution.
3. **Streaming blob check:** Stream `blobs/<archive-blake3>.tar.gz` into a temporary file inside `.lithra` while hashing with BLAKE3 and enforcing the declared byte size. Reject mismatches before unpacking.
4. **Safe extraction:** Reject absolute paths, `..` traversal, duplicate entries, hardlinks, special files, setuid/setgid bits, and (for packages) absolute symlinks. Apply exact directory permissions deepest-first so read-only directories unpack cleanly.
5. **Tree and plan check:** Recompute the parallel BLAKE3 tree digest (`archive::checksum`) over the unpacked tree and confirm it equals the signed `output_digest`. This pass also verifies that every package symlink stays inside the package root. Finally, confirm `share/lithra/plan.json` matches the expected selection byte for byte.
6. **Atomic publication:** Write `digest` in the staging directory and rename atomically into `.lithra/store/<store-key>`. Any failure deletes the temporary staging directory and leaves `.lithra/store` untouched.

### DAG wave parallelism

During `realize` and `cache pull`, Lithra resolves packages in dependency waves:

- Local store hits accumulate across waves and flush together through the parallel BLAKE3 verifier (`verify_entries`). When all packages are already local, Lithra never touches cache directories or network sockets.
- Independent misses in a wave (for example `oniguruma`, `pcre2`, `fd`, `bat`, and `fzf`) are pulled, verified, and unpacked concurrently across up to four worker threads.
- `cache push` compresses and hashes each tree in a single streaming pass (`tar` -> `gzip` fast -> `blake3`), runs across up to four workers, and skips entries that already carry a valid signature from the same key and an intact blob.

## Measured performance

Measured with a release build (`cargo build --locked --release`) on an AMD Ryzen 7 PRO 7840U running Linux 7.3.10 (x86-64) against a local directory copy of the 8-package statically linked `toolbox` (`oniguruma`, `pcre2`, `jq`, `ripgrep`, `fd`, `bat`, `fzf`, `toolbox`; 60.23 MiB unpacked, 29.50 MiB compressed at 49.0% with gzip level 1).

| Operation | Result |
| --- | --- |
| Cold parallel `cache push` (8 packages, 60.23 MiB -> 29.50 MiB) | 210.7 ms |
| Idempotent re-push (8 packages verified and skipped) | 15.7 ms |
| Offline `cache verify` (8 manifests, 29.50 MiB blobs, 1 default pointer) | 12.9 ms |
| Cold SDK-less `lithra dev --task check` (5 tools: 7 pulled + local `dev` assembly + `jq --version`, median of 7 fresh stores) | 93.6 ms (89.1 to 96.5 ms) |
| Cold SDK-less `lithra install toolbox` (all 8 packages pulled) | 180.7 ms |
| Warm offline SDK-less `lithra dev --offline --task check` (31 runs) | 9.49 ms median, 9.88 ms p90 |
| Warm offline local-SDK `lithra install toolbox --offline` (31 runs) | 9.95 ms median, 10.34 ms p90 |
| Warm offline SDK-less `lithra install toolbox --offline` (31 runs) | 9.80 ms median, 10.18 ms p90 |

In a separate check, `--skip-toolkits` reduced the total size of the compressed blobs for the same toolbox from 29.49 MiB to 16.61 MiB. A fresh offline store pulled seven packages, assembled the toolbox and ran jq and ripgrep with an empty PATH.

The timings above use a local directory with the full toolkit included. They exclude network transfer, SDK preparation and compilation. The five-tool task assembled the project locally. Results will vary with the hardware and cache location.
