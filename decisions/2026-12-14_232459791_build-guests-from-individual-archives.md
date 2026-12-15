+++
schema_version = 1
id = "01M9VDZB0FQXDKJ3070149SHXY"
title = "Build guests from individual archives"
date = "2026-12-14"
status = "superseded"
superseded_by = ["01M9VFZRB1KAXXNKZX2KWZSEDC"]
related_to = ["01M9VCC4S6DYJKNCDEV8TRBTTA", "01M9TZFFZFN97KSN32PAY47AWA", "01M9TV5D8XA21ZDNTVNQB97XNR"]
+++
Build guests from pinned archives. This replaces the Alpine inputs in the earlier guest, Forge and shared lock decisions. Their offline rebuild and activation checks still apply.

Lithra resolves a pinned Debian amd64 index and unpacks data members into an empty filesystem. It runs no distribution package manager or maintainer scripts. The [systems guide](../docs/systems.md) covers the migration to format 2 and packages that need extra setup.

[Forge](../src/recipes/forge.mr) uses prebuilt tools only during bootstrap. An offline guest rebuilt Linux 6.12.122 and its userspace byte for byte. The SHA-256 digests match the host build.

- Kernel `565e54c891a7d5d020aed29b44921217eb06c65c674c0e53aa680d3bec8f50a7`
- Initramfs `d2a6e86b8ba5a7625134a5eda2654633e16413fcd6886683055a1639d3037eeb`

System upgrades test disposable guests. Only an explicit interactive boot can attach private home directories and login credentials.
