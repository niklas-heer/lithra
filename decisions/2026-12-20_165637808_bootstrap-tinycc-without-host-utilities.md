+++
schema_version = 1
id = "01MAA64H5G24ZW74696X1CVJ0Q"
title = "Bootstrap TinyCC without host utilities"
date = "2026-12-20"
status = "accepted"
related_to = ["01M9Y9WHP8MBNEQQB33G9B7KR9", "01M9YCWH0SM3W5TVAZMRRZ9YSN"]
+++
Let the static CLI build [TinyCC and musl](../docs/bootstrap.md#build-tinycc-without-host-utilities) from hex0 and three pinned source archives. This gives anyone with Lithra a way to reproduce the first compiler on a Linux system without a shell, linker or C library.

The CLI runs the seed in private namespaces and builds a temporary 64-bit compiler. Its limited floating-point parser affects musl, so rebuild musl with the first complete runtime. Require TinyCC to reproduce itself and check all 234 installed files against the full bootstrap manifest.

This path trusts the static CLI and the Linux kernel. Keep the script for people starting without Lithra. The longer GCC and Rust recipes still need a build machine with its own tools.
