+++
schema_version = 1
id = "01M9V17GSCYATSYC7TAQ8NEJBK"
title = "Verify machine forks with two boots"
date = "2026-12-14"
status = "accepted"
related_to = ["01M9TZFFZFN97KSN32PAY47AWA"]
+++

A machine carries the static Lithra runner, Forge kernel, compressed userspace, TinyCC and a [Morrow recipe](../examples/ember.mr). Keep the compiler separate so each guest can replace it with a fresh build. Omit its runtime library and rebuild it from source on every boot.

A fork should work on an x86-64 Linux host with QEMU and no store. The guest sends only a recipe and digest over serial. The host assembles the same bytes from its own components and checks the digest. The child boots, runs its programs and uses the original recipe to reconstruct the parent before the host saves the child.

This costs two boots. It tests reproducibility while reusing the kernel and static runner. The [full Forge rebuild](../README.md#rebuild-the-kernel-inside-the-guest) still needs bootstrap archives. Run `mise run test-machines` to check both directions and failed startup.
