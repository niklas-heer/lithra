import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { existsSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import test from "node:test";
import { fileURLToPath } from "node:url";
import worker from "./worker.mjs";
const at = (path) => fileURLToPath(new URL(path, import.meta.url));

test("only fixed, empty, same-origin POSTs reach the private counters", async () => {
  const origin = "https://lithra.nheer.io";
  const calls = [];
  const limits = [];
  const env = {
    COUNTERS: { record: async (action) => calls.push(action) > 0 },
    EVENT_LIMIT: { limit: async ({ key }) => ({ success: limits.push(key) > 0 }) },
  };
  const send = async (action, headers = {}, options = {}) =>
    (
      await worker.fetch(
        new Request((options.origin ?? origin) + "/_events/" + action, {
          method: "POST",
          headers: { Origin: origin, "Sec-Fetch-Site": "same-origin", "X-Site-Event": "1", ...headers },
          ...options,
        }),
        env,
      )
    ).status;
  for (const headers of [
    { DNT: "1" },
    { "Sec-GPC": "1" },
    { Origin: "https://example.org" },
    { "Sec-Fetch-Site": "same-site" },
    { "User-Agent": "HeadlessChrome" },
    { "User-Agent": "Googlebot/2.1" },
    { "X-Site-Event": "0" },
  ])
    assert.equal(await send("view", headers), 204);
  assert.equal(await send("step", {}, { body: "private text" }), 204);
  assert.equal(await send("view", {}, { origin: "https://lithra.example.workers.dev" }), 204);
  assert.equal(await send("view?task=test"), 404);
  for (const action of ["other", "edit/1", "", "constructor"]) assert.equal(await send(action), 404);
  assert.equal(await send("view", {}, { method: "GET" }), 405);
  assert.deepEqual([calls, limits], [[], []]);
  const actions = ["view", "step", "explore", "compare", "docs", "install", "github"];
  for (const action of actions) assert.equal(await send(action), 204);
  assert.deepEqual([calls, limits], [actions, actions]);
  env.EVENT_LIMIT.limit = async () => ({ success: false });
  assert.equal(await send("view"), 204);
  assert.deepEqual(calls, actions);
  env.EVENT_LIMIT.limit = async () => {
    throw Error("unavailable");
  };
  assert.equal(await send("view"), 503);
});

test("the production configuration needs a Worker name and keeps it out of Git", () => {
  const file = at(".wrangler/production.json");
  const kept = existsSync(file) ? readFileSync(file) : null;
  const configure = (name) => spawnSync(process.execPath, [at("config.mjs")], { env: { ...process.env, COUNTER_SERVICE: name } }).status;
  try {
    assert.notEqual(configure(""), 0);
    assert.notEqual(configure("https://example.org"), 0);
    assert.equal(configure("example-counters"), 0);
    const config = JSON.parse(readFileSync(file, "utf8"));
    assert.deepEqual(config.services, [{ binding: "COUNTERS", service: "example-counters", entrypoint: "LithraMetrics" }]);
    assert.equal(config.name, "lithra");
    assert.equal(config.main, "../worker.mjs");
    assert.equal(config.assets.directory, "../dist");
    assert.deepEqual(config.ratelimits, [{ name: "EVENT_LIMIT", namespace_id: "16122091", simple: { limit: 120, period: 60 } }]);
    assert.deepEqual([config.workers_dev, config.preview_urls], [false, false]);
    assert.deepEqual(config.routes, [{ pattern: "lithra.nheer.io", custom_domain: true }]);
    assert.equal(spawnSync("git", ["check-ignore", "-q", file], { cwd: at("..") }).status, 0);
  } finally {
    if (kept) writeFileSync(file, kept, { mode: 0o600 });
    else rmSync(file, { force: true });
  }
});

import { blake3 } from "@noble/hashes/blake3.js";
import { machines, pins } from "./dist/data.js";
import { pack, compare } from "./public/demo.js";

test("the test images match the Rust fixtures and their BLAKE3 trailers", () => {
  const parent = pack(machines, "ember");
  const child = pack(machines, "nova", parent);
  const restored = pack(machines, "ember", child);
  for (const [name, image] of [["ember", parent], ["nova", child], ["ember", restored]]) {
    const source = readFileSync(at("../examples/" + name + ".mr"));
    const bytes = Buffer.from(image);
    assert.equal(bytes.subarray(0, 16).toString(), "elfkernelroottcc");
    assert.deepEqual(bytes.subarray(16, -64), source);
    assert.deepEqual([64, 60, 56, 52].map(n => bytes.readUInt32LE(bytes.length - n)), [6, 4, 3, source.length]);
    assert.deepEqual(bytes.subarray(-48, -16), Buffer.from(blake3(bytes.subarray(0, -48))));
    assert.equal(bytes.subarray(-16).toString(), "LITHRA_MACHINE_1");
  }
  assert.notDeepEqual(parent, child);
  assert.deepEqual(parent, restored);
  assert.deepEqual(compare(parent, restored), []);
  for (const offset of parent.keys()) {
    restored[offset] ^= 1;
    assert.deepEqual(compare(parent, restored), [offset]);
    restored[offset] ^= 1;
  }
  assert.deepEqual(compare(parent, restored.slice(0, -1)), [parent.length - 1]);
});

test("all 21 pinned source hashes come from the Forge recipe", () => {
  const forge = readFileSync(at("../src/recipes/forge.mr"), "utf8");
  assert.equal(pins.length, 21);
  assert.equal(pins.filter(pin => pin.bootstrap).length, 16);
  assert.deepEqual(pins.filter(pin => !pin.bootstrap).map(pin => pin.name), ["linux", "musl", "busybox", "make", "tinycc"]);
  assert.deepEqual(pins.map(pin => pin.hash), [...forge.matchAll(/sha256: "([^"]+)"/g)].map(m => m[1]));
  for (const pin of pins) assert.equal(Buffer.from(pin.hash.slice(7), "base64").length, 32);
});
