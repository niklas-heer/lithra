+++
schema_version = 1
id = "01M9ZT5Z1CZ8TP0KJYNCTD4C9B"
title = "Rebuild the builder offline"
date = "2026-12-16"
status = "accepted"
related_to = ["01M9YCWH0SM3W5TVAZMRRZ9YSN"]
+++
Let a [Lithra builder](../scripts/seed/root/renew) build its successor offline. Each generation carries its own kernel, build tools and project snapshot. A separate [source archive](../scripts/seed/root/renew-inputs) lets the next machine rebuild GCC from hex0, then compile a new SDK, Linux, glibc and the remaining tools.

The original compiler bootstrap still needed a host distribution to prepare each new machine. Reusing the previous builder moves that dependency to the first generation. A local rebuild can reuse a trusted GCC checkpoint to save time. The booted guest starts without a compiler.

This choice adds a second kernel build for the standalone EFI file and about 594 MiB of sources. A [successful rebuild](../docs/bootstrap.md#rebuild-the-builder) demonstrates what the machine can do offline. We still trust the initial machine, its recipes and the hardware or emulator that runs it.
