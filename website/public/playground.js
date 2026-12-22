// Pure helpers for the configuration playground. All CLI output comes from playground.json.
export const options = [
  { name: "toolbox.search" },
  { name: "toolbox.json" },
  { name: "toolbox.interactive" },
  { name: "ripgrep.pcre2", parent: "toolbox.search" },
  { name: "jq.regex", parent: "toolbox.json" },
];
const find = name => options.find(option => option.name === name);

const quote = text => /^[\w.=-]+$/.test(text) ? text : "'" + text.replaceAll("'", "'\\''") + "'";
export const command = settings =>
  ["lithra diff toolbox", ...settings.map(setting => "--set " + quote(setting))].join(" ");

// An option disappears along with the tool it belongs to.
export const settings = off => options
  .filter(({ name, parent }) => off.has(name) && !off.has(parent)).map(({ name }) => name + "=false");

export function change(off, name, on) {
  const next = new Set(off);
  if (on) next.delete(name);
  else next.add(name);
  return next;
}

export const tree = text => text.split("\n").slice(1).map(line => {
  const [, indent, name, version] = line.match(/^([│├└─\s]+)(\S+) (\S+)/);
  return { name, version, depth: indent.length / 4 };
});

export function effects(output) {
  const removed = [];
  const changed = [];
  for (const line of output.split("\n")) {
    const [, sign, name] = line.match(/^([-~]) (\S+)/) ?? [];
    if (sign === "-") removed.push(name);
    if (sign === "~") changed.push(name);
  }
  return { removed, changed };
}

// Edit distance, counting two swapped letters as one edit.
function distance(a, b) {
  const rows = Array.from({ length: a.length + 1 }, (_, i) => [i]);
  for (let j = 1; j <= b.length; j++) rows[0][j] = j;
  for (let i = 1; i <= a.length; i++) for (let j = 1; j <= b.length; j++) {
    rows[i][j] = Math.min(rows[i - 1][j] + 1, rows[i][j - 1] + 1, rows[i - 1][j - 1] + (a[i - 1] !== b[j - 1]));
    if (i > 1 && j > 1 && a[i - 1] === b[j - 2] && a[i - 2] === b[j - 1])
      rows[i][j] = Math.min(rows[i][j], rows[i - 2][j - 2] + 1);
  }
  return rows[a.length][b.length];
}

function closest(name) {
  const path = name.toLowerCase().replace(/^rg\./, "ripgrep.");
  const [best] = options.map(option => ({ name: option.name, edits: distance(path, option.name) }))
    .sort((a, b) => a.edits - b.edits);
  return best.edits <= 2 ? best.name : undefined;
}

// Returns either the next set of disabled options, or a problem and a setting that fixes it.
export function read(text, off) {
  const setting = text.trim().replace(/^--set\s+/, "").replace(/^'(.*)'$/, "$1");
  const [, name, value] = setting.match(/^([^=]*)=(.*)$/) ?? [undefined, setting, ""];
  const word = value.trim().replace(/^"(.*)"$/, "$1").toLowerCase();
  const on = ["true", "yes", "on", "1"].includes(word);
  const known = find(name);
  if (known && ["true", "false"].includes(value)) {
    if (!off.has(known.parent)) return { next: change(off, name, value === "true") };
    return { run: command([known.parent + "=false", setting]), parent: known.parent, fix: setting };
  }
  const guess = known ? name : closest(name);
  return { run: command([setting]), fix: guess && guess + "=" + on };
}
