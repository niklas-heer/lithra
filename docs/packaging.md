# Package a tool and share the recipe

`lithra package` helps you write a recipe, test it and publish it to a registry. A registry is a normal directory. You can commit it to Git, copy it or put it on a file server. Lithra never uploads it for you.

Set up a [native SDK](../README.md#prepare-the-native-sdk) before you build. For a quick try with your host's compilers, set `LITHRA_HOST_TOOLS=1`.

## Write a recipe

```sh
lithra package init onig --version 6.9.10 \
  --url https://github.com/kkos/oniguruma/releases/download/v6.9.10/onig-6.9.10.tar.gz \
  --fixed-prefix --description "Regular expression library"
```

This downloads the archive, finds its build system and writes `recipes/onig.mr`. It does not run anything from the archive.

The first download decides the checksum in the recipe. Compare it with the one the project publishes, or pass that checksum with `--sha256`. Lithra accepts hexadecimal and `sha256-BASE64` and rejects a different file. Use `--archive FILE` if you already have a copy.

### Supported build systems

| Files at the top of the archive | Build | Options |
| --- | --- | --- |
| Executable `configure` | `./configure`, `make`, `make install` | `--configure=--disable-nls`, `--fixed-prefix` |
| `Cargo.toml` and `Cargo.lock` | `cargo build --locked` | `--binary`, `--feature` |
| `go.mod` and a `main` package | `go build` | `--binary`, `--ldflags` |

If an archive supports more than one, choose with `--build`. The archive must be a `.tar.gz` with one top-level directory. Lithra cannot build CMake, Meson, Zig, Python or Node.js projects yet. `package init` tells you when it finds one.

With the native SDK, builds have no network access. Cargo and Go projects can only use dependencies that the SDK already includes. For other projects, use `LITHRA_HOST_TOOLS=1`.

To install several tools together, create a toolkit:

```sh
lithra package init search-tools --toolkit --dependency ripgrep --dependency fd
```

A recipe directory replaces the bundled catalog. Every dependency needs its own file in that directory. You can copy bundled recipes from [src/recipes](../src/recipes).

## Test it

```sh
lithra package test onig --rebuild -- onig-config --version
```

The test builds the package and checks that it installs a program or library. The command after `--` must be one of the package's programs and must succeed. `--rebuild` compiles everything again in a fresh store and compares all files. With host tools, a `configure` project usually needs `--fixed-prefix` to pass, because its files otherwise contain the store path.

Builds run upstream code. Only test sources you trust, especially with host tools, where the build has your permissions.

## Publish it

```sh
lithra package publish onig --registry ../registry -- onig-config --version
```

Lithra copies the recipes, runs the same test and publishes that copy. A failed test leaves the registry unchanged. Add `--with-dependencies` to publish the recipes the package needs as well. The registry must be able to resolve the package on its own and without breaking its other packages.

A registry looks like this:

```
registry/
  registry.json                 checksums, source pins and release history
  onig.mr                       current recipe
  versions/onig/
    6.9.10-60fcdab76135.mr      every published recipe
    6.9.10-60fcdab76135-linux-x86_64.receipt.json
```

The receipt records the sources and output hashes from the test. Check it with `lithra verify`.

You cannot silently change a published version. If you fix a recipe without changing its version, pass `--revise`. The old recipe stays in `versions`. To go back, copy it to your recipe directory and publish it again.

## Use a registry

```sh
lithra package search regular --registry ../registry
lithra dev --recipes ../registry --plan
lithra install onig --recipes ../registry
```

Search looks at names and descriptions. It first compares every current recipe with the checksums in `registry.json` and stops if one differs. Add `--json` to see pins and history.

The other commands read the recipes directly and skip that comparison. They still check every source archive against the pin in its recipe. The registry has no signatures, so get it from someone you trust.

## Update a recipe

```sh
lithra package update onig --version NEW_VERSION
lithra package test onig --rebuild
```

Lithra replaces the version in the archive address, downloads the new release and pins it. Pass `--url` if the address does not contain the version. `--sha256` and `--archive` work as they do for `init`.

Options, comments and dependencies stay as you wrote them. Lithra evaluates the edited recipe before saving it. If the recipe computes its pin, for example from an option, the file stays unchanged and you get the new checksum to add by hand. A message tells you when another setting, such as Go linker flags, still contains the old version.

Lithra does not look for new upstream releases. You choose the version.
