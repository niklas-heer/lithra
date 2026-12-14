+++
schema_version = 1
id = "01M9VCC4S6DYJKNCDEV8TRBTTA"
title = "Share one lock across shell and guest"
date = "2026-12-14"
status = "accepted"
related_to = ["01M9T4ZZS7PS8PF49X8ENN3QHQ", "01M9V17GSCYATSYC7TAQ8NEJBK"]

+++
Use one typed [system recipe](../examples/studio.mr) and lock for a development environment and boot image. Alpine supplies the package solver, signed indexes and binaries. Lithra pins the archives and builds declared project sources in a network-isolated namespace. This gives developers a larger package selection without maintaining separate shell and guest definitions.

Keep the development environment when only boot settings change. Require a successful guest check before switching profiles. Sign the build key and both image digests for explicit cache imports.

The tradeoffs are an x86-64 Linux target, trust in upstream binaries and limited support for installation scripts and ownership. [Forge](../README.md#rebuild-the-kernel-inside-the-guest) remains the source rebuild path. The [systems guide](../docs/systems.md) covers verification and recovery.
