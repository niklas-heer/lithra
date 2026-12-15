+++
schema_version = 1
id = "01M9VFZRB1KAXXNKZX2KWZSEDC"
title = "Build guests from upstream source"
date = "2026-12-15"
status = "accepted"
supersedes = ["01M9VDZB0FQXDKJ3070149SHXY"]
related_to = ["01M9VCC4S6DYJKNCDEV8TRBTTA", "01M9TZFFZFN97KSN32PAY47AWA"]
+++
Build the shipped Linux guests and their tools from pinned upstream sources. This keeps Lithra independent of distribution repositories, package formats and installers.

[Forge](../src/recipes/forge.mr) uses the host C and C++ toolchain to bootstrap GCC, binutils, musl and build utilities. The kernel and userspace build in an empty filesystem with those tools. A Forge seed carries the compiled tools for an offline guest rebuild.

[System locks](../docs/systems.md) now name the source archives, including the compiler and kernel. Rust and Go applications also use upstream lock files and host language toolchains. The smaller catalog and longer first build are the costs. Verified package outputs can serve several projects.

Upgrades still test disposable guests. Only an explicit interactive boot can attach private home directories and login credentials.

Two host builds and an offline guest rebuild produced these SHA-256 digests.

- Linux 6.12.122 `bf08991c1094fe74be287ec8119a456442d2b861daa868c239f93b7b8e360d44`
- Initramfs `938e070ff20253bc20897744eff97c862f7d9a0e8e70fdf5115e78fc82953125`

The musl archive needs a deterministic symbol index. Otherwise its timestamp changes the initramfs on each build.
