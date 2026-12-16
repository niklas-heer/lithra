+++
schema_version = 1
id = "01M9Y9WHP8MBNEQQB33G9B7KR9"
title = "Bootstrap the first compiler from hexadecimal source"
date = "2026-12-16"
status = "accepted"
related_to = ["01M9VFZRB1KAXXNKZX2KWZSEDC", "01M9VN5N62QDZNS4FJ0DR65RV0"]
+++

Start the [compiler bootstrap](../scripts/bootstrap) from the annotated x86 hex0 program in tcc_bootstrap_alt. This lets a builder start before either Cargo or Lithra exists. Pin the source archives, check the decoded seed and the first static TinyCC, then require native TinyCC to reproduce itself byte for byte.

Use the resulting GCC through `LITHRA_SOURCE_CC`. Include the compiler tree and the [sandbox recipe](../src/plan/forge/sandbox) in the SDK cache key. Apply the same rule to every image that uses the SDK. A missing compiler must stop the build. Keep the host path available. The new path requires x86-64 Linux with 32-bit execution support and a specific system library layout.

The assembler, linker, host libraries, kernel and build utilities remain trusted inputs. Keep the evidence for [each stage](../docs/bootstrap.md) separate. Test the development guest and the full Rust chain separately from the mrustc smoke test.
