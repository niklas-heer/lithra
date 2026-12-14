+++
schema_version = 1
id = "01M9T0N1SSVR0DZ89BSP060QX5"
title = "Plan packages with Morrow"
date = "2026-12-14"
status = "accepted"
+++
Use pure Morrow functions to select packages and direct dependencies. Rust resolves the requested recipes and passes their plan as data to a fixed Nix expression.

Morrow 1.4 checks recipe options against each author's types and evaluates without host calls. Independent modules let Lithra skip unrelated recipes. The [ripgrep recipe](../src/recipes/ripgrep.mr) uses one option to select both the PCRE2 dependency and the corresponding build flag.

The prototype delegates fetching, builds and the store to a pinned nixpkgs snapshot. This lets us verify the resulting executable early. Recipes depend on nixpkgs attribute names, override arguments and versions. Changing the pin means checking those interfaces again.

The [local store](2026-12-14_112849447_build-packages-in-a-local-store.md) replaces the Nix integration. The Morrow planning and source selection decisions still apply.
