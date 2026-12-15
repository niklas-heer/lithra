+++
schema_version = 1
id = "01M9VN5N62QDZNS4FJ0DR65RV0"
title = "Rebuild Lithra inside Forge"
date = "2026-12-15"
status = "accepted"
related_to = ["01M9VFZRB1KAXXNKZX2KWZSEDC", "01M9TZFFZFN97KSN32PAY47AWA"]
+++
Build Lithra and the Morrow compiler inside a [Forge development guest](../README.md#rebuild-lithra-inside-lithra). Include the locked source tree and Forge’s compiled C tools. Pin upstream rustc, Cargo and the standard library. The guest boots without a network adapter, a host directory or a precompiled Lithra executable.

The new CLI evaluates Forge and writes the next boot image. Compare the returned kernel and initial RAM filesystem with the parent on the host. Boot the returned image to compare two independently compiled CLIs.

This lets a second machine repeat the build without the original checkout or its compilers. It adds a larger development image and leaves the bootstrap toolchain in the trust boundary. Keep the smaller Forge seed for kernel work.
