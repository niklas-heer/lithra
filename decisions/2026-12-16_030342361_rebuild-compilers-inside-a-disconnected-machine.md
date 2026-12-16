+++
schema_version = 1
id = "01M9YCWH0SM3W5TVAZMRRZ9YSN"
title = "Rebuild compilers inside a disconnected machine"
date = "2026-12-16"
status = "accepted"
related_to = ["01M9Y9WHP8MBNEQQB33G9B7KR9"]
+++
Run compiler rebuilds in a filesystem prepared from the [Forge seed](../scripts/toolroot) and [pinned sources](../scripts/seed/root/sources). Remove both temporary compilers before packing it. Include a kernel that can execute the 32-bit seed. This lets a disconnected machine start at hex0 even when the host kernel has disabled 32-bit programs.

Use the [same recipe](../scripts/seed/root/rebuild) for a Linux namespace and a booted guest. The namespace shares the host kernel. The guest uses its own kernel and has no network or shared directories. It can build TinyCC entirely in RAM. For larger builds, attach a read-only source archive and a new work disk. Never format an existing disk.

Keep initial provisioning and compiler rebuilds separate in the [verification record](../docs/bootstrap.md). The first machine still trusts the host tools used to prepare it. A successful TinyCC build says nothing about whether the complete Rust chain works. Require each Rust release to run a program before advancing, then require the final Cargo to build Lithra offline.
