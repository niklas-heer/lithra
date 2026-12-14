+++
schema_version = 1
id = "01M9TZFFZFN97KSN32PAY47AWA"
title = "Rebuild Linux and its userspace from pinned sources"
date = "2026-12-14"
status = "accepted"
related_to = ["01M9TV5D8XA21ZDNTVNQB97XNR"]
+++

The [forge recipe](../src/recipes/forge.mr) separates five source archives from 60 pinned bootstrap packages. This gives us a bootable system whose kernel and userspace we can compile again without a distribution mirror. The existing [binary guest](2026-12-14_175615773_assemble-bootable-linux-images-offline.md) remains available for the five-tool demo.

The host runs the [build](../src/plan/forge/build) in Bubblewrap with a fresh filesystem and no network. A separate seed supplies those inputs to the guest. The guest runs the same build inside a fresh root and checks both images against the original SHA-256 hashes. Identical source versions alone cannot establish that the outputs match.

The small guest carries TinyCC source, the configured headers, static libraries and Make. It uses TinyCC to compile TinyCC twice and checks the results against the installed compiler. Linux still needs GCC and binutils from the bootstrap set. The Rust CLI and Morrow run on the host.

On 2026-12-14 the offline rebuild passed under QEMU with KVM, six virtual CPUs and 6.5 GiB of RAM. Both runs produced these SHA-256 hashes.

| Output | SHA-256 |
| --- | --- |
| Linux 6.12.122 kernel | `81e1353ce91b5980054399fa7cdf368e7add0617ec75f48d25c1c16b7aa02e9b` |
| Initial RAM filesystem | `253ae97cd00b007aa2dad3f97828a105fecfbc99ba1eaa5ff0a8a2d79627f587` |
| Self-compiled TinyCC | `b7ed1811b21d0e1f18f119f6d9cfbcdc06411addd08f27e1478d03fff1a053c9` |

Repeat [the offline rebuild](../README.md#rebuild-the-kernel-inside-the-guest) after changing the recipe or builder. The hashes describe the default configuration at this revision.
