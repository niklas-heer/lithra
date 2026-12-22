# Native packages

Use `lithra shell git curl python3 jq` to try a few tools without editing a project. With a trusted cache or a local SDK, this runs on x86-64 Linux. To see the plan first, copy [dev-tools.mr](../examples/dev-tools.mr) to `dev.mr` and run `lithra plan`.

## Choose tools

| What you want to do | Names for `dev.mr` |
| --- | --- |
| Check out code and transfer files | `git`, `curl`, `rsync` |
| Run scripts and query data | `bash`, `python3`, `lua`, `jq`, `sqlite3`, `bc` |
| Run JavaScript and manage packages | `nodejs`, `npm` |
| Check types, lint JavaScript and format code | `typescript` (provides `tsc`), `eslint`, `prettier` |
| Keep project notes and browse SQLite data | `pman`, `sqlite-studio` |
| Search and read files | `ripgrep`, `fd`, `fzf`, `bat`, `tree`, `grep`, `gawk`, `sed` |
| Work with files and processes | `coreutils`, `findutils`, `diffutils`, `patch`, `which`, `time` |
| Build software | `cmake`, `meson`, `ninja`, `make`, `pkgconf`, `bison`, `m4`, `gperf` |
| Pack and extract archives | `tar`, `gzip`, `xz`, `zip`, `unzip`, `zstd` |
| Link libraries in a native recipe | `mbedtls`, `zlib`, `pcre2`, `oniguruma` |

Run `lithra list` to check versions. The [catalog project](../examples/catalog.mr) selects every native tool. The `toolbox` shortcut combines fd, ripgrep, jq, bat and fzf. Select either the shortcut or its individual commands to avoid duplicate names.

## Check JavaScript and TypeScript

Copy [typescript.mr](../examples/typescript.mr) to `dev.mr` in an empty directory. The first run needs a trusted cache or the native SDK and access to the pinned sources.

```sh
echo 'const answer: number = 42;' >answer.ts
echo 'module.exports = [{ rules: { "no-debugger": "error" } }];' >eslint.config.cjs
lithra dev --task typecheck -- answer.ts
lithra dev --task format -- answer.ts
lithra dev -- tsc --target es2022 answer.ts
lithra dev --task lint -- answer.js
```

The example checks TypeScript with `tsc` and lints the generated JavaScript. For an existing project with a `tsconfig.json`, run `lithra dev --task typecheck` without a filename. Install any project-specific ESLint plugins and TypeScript declarations in your project. The formatter checks files without editing them. Run `lithra dev -- prettier --write answer.ts` to apply changes.

The [TypeScript 7 recipe](../src/recipes/typescript.mr) builds `tsc` from source for x86-64 Linux. Select just `typescript` to check a project without Node.js. The compiler embeds its declaration files. Running the JavaScript it emits still requires a JavaScript runtime. The recipe provides the compiler CLI only. Projects that import the npm package need their own dependency.

With the [native SDK](../README.md#prepare-the-native-sdk), build and export the compiler as follows. The first source build can take several minutes because it also builds two Go compilers.

```sh
lithra build typescript
lithra export typescript --offline -o tsc.tar.gz
```

The export includes the compiler, its plan and license notices. Both Go stages stay in the build store. To force a fresh build of all three stages, run `lithra build typescript --from-source`. Add `--offline` if you already have all 17 source inputs.

ESLint, Prettier and the SQLite tools still use Node.js. Combined toolkits share a copy when the runtime bytes and permissions match.

## Keep project notes in SQLite

Use the same recipe. Set `PMAN_HOME` to a private directory outside version control. The commands below use a temporary directory for the example.

```sh
export PMAN_HOME="$(mktemp -d)"
lithra dev --task note -- 'Verify the offline export'
lithra dev -- pman recall offline --all
lithra dev --task browse -- "$PMAN_HOME/pman.db"
```

Open the local address that SQLite Studio prints. Browse the `notes` table and press Ctrl+C in the terminal to stop the server. The task opens the database read-only and leaves the browser launch to you. Both tools use Node’s built-in SQLite support. Node 22 may print an experimental feature warning.

## What to check before migrating

- `nodejs` provides `node` with TLS and ICU internationalization. The static runtime resolves hosts through the hosts file and DNS. It reads local user and group files. It skips host NSS plugins, so names that depend on services such as mDNS or LDAP may be unavailable. The separate `npm` recipe includes its own runtime. Select both to put `node` on PATH for project scripts. Opening a dev shell leaves your project’s dependencies alone. [Packaging a command](packaging.md#package-a-nodejs-command) can install locked dependencies inside the SDK. npm can fetch packages and run scripts with your permissions when you invoke it.
- `cmake` includes CTest, CPack and the CMake modules. This build omits HTTPS downloads. Meson carries its Python interpreter. Select `ninja` as well for a Ninja build. A development shell still needs a compiler to compile C or C++. The [native recipe builders](packaging.md) use the SDK's compiler.
- Python 3.13 includes SQLite, TLS and a compressed standard library. The interpreter can import modules after you move the project. This build omits pip bootstrapping, Tk and the test suite. Lithra does not resolve Python dependencies.
- Git includes local repository commands and HTTP and HTTPS helpers. SSH needs a separate client. Git and curl expect a trusted CA bundle at `/etc/ssl/certs/ca-certificates.crt` for HTTPS. Network access, certificates and user settings depend on the machine running the tools.
- Choose both `bison` and `m4` to generate parsers. `pkgconf` provides `pkg-config`. The static coreutils build omits `stdbuf`, which needs a shared library. Some auxiliary scripts require a shell.
- Project tasks inherit your environment. Adding a library to a project does not configure compiler search paths. Use recipe dependencies when building against a library. The Git and Python recipes use SDK input paths, so use the native SDK for a full source build.

## Make an offline copy

On a builder with a [prepared native SDK](../README.md#prepare-the-native-sdk), run these commands from the repository root. The first command builds the CLI. The next one fetches any missing pinned sources and builds the catalog. Packing runs offline.

```sh
mise run build
target/release/lithra dev -f examples/catalog.mr -- git --version
mise run pack-catalog
```

The task creates `scratch/lithra-catalog.tar.gz` and prints its SHA-256 checksum. It refuses to overwrite an existing archive. Each archive has its own temporary signing key. Only the public key goes into the archive. For a persistent team cache, see [signing and publishing packages](native-cache.md).

Verify the archive against a checksum from a trusted source before running the included CLI. Extract it and enter `lithra-catalog` in its final location. The cache configuration records the absolute path.

```sh
./lithra cache add cache --public cache.pub --offline
./lithra dev --offline --task check
./lithra dev --offline -f catalog.mr -- lua -e 'print(6 * 7)'
./lithra dev --offline -f catalog.mr -- node -p '6 * 7'
```

The three commands after setup should print `42`. The archive also includes `typescript.mr`. Try `./lithra dev --offline -f typescript.mr -- tsc --version`. You can edit `dev.mr` to choose a smaller set. The archive covers the default recipes. Changing a build option can require a new build.
