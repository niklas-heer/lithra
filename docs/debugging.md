# Portable bug reports

Use `capture`, `open`, and `compare` to share reproducible native `dev.mr` environments and diagnose why two machines disagree.

## Capture a bug report

Run `capture` in a project with a `dev.mr` file to pack a single deterministic `.lithra` bundle.

```sh
lithra capture -o bug.lithra
lithra capture -f dev.mr --recipes ./recipes --store .lithra --offline -o bug.lithra
```

Run this in a trusted project with a local SDK. Lithra verifies the pinned sources and builds missing tools, so capture can run build scripts. Use `--offline` to require local sources.

Lithra packages the declared project, any custom recipes it uses, the receipt and the exported tools. It does not scan your working directory or copy your environment. Review those files before sharing. A task argument, a comment or a compiled program can still contain private information.

`capture` refuses to overwrite an existing file or write inside the package store.

## Bundle contents

A `.lithra` file is a deterministic uncompressed tar archive with `manifest.json` as its first member:

- `manifest.json`: format version, Lithra version, target OS and CPU architecture, optional SDK digest, and included tool names. It also lists the exact byte length and BLAKE3 digest of every other member.
- `dev.mr`: the exact project file bytes that were evaluated.
- `receipt.json`: the verified native `Receipt` with the resolved plan, source pins, tasks, and BLAKE3 output tree hashes.
- `recipes/<name>.mr`: included only when `--recipes` is used, and limited to packages in the resolved plan.
- `tools.tar.gz`: the deterministic native tools archive produced by `Store::export_with_receipt`, including `share/lithra/plan.json` and upstream licenses.

Keeping the outer tar uncompressed avoids compressing `tools.tar.gz` twice. It also lets `open` verify every member in one streaming pass without decompressing binaries.

## Inspect and run tools from a bundle

By default, `open` verifies every byte in the bundle and prints a summary. It never runs commands, tasks, or build scripts automatically.

```sh
lithra open bug.lithra
lithra open bug.lithra --receipt > colleague.json
```

Verification checks:

1. Size and entry count bounds on the outer bundle.
2. Exact byte length and BLAKE3 digest of every member against `manifest.json`, with no missing, duplicate, or undeclared files.
3. Strict parsing of `receipt.json` and agreement with `manifest.json`.
4. Pure re-evaluation of the bundled `dev.mr` (and bundled `recipes/*.mr`, if present) to confirm they produce the exact `Dev` and `Plan` recorded in `receipt.json`.

To run an included native tool or declared project task on a compatible host, pass `-- <tool>` or `--task <name>` explicitly.

```sh
lithra open bug.lithra -- jq --version
lithra open bug.lithra --task hello
```

Execution needs no native SDK and no local `.lithra` store. Lithra checks host OS and architecture compatibility before unpacking. It then extracts `tools.tar.gz` into a private temporary directory with strict size and path checks. After verifying `share/lithra/plan.json` and `bin/`, Lithra runs only the requested tool from that directory and deletes it on exit.

Bundles are unsigned. The checks cannot tell you who made one. Tools and tasks run on your host with your permissions and environment. Run them only if you trust the sender.

## Compare receipts

Use `compare` to see why two native receipts differ in package, dependency, option, task, or output terms.

```sh
lithra compare colleague.json local.json
lithra compare colleague.json
lithra compare bug.lithra --offline
lithra compare colleague.json local.json --json
```

Both arguments accept either a JSON receipt (from `lithra dev --receipt`, `lithra receipt`, or `lithra open --receipt`) or a `.lithra` bug report bundle.

When you pass a single argument, Lithra evaluates your local `dev.mr` project and compares against it:

- If every source archive and package output already exists in `--store`, Lithra verifies all local bytes offline through `Store::cached_receipt` and compares output digests too.
- If the local store has unbuilt packages or no native SDK is configured, Lithra skips downloads and builds. It still reports platform, package, dependency, option, source, and task differences.

When a package's recipe, dependencies, options, and toolchain all match yet its output hash differs, `compare` flags it as reproducibility drift. When an upstream dependency's output changed, downstream packages list that dependency as the cause.
