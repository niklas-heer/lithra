+++
schema_version = 1
id = "01M9TV5D8XA21ZDNTVNQB97XNR"
title = "Assemble bootable Linux images offline"
date = "2026-12-14"
status = "accepted"
related_to = ["01M9T4ZZS7PS8PF49X8ENN3QHQ"]
+++

Lithra assembles an x86-64 kernel and a RAM filesystem from the exact files and hashes in a [Morrow system recipe](../src/recipes/system.mr). The [image builder](../src/plan/system.rs) reads verified APK archives directly. It runs no installer scripts. The first recipe uses prebuilt Alpine Linux inputs so an empty host needs only the static Lithra executable and access to those inputs.

A seed includes Lithra, the saved plan and the pinned archives. The guest can rebuild the image and the seed offline. A different CLI binary changes the seed. The kernel and tools still depend on upstream binary builds.

This path complements [native source builds](2026-12-14_112849447_build-packages-in-a-local-store.md), which continue to use host compilers. The guest boots in memory with a local root console. It has no persistent disk or update service.
