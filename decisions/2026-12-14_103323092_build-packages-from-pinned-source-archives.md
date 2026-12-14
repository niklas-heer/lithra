+++
schema_version = 1
id = "01M9T1TFCM2SZSTTKMHKF04HMB"
title = "Build packages from pinned source archives"
date = "2026-12-14"
status = "accepted"
related_to = ["01M9T0N1SSVR0DZ89BSP060QX5"]
+++

Lithra now lets a Morrow recipe define a source build independently of the package catalog in nixpkgs. The [jq recipe](../src/recipes/jq.mr) pins a release archive and chooses its configure arguments and library dependencies together.

The [adapter](../src/build.nix) uses the pinned Nix build environment. This first builder supports archives that ship a configure script and use make. Nix verifies the archive hash and runs upstream build code. Authors must trust that code.

A toolkit combines selected executables and carries the resolved plan. Exporting that plan with the adapter lets someone build the same selection using Nix alone. The export fixes the inputs but leaves the platform to the receiving machine.
