import { cpSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { blake3 } from "@noble/hashes/blake3.js";
import { body } from "./public/demo.js";
import { command } from "./public/playground.js";
import { digests } from "./capture.mjs";

const path = name => new URL(name, import.meta.url);
const read = name => readFileSync(path("../" + name), "utf8");
const literal = (text, pattern) => {
  const match = text.match(pattern);
  if (!match) throw Error("Check Lithra source against " + pattern);
  return match[1];
};

// Use the same small sections as child_replaces_the_recipe_without_nesting_the_parent.
const fixture = literal(read("src/machine.rs"), /const fn fixture[^]*?Image \{([^}]+)\}/);
const parts = ["runner", "kernel", "root", "compiler"].map(key =>
  literal(fixture, new RegExp(key + ': b"([^"]+)"')));
const tag = literal(read("src/machine/image.rs"), /MAGIC: .* = b"([^"]+)"/);
const machines = { parts, tag };
for (const name of ["ember", "nova"]) {
  const recipe = read("examples/" + name + ".mr");
  const digest = Array.from(blake3(body(parts, recipe)));
  machines[name] = { recipe, digest };
}

const forge = read("src/recipes/forge.mr");
const pins = [...forge.matchAll(/lithra\.Pin\(\s*name: "([^"]+)", version: "([^"]+)",\s*url: "[^"]+",\s*sha256: "([^"]+)"/g)]
  .map(([_, name, version, hash], index) => ({ name, version, hash, bootstrap: index >= 5 }));
if (pins.length !== 21 || pins[4].name !== "tinycc" || pins[5].name !== "gcc")
  throw Error("Update the Forge graph for the new inputs");
const version = literal(read("Cargo.toml"), /^version = "([^"]+)"/m);
// Keep the published counts tied to the two-host experiment.
const report = read("tests/fixtures/boots/chain/chain.report");
const machine = Number(literal(report, /  machine \((\d+) files\)$/m));
const installed = Number(literal(report, /  installed \((\d+) files\)$/m));
const releases = [...report.matchAll(/  build\/src\/toolchains\/([\d.]+) \((\d+) files\)$/gm)];
if (releases.length !== 8 || releases.at(-1)[1] !== "1.97.1")
  throw Error("Review the homepage against the new bootstrap report");
const toolchains = releases.reduce((total, match) => total + Number(match[2]), 0);
const counts = { machine, installed, toolchains, files: machine + installed + toolchains };

// The playground replays CLI output, so it has to match the recipes shown beside it.
const recorded = JSON.parse(readFileSync(path("playground.json"), "utf8"));
if (recorded.version !== version || JSON.stringify(recorded.recipes) !== JSON.stringify(digests()))
  throw Error("The recipes or version changed. Run node website/capture.mjs with a current Lithra build");
const { diffs, trees } = recorded;
const tools = JSON.parse(readFileSync(path("tools.json"), "utf8"));
const escape = text => text.replace(/[&<>"]/g, char => "&#" + char.charCodeAt(0) + ";");
const start = command(["jq.regex=false"]);
const jq = read("src/recipes/jq.mr");
Object.assign(counts, {
  command: escape(start), diff: escape(diffs[start].output), recorded: version, project: escape(recorded.project),
  lines: jq.trimEnd().split("\n").length,
  recipes: ["toolbox", "jq", "ripgrep"].map(name => `<details>
          <summary>Read ${name}.mr</summary>
          <pre><code>${escape(read("src/recipes/" + name + ".mr"))}</code></pre>
          <a data-event="docs" href="https://github.com/niklas-heer/lithra/blob/main/src/recipes/${name}.mr">${name} source ↗</a>
        </details>`).join("\n        "),
});
const homepage = read("website/public/index.html").replaceAll("{{version}}", version)
  .replace(/{{(\w+)}}/g, (_, key) => counts[key].toLocaleString("en-US"));

rmSync(path("dist"), { recursive: true, force: true });
cpSync(path("public"), path("dist"), { recursive: true });
writeFileSync(path("dist/data.js"),
  "export const playground = " + JSON.stringify({ diffs, trees, tools }) + ";\nexport const machines = " + JSON.stringify(machines) + ";\nexport const pins = " + JSON.stringify(pins) + ";\n");
writeFileSync(path("dist/index.html"), homepage);
console.log("Built Lithra " + version + " in website/dist");
