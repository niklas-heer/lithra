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
| `Makefile`, `makefile` or `GNUmakefile` | `make`, then copy selected outputs | `--binary`, `--make-arg`, `--configure` |
| Executable `configure` | `./configure`, `make`, `make install` | `--configure=--disable-nls`, `--fixed-prefix` |
| `CMakeLists.txt` | CMake with Ninja, then `cmake --install` | `--configure=-DBUILD_TESTING=OFF` |
| `meson.build` | Meson with Ninja, then `meson install` | `--configure=-Dtests=false` if the project defines `tests` |
| `package.json` with `bin` | Install a JavaScript command with Node.js | `--binary` |
| `Cargo.toml` and `Cargo.lock` | `cargo build --locked` | `--binary`, `--feature` |
| `go.mod` and a `main` package | `go build` | `--binary`, `--ldflags` |

Use a gzip, XZ or bzip2 tar archive with one top-level directory. Lithra detects compression from the file contents. When a project has a Makefile alongside another supported build system, Lithra prefers the other build system. Choose `--build make` to override that choice. For an archive that supports several builds, pass `--build cmake`, `--build meson` or another method from `lithra package init --help`.

### Build a CMake or Meson project

```sh
lithra package init ninja --version 1.12.1 --build cmake \
  --url https://codeload.github.com/ninja-build/ninja/tar.gz/refs/tags/v1.12.1 \
  --configure=-DBUILD_TESTING=OFF
lithra package test ninja -- ninja --version
```

Both builders stage the project's install rules under `/usr`. Repeat `--configure` for each option. The SDK supplies CMake and Ninja. For Meson, `init` adds the [Meson recipe](../src/recipes/meson.mr) and its Python dependencies to your recipe directory. If you already have a recipe for a tool, Lithra uses your copy. Include subprojects in the archive or provide them as declared inputs. Lithra disables CMake FetchContent downloads and Meson wrap downloads.

### Package a Node.js command

Use an archive with a `package.json` like this one and include the files the command imports.

```json
{"name":"@team/greet","bin":"./cli.js","type":"module"}
```

```sh
lithra package init greet --version 1.0 --url https://example.org/greet-1.0.tgz \
  --archive greet-1.0.tgz --offline
lithra package test greet -- greet
lithra package test greet --offline -- greet
```

Replace the example URL with the source of your archive. For a `bin` object with several commands, use `--binary NAME` to select one. The first test fetches missing sources and builds in the native SDK. Compiling V8 from source can take a long time. The second test uses only local inputs.

The command carries a private copy of Node.js. You can move the export to another compatible Linux machine and run it without installing Node.js or npm.

#### Install locked dependencies

Include a version 2 or 3 `package-lock.json` or `npm-shrinkwrap.json` beside `package.json` in the archive. Shrinkwrap takes precedence. The archive pin covers the lockfile. `package init` adds the Node.js and npm recipes automatically. For an existing recipe, add `npm` after `nodejs` in its dependencies. Copy the [npm recipe](../src/recipes/npm.mr) beside it.

Lithra downloads each distinct production tarball from `https://registry.npmjs.org/` and checks its SHA-512 or SHA-256 integrity value. The SDK runs `npm ci` offline with lifecycle scripts disabled. Lithra skips dev dependencies and executable links in `node_modules/.bin`. Include any transpiled JavaScript in the archive. Workspace links, Git, local paths and private registries are unsupported. Without a lockfile, include any required modules in the archive.

#### How the catalog pins ESLint

The published ESLint archive has no lockfile. The [ESLint recipe](../src/recipes/eslint.mr) pins both the archive and a [production lock](../src/locks/eslint.json) embedded in the CLI. This second pin is for catalog releases. For your own packages, include the lockfile in the archive.

To update the catalog, copy only `name`, `version` and `dependencies` from the release manifest into an empty directory’s `package.json`. Use the catalog npm to run `npm install --package-lock-only --legacy-peer-deps --ignore-scripts --no-audit --no-fund`. This avoids pulling in another copy of ESLint through plugin peer dependencies. Review the resolved versions, URLs and integrity values. Update the embedded file and both SHA-256 pins, then rebuild the CLI and run the offline catalog check.

#### Compile a native addon

Include `binding.gyp` and the C or C++ sources in the project or a locked dependency. A project with its own `binding.gyp` gets the npm recipe even without a lockfile. Lithra runs npm’s `node-gyp` with the SDK compiler, Python and headers from the pinned Node.js source. Review the build files before packaging. Gyp actions can execute code even with npm scripts disabled.

Use Node-API functions such as `napi_create_int32` and load the result with `require("./build/Release/answer.node")`. The SDK links the addon to the exact static Node executable in the export. Keep the two together. Addons that need shared libraries, V8 or NAN bindings, prebuilt binaries or custom install scripts are outside this support.

By default, Lithra packages the whole project except Python bytecode caches. Keep secrets out of the archive. To select top-level files and directories, set `files` in the `lithra.Script` record. Include `node_modules` for dependencies and `build` for a project-level addon.

### Select Makefile outputs

The following commands build the directory viewer tree and compare two builds.

```sh
lithra package init tree --version 2.2.1 --make-arg tree \
  --url https://oldmanprogrammer.net/tar/tree/tree-2.2.1.tgz
lithra package test tree --rebuild -- tree --version
```

The generated recipe expects an executable named `tree` at the source root. Pass `--binary` for a different name. To install multiple outputs or a nested file, edit the `files` map in the recipe. Each entry maps the destination to a path inside the build directory, such as `"bin/lua": "src/lua"`. Destinations must be under `bin`, `lib`, `include` or `share`. Lithra reserves `share/lithra`.

The optional `prepare` list runs one program with its arguments in the extracted source tree. The [Node.js recipe](../src/recipes/nodejs.mr) uses it to select the static runtime’s built-in name services. A nonempty `configure` list runs `./configure` after preparation and before make. The optional `finish` list runs one program with its arguments after make and before copying outputs. These steps execute code. Review the recipe and source before testing. The [Python recipe](../src/recipes/python3.mr) uses its freshly built interpreter to pack the standard library.

### Build a nested Go command

The SDK builds without network access. Cargo uses the SDK’s vendored crates. Go uses its local module mirror by default. A [Go recipe](../src/recipes/typescript.mr) can also declare its own inputs.

- Set `directory` to the directory containing the main package, such as `tsc/cmd/tsc`. Lithra runs `go -C` there and disables workspace discovery.
- Set `proxy` to a map of paths under `https://proxy.golang.org/` and their SHA-256 pins. Include the `.mod` and `.zip` files for each imported module version. A nonempty map replaces the SDK mirror for this build. Go checks the modules against the release’s `go.sum`.
- Add `go-toolchain` as a dependency to compile with Go 1.27.5 inside the SDK. With a custom recipe directory, copy [go-toolchain.mr](../src/recipes/go-toolchain.mr) and [go-bootstrap.mr](../src/recipes/go-bootstrap.mr) alongside the recipe.

For a monorepo with a nested `go.mod`, write the recipe directly. Automatic detection still looks for a top-level module.

### Combine tools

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
