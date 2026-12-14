+++
schema_version = 1
id = "01M9T4ZZS7PS8PF49X8ENN3QHQ"
title = "Build packages in a local store"
date = "2026-12-14"
status = "accepted"
related_to = ["01M9T0N1SSVR0DZ89BSP060QX5", "01M9T1TFCM2SZSTTKMHKF04HMB"]
+++

Lithra builds packages directly from typed Morrow recipes. This replaces the Nix adapter and its package catalog. We keep pure planning, pinned sources and the option to inspect a plan before running a build.

The [local store](../src/plan/native.rs) verifies inputs and outputs. A failed build leaves the active installation in place. A previous installation stays available for rollback. The [builders](../src/plan/native/build.rs) use host tools, so an installation needs neither a daemon nor system privileges.

A saved JSON plan records what to rebuild. A binary archive lets someone run the tools on a compatible machine. The host compiler, libraries and environment can affect a rebuild. Builds execute trusted code without sandboxing.
