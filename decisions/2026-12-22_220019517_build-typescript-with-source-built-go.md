+++
schema_version = 1
id = "01MAFWA1SXAVMJ21SN3N5SNFVZ"
title = "Build TypeScript with source-built Go"
date = "2026-12-22"
status = "accepted"
related_to = ["01MAA4YCCBYBVW5A8SZHWBGY6W"]
+++
Build [TypeScript 7](../src/recipes/typescript.mr) from its Go source inside the [native SDK](2026-12-20_163547723_prepare-sdks-inside-the-build-machine.md). The npm package selects a platform binary. Building the compiler here lets us trace it back to pinned sources and the SDK’s compiler chain.

Go 1.27 requires a newer bootstrap compiler than the SDK supplies. Two cached recipes extend Go 1.23.12 through 1.25.14 to 1.27.5. Existing Go recipes keep the SDK default. The first TypeScript build takes longer and keeps two extra compiler trees in the store.

The recipe pins the Linux build’s Go module files. Lithra verifies them before supplying a local module mirror to the disconnected build. The exported compiler embeds its declaration files and runs without Go or Node.js.
