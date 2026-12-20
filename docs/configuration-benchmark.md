# Time to evaluate one system configuration

On 2026-12-14, Lithra took about 1.7 ms to evaluate Studio and print JSON. Nix 2.34.3 took about 19 ms to evaluate the equivalent attribute set. Across three batches, the ratio of median times was 11.1×. This measures a short CLI invocation on one Linux machine. Startup costs matter at this scale.

These results use the Studio recipe at commit `4ad128c`. The current recipe uses a different HTTP server and adds a service retry setting.

The [benchmark](../benches/config.rs) launches fresh processes on an AMD Ryzen 7 PRO 7840U. Each batch alternates which command goes first, discards five warmup pairs and records 101 pairs. It compares parsed JSON on every invocation, outside the timer.

| Batch | Lithra median | Nix median | Lithra p95 | Nix p95 |
| --- | ---: | ---: | ---: | ---: |
| 1 | 1.704 ms | 18.941 ms | 2.125 ms | 21.160 ms |
| 2 | 1.719 ms | 19.065 ms | 2.232 ms | 22.161 ms |
| 3 | 1.664 ms | 18.430 ms | 2.252 ms | 21.034 ms |

The default release CLI compiles and checks the [Morrow configuration](../examples/studio.mr) and applies its defaults. The [Nix expression](../benches/fixtures/studio.nix) spells out the same settings. Nix evaluates it with `nix-instantiate --eval --strict --json` and a dummy store. Both commands read local files with warm filesystem caches. The original measurements used Bubblewrap. The current benchmark uses Lithra’s Linux namespaces to isolate the batch from the network and any installed store.

The benchmark skips Nixpkgs, the NixOS module system, dependency resolution, downloading, compiling packages, booting and switching. It provides no evidence about the relative speed of those operations or longer-running language evaluation.

## Reproduce

Use x86-64 Linux with unprivileged user namespaces, Python 3, mise and the pinned Rust toolchain. Unpack a trusted binary distribution of Nix into a disposable directory. Leave the installer untouched. From this checkout run the following command three times.

```sh
LITHRA_NIX_DIST="$PWD/scratch/nix-2.34.3-x86_64-linux" mise run bench-config
```

The task builds the release CLI and benchmark. It mounts the unpacked distribution read-only inside the namespace. Only this optional comparison uses Nix.
