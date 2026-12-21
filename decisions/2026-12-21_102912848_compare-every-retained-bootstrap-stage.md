+++
schema_version = 1
id = "01MAC2BW0GYGWT8YMMDNYNK5YT"
title = "Compare every retained bootstrap stage"
date = "2026-12-21"
status = "accepted"
related_to = ["01MAACWECY9H44TNAZD1VK0NPV", "01M9YCWH0SM3W5TVAZMRRZ9YSN"]
+++
For a [full cross-host bootstrap](../docs/bootstrap.md#compare-complete-bootstraps-across-hosts), start each machine from hex0. Keep the builder, installed tools and every Rust release until both runs finish. [Compare](../scripts/compare-chains) the files directly, including permissions and symlink targets.

A matching final compiler can hide earlier differences. The GCC archive order once varied between filesystems even though the packed machines matched.

Keep compiler symbols intact. Disable link-time optimization in each release built by `x.py` because ThinLTO previously changed local symbol names in the Rust driver. This can affect compiler performance. Downstream Cargo profiles stay unchanged.

Retaining the toolchains costs several gigabytes per host. A checkpoint build remains useful for testing one release, but it establishes reproducibility only from that checkpoint.
