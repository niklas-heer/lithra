+++
schema_version = 1
id = "01MAACWECY9H44TNAZD1VK0NPV"
title = "Build the Rust machine from TinyCC"
date = "2026-12-20"
status = "accepted"
related_to = ["01MAA866WD9BDNM0JXFPM0JVDC", "01M9YCWH0SM3W5TVAZMRRZ9YSN"]
+++
Build the [Rust machine](../docs/bootstrap.md#build-the-rust-machine-from-tinycc) from the standalone TinyCC seed. Use the musl compiler to build a temporary static Python, then cross-compile glibc. This removes the host Python, system headers and libraries from the initial setup.

Build GCC again from hex0 inside the glibc filesystem. The extra build gives the C++ tools a matching standard library and tests the compiler recipe before anyone starts a long Rust build.

Keep the machine compiler-free. Trust the static CLI, Linux kernel and project sources. Snapshot the selected project files for offline use. The caller must supply a clean checkout because the snapshot also includes untracked files in those directories.
