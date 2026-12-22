// Record what the Lithra CLI prints for every playground setting and a set of likely typos.
//   node website/capture.mjs [path/to/lithra]           writes playground.json
//   node website/capture.mjs [path/to/lithra] --check   compares without writing
import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { command, options } from "./public/playground.js";

const at = name => fileURLToPath(new URL(name, import.meta.url));
export const recipes = ["toolbox", "fd", "ripgrep", "pcre2", "jq", "oniguruma", "bat", "fzf"];
export const digests = () => Object.fromEntries(recipes.map(name =>
  [name, createHash("sha256").update(readFileSync(at("../src/recipes/" + name + ".mr"))).digest("hex")]));

function subsets(items) {
  return items.reduce((sets, item) => sets.concat(sets.map(set => [...set, item])), [[]]);
}

// Drop, double or swap a letter.
function typos(word) {
  const words = new Set();
  for (let i = 0; i < word.length; i++) {
    words.add(word.slice(0, i) + word.slice(i + 1));
    words.add(word.slice(0, i + 1) + word.slice(i));
    if (i) words.add(word.slice(0, i - 1) + word[i] + word[i - 1] + word.slice(i + 1));
  }
  words.delete(word);
  return [...words].filter(Boolean);
}

export function capture(cli) {
  const run = args => {
    const { status, stdout, stderr, error } = spawnSync(cli, [...args, "--recipes", at("../src/recipes")], { encoding: "utf8" });
    if (error) throw error;
    return { status, output: (stdout + stderr).trimEnd() };
  };
  const diffs = {};
  const record = settings => {
    diffs[command(settings)] ??= run(["diff", "toolbox", ...settings.flatMap(setting => ["--set", setting])]);
  };
  const trees = {};
  const names = options.map(option => option.name);
  for (const off of subsets(names)) {
    const settings = off.map(name => name + "=false");
    record(settings);
    if (diffs[command(settings)].status === 0)
      trees[command(settings)] = run(["plan", "toolbox", "--tree", ...settings.flatMap(setting => ["--set", setting])]).output;
  }
  for (const { name, parent } of options) {
    record([name + "=true"]);
    if (parent) record([parent + "=false", name + "=true"]);
    for (const value of ["no", "off", "False", "0", '"false"']) record([name + "=" + value]);
    const [owner, field] = name.split(".");
    for (const word of typos(field)) record([owner + "." + word + "=false"]);
    for (const word of typos(owner)) record([word + "." + field + "=false"]);
  }
  record(["rg.pcre2=false"]);
  const version = spawnSync(cli, ["--version"], { encoding: "utf8" }).stdout.trim().replace("lithra ", "");
  // The example project in the Nix section. Planning must not create a store.
  const folder = mkdtempSync(join(tmpdir(), "lithra-site-"));
  const start = args => {
    const result = spawnSync(cli, args, { cwd: folder, encoding: "utf8" });
    if (result.status !== 0) throw Error(result.stderr || "Project preview failed");
    return result.stdout.trimEnd();
  };
  start(["init"]);
  const project = start(["dev", "--plan"]);
  const files = readdirSync(folder);
  rmSync(folder, { recursive: true });
  if (files.join() !== "dev.mr") throw Error("The project preview wrote " + files);
  return { version, recipes: digests(), project, diffs, trees };
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  const args = process.argv.slice(2);
  const cli = args.find(arg => arg !== "--check") ?? at("../target/release/lithra");
  const text = JSON.stringify(capture(cli), null, 1) + "\n";
  if (!args.includes("--check")) writeFileSync(at("playground.json"), text);
  else if (readFileSync(at("playground.json"), "utf8") !== text)
    throw Error("The CLI output changed. Run node website/capture.mjs and review the diff");
  console.log(args.includes("--check") ? "Recorded output matches the CLI" : "Recorded website/playground.json");
}
