+++
schema_version = 1
id = "01MADNG833HFQ5T8MWGSRNH4BT"
title = "Declare Makefile outputs in native recipes"
date = "2026-12-22"
status = "accepted"
related_to = ["01M9T1TFCM2SZSTTKMHKF04HMB", "01MAA1BNG4N5G2P4QEZMXAE7A3"]
+++
Use [Makefile recipes](../src/lithra.mr) for projects that need specific make targets or ship several programs. The recipe lists which files to install and can run one command after make. The native SDK runs these steps with the same isolation as other builds.

[Git](../src/recipes/git.mr) needs its HTTPS helper beside the executable. [Python](../src/recipes/python3.mr) needs a standard library that moves with the interpreter. Explicit output paths let both packages work from an unpacked toolkit.

- Make arguments, the final command and file mappings contribute to the package key. Authors must trust the build code.
- Changes to upstream output paths require recipe updates.
- The CLI reads gzip, XZ and bzip2 archives directly. The extra Rust dependencies keep recipe inspection and offline builds independent of host decompressors.
