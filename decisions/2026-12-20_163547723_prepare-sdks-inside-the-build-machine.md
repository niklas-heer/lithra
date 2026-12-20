+++
schema_version = 1
id = "01MAA4YCCBYBVW5A8SZHWBGY6W"
title = "Prepare SDKs inside the build machine"
date = "2026-12-20"
status = "accepted"
related_to = ["01MAA1BNG4N5G2P4QEZMXAE7A3", "01MAA2SXQPJ5BR277Y0RKHHF22"]
+++
Embed [SDK preparation](../src/plan/native/prepare.rs) in the static Lithra CLI. Use the saved build machine’s utilities and libraries in private Linux namespaces.

Previously the setup script needed Bash, Python, curl and file utilities on every host. The machine already contains the shell, Python and file utilities. Reusing its Python also keeps the Cargo and Go archive checks in one place.

Lithra handles HTTPS downloads. Only verified inputs reach the cache. With a complete cache, setup can run offline against read-only inputs. The CLI publishes the finished SDK under a new name after hashing it.

This extends the [static build decision](2026-12-20_155824502_run-builds-in-linux-namespaces-and-link-native-commands-statically.md). A new build still needs a trusted machine and compiler tree. Changing the embedded recipes requires rebuilding the CLI.
