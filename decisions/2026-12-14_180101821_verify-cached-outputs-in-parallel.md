+++
schema_version = 1
id = "01M9TVE4KXT7XKBJW05YSWS1Z4"
title = "Verify cached outputs in parallel"
date = "2026-12-14"
status = "accepted"
related_to = ["01M9T4ZZS7PS8PF49X8ENN3QHQ"]
+++
Lithra verifies every cached file before reuse. Recreating a tar stream for each package serialized this check, even when the requested installation was already active.

The [store](../src/plan/native.rs) batches cached outputs until the next build. Up to eight workers hash their files in parallel. The [tree digest](../src/plan/native/archive.rs) covers paths, file contents, lengths, permission bits and symlink targets in a stable order. Rollback checks both installations before switching the link.

For an older entry, Lithra verifies the original SHA-256 digest before recording a BLAKE3 digest alongside it. The original digest stays in the build key so existing dependants keep their cache hits. New entries use BLAKE3 directly. Downloads and exported archives keep SHA-256.

On a Ryzen 7 PRO 7840U running Linux, the [paired benchmark](../benches/warm.rs) measured 31 warm offline installs of the eight-package toolbox per release binary. The median fell from 55.03 ms at `b22de0d` to 7.23 ms. The 90th percentile fell from 57.44 ms to 8.52 ms. The timed runs exclude the first migration and any source compilation.
