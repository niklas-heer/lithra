+++
schema_version = 1
id = "01MAA1BNG4N5G2P4QEZMXAE7A3"
title = "Isolate native builds from host toolchains"
date = "2026-12-20"
status = "accepted"
related_to = ["01M9T4ZZS7PS8PF49X8ENN3QHQ", "01M9ZT5Z1CZ8TP0KJYNCTD4C9B"]
+++
Build native packages in a read-only [Linux filesystem](../scripts/native-sdk) with Lithra’s source-built compilers. A developer can reuse the same tools and registry sources on another x86-64 Linux machine.

The [builder](../src/plan/native/sdk.rs) starts each command with an empty environment and no network. The SDK digest contributes to store keys and receipts. Missing tools stop a build. Setting `LITHRA_HOST_TOOLS=1` explicitly selects the older host builder and its separate cache entries.

This adds a one-time SDK build and requires Bubblewrap and Linux user namespaces. It leaves project tasks and installed tools free to use the host environment.
