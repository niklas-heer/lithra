+++
schema_version = 1
id = "01MAFJQ88T7NH2PA1BSBND7RC4"
title = "Link addons to the packaged Node runtime"
date = "2026-12-22"
status = "accepted"
related_to = ["01MAA2SXQPJ5BR277Y0RKHHF22"]
+++
Build locked npm dependencies inside the native SDK. The project archive pins the lockfile. Lithra verifies registry tarballs before running npm offline. Skip lifecycle scripts and use the packaged node-gyp for projects with binding.gyp. Authors must trust gyp actions.

The [static Node executable](2026-12-20_155824502_run-builds-in-linux-namespaces-and-link-native-commands-statically.md) lacks a dynamic export table. The [addon builder](../src/plan/native/npm.cjs) resolves Node-API and libuv functions at their addresses in that executable. Keep the runtime and addon together. Rebuilding Node can change those addresses. Reject addons that require shared libraries.

The [catalog check](../scripts/check-native-projects) builds a locked C++ addon and runs its JavaScript command without host tools or libraries. Both install hooks would fail if npm ran them.
