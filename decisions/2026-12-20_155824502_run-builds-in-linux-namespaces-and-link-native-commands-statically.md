+++
schema_version = 1
id = "01MAA2SXQPJ5BR277Y0RKHHF22"
title = "Run builds in Linux namespaces and link native commands statically"
date = "2026-12-20"
status = "accepted"
related_to = ["01MAA1BNG4N5G2P4QEZMXAE7A3", "01M9TZFFZFN97KSN32PAY47AWA"]
+++
Use [Lithra’s launcher](../src/isolate.rs) to create private Linux namespaces for builds. Link SDK-built commands and the Rust 1.97.1 bootstrap CLI statically. This replaces the Bubblewrap requirement in the [native SDK decision](2026-12-20_153308740_isolate-native-builds-from-host-toolchains.md). The SDK still supplies the compilers, registry sources and build libraries.

Moving the SDK alone left two requirements on the destination machine. Starting a build needed a separate launcher. Running the result could require a matching glibc or zlib. A static CLI can start its own namespace with a read-only SDK and no host tool path. Static commands can run after the SDK is removed.

The SDK uses compiler drivers because libtool discarded the static link flag when building jq. The [publication check](../src/plan/native/check-static) uses the SDK’s readelf to reject installed ELF commands with an interpreter or shared library dependency. New cache keys keep earlier dynamic outputs separate. Static linking increases executable sizes. Rebuild affected commands to pick up library fixes.

The [standalone test](../scripts/check-native-sdk) exercises Configure, Cargo and Go with no host library tree and rejects a deliberately dynamic program. The [catalog test](../scripts/check-native-catalog) runs the CLI and 14 commands in a fresh root. Both passed on x86-64 Linux on December 20, 2026.

The launcher requires Linux user namespaces and procfs. We still trust build inputs. The first bootstrap can use [util-linux](../scripts/isolate) before Lithra exists. Helper scripts, external programs and optional glibc services can have additional requirements.
