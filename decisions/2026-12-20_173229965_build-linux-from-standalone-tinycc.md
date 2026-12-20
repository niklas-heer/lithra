+++
schema_version = 1
id = "01MAA866WD9BDNM0JXFPM0JVDC"
title = "Build Linux from standalone TinyCC"
date = "2026-12-20"
status = "accepted"
related_to = ["01MAA64H5G24ZW74696X1CVJ0Q", "01M9YCWH0SM3W5TVAZMRRZ9YSN"]
+++
Build the [first Linux machine](../docs/bootstrap.md#build-a-linux-machine-from-tinycc) with the verified TinyCC seed. TinyCC builds the first shell, Make and binutils inside an empty root. GCC 4.7 builds musl and supplies C++ for GCC 10.5, which compiles Linux.

Remove the compilers before packing the machine. Require its shell recipe to reconstruct all 234 seed files from hex0 before publication. This gives us a second way to check the standalone bootstrap.

Keep the GCC checkpoint optional. Resuming trusts that checkpoint and saves two compiler builds. The static CLI and host kernel remain trusted. The separate Rust builder still supplies glibc, Python and the other tools needed for Rust.
