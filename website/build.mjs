import { cpSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { blake3 } from "@noble/hashes/blake3.js";
import { body } from "./public/demo.js";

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
rmSync(path("dist"), { recursive: true, force: true });
cpSync(path("public"), path("dist"), { recursive: true });
writeFileSync(path("dist/data.js"),
  "export const machines = " + JSON.stringify(machines) + ";\nexport const pins = " + JSON.stringify(pins) + ";\n");
writeFileSync(path("dist/index.html"), read("website/public/index.html").replaceAll("{{version}}", version));
console.log("Built Lithra " + version + " in website/dist");
