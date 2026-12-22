+++
schema_version = 1
id = "01MAFNWQJDCCS3PFS7X8MTB0ZA"
title = "Pin production locks for registry releases"
date = "2026-12-22"
status = "accepted"
related_to = ["01MAFJQ88T7NH2PA1BSBND7RC4"]
+++
Pin a separate production lock for [ESLint](../src/recipes/eslint.mr). Its published npm archive lacks a lockfile and retains workspace and development settings. Resolving ranges during every build would make the installed tools depend on registry state.

The CLI embeds the [lock](../src/locks/eslint.json). Plans, receipts and cache keys carry its SHA-256 digest. The builder checks the release manifest against the lock and installs the pinned dependencies offline. Updating the lock requires rebuilding the CLI. Projects can still carry their own lockfile inside the archive.

Standalone commands retain a private Node executable. Toolkits link identical copies with matching permissions to one executable inside the output. This saves space while preserving the exact runtime required by [native addons](2026-12-22_191246362_link-addons-to-the-packaged-node-runtime.md).
