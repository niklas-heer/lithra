import { compare, pack } from "./demo.js";
import { machines, pins, playground } from "./data.js";
import { change, command, effects, read, settings, tree } from "./playground.js";

const one = selector => document.querySelector(selector);
const sent = new Set();

function count(action) {
  if (location.origin !== "https://lithra.nheer.io" ||
      document.visibilityState !== "visible" || navigator.doNotTrack === "1" ||
      navigator.globalPrivacyControl || navigator.webdriver || sent.has(action)) return;
  sent.add(action);
  fetch("/_events/" + action, {
    method: "POST", headers: { "X-Site-Event": "1" }, keepalive: true,
    credentials: "omit", referrerPolicy: "no-referrer", redirect: "error",
  }).catch(() => {});
}

const make = (tag, text, className) => {
  const element = document.createElement(tag);
  if (text) element.textContent = text;
  if (className) element.className = className;
  return element;
};
const { diffs, trees, tools } = playground;
const everything = tree(trees[command([])]);
const switches = document.querySelectorAll("[data-option]");
const words = { same: "Same", changed: "Changed", removed: "Removed" };
let off = new Set(["jq.regex"]);

function showOutput(line) {
  one("#diff-command").textContent = line;
  one("#diff").replaceChildren(...diffs[line].output.split("\n").map(text =>
    make("span", text + "\n", { "-": "gone", "~": "edited" }[text[0]])));
  one("#diff").classList.toggle("failed", diffs[line].status !== 0);
  one("#diff-status").textContent = "";
}

const list = names => new Intl.ListFormat("en").format(names);
function preview() {
  const line = command(settings(off));
  const { removed, changed } = effects(diffs[line].output);
  const state = name => removed.includes(name) ? "removed" : changed.includes(name) ? "changed" : "same";
  showOutput(line);
  one("#problem").replaceChildren();
  for (const input of switches) {
    const [owner] = input.dataset.option.split(".");
    input.disabled = removed.includes(owner);
    input.checked = !input.disabled && !off.has(input.dataset.option);
  }

  one("#root").dataset.state = state("toolbox");
  const rows = [];
  for (const { name, version, depth } of everything) {
    const node = make("div", "", "package");
    node.dataset.state = state(name);
    node.append(make("b", name), make("span", version), make("em", words[state(name)]));
    if (depth === 1) rows.push(make("li"));
    rows.at(-1).append(node);
  }
  one("#packages").replaceChildren(...rows);
  const kept = everything.map(({ name }) => name).filter(name => state(name) === "same");
  one("#summary").textContent = changed.length + removed.length === 0 ? "Nothing changes with these settings." : [
    removed.length && "Removes " + list(removed) + ".",
    changed.length && "Changes " + list(changed) + ".",
    kept.length && list(kept) + (kept.length === 1 ? " stays" : " stay") + " the same.",
  ].filter(Boolean).join(" ");

  const present = new Set(tree(trees[line]).map(({ name }) => name));
  one("#tools").replaceChildren(...tools.map(tool => {
    const card = make("li");
    const included = present.has(tool.name);
    card.classList.toggle("missing", !included);
    card.append(make("h4", tool.binary), make("p", included ? tool.about : "Not included"));
    if (included && tool.command) {
      const works = !off.has(tool.option);
      card.append(make("code", "$ " + tool.command), make("code", tool[works ? "with" : "without"], works ? "reply" : "reply error"));
    }
    return card;
  }));
}

function submit(text) {
  const { next, run, fix, parent } = read(text, off);
  count("explore");
  if (next) {
    off = next;
    preview();
    return;
  }
  // Only show CLI output that we recorded. Anything else gets a hint from the page.
  const recorded = diffs[run];
  if (recorded) showOutput(run);
  else {
    one("#diff-command").textContent = run;
    one("#diff").textContent = "This page has no saved output for that setting.";
    one("#diff").classList.remove("failed");
    one("#diff-status").textContent = "";
  }
  const advice = make("p", parent ? "That option needs its tool. Turn on " + parent + " to use it." :
    fix ? (recorded ? "Lithra stopped here." : "Did you mean " + fix + "?") + " The preview above hasn’t changed." :
      "Use one of the five settings, such as jq.regex=false. The preview above hasn’t changed.");
  one("#problem").replaceChildren(advice);
  if (fix) {
    const button = make("button", "Use " + fix);
    button.type = "button";
    button.onclick = () => {
      if (parent) off = change(off, parent, true);
      one("#setting").value = fix;
      submit(fix);
      one("#setting").focus();
    };
    one("#problem").append(button);
  }
  one(".terminal").scrollIntoView({ block: "nearest" });
}

for (const input of switches) input.onchange = () => {
  off = change(off, input.dataset.option, input.checked);
  count("explore");
  preview();
};
one(".settings").onsubmit = event => {
  event.preventDefault();
  if (one("#setting").value.trim()) submit(one("#setting").value);
};
one("#typo").onclick = () => {
  one("#setting").value = one("#typo").textContent;
  submit(one("#setting").value);
};
one("#reset").onclick = () => {
  off = new Set();
  one("#setting").value = "";
  preview();
};
preview();

const original = pack(machines, "ember");
const nova = pack(machines, "nova", original);
const rebuilt = pack(machines, "ember", nova);
const alteredByte = 0;
const pageSize = 8;
let offset = 0;

function showBytes(element, image) {
  element.replaceChildren();
  image.slice(offset, offset + pageSize).forEach((value, i) => {
    const byte = document.createElement(original[offset + i] === rebuilt[offset + i] ? "span" : "mark");
    byte.textContent = value.toString(16).padStart(2, "0");
    element.append(byte);
  });
}

function compareImages() {
  const differences = compare(original, rebuilt);
  const mismatch = differences.length > 0;
  one(".compare").classList.toggle("changed", mismatch);
  one("#result").textContent = mismatch ? "Byte 1 differs" : "All " + original.length + " bytes match";
  one("#verdict").textContent = mismatch ? "Lithra would reject this round trip." : "Lithra would save Nova.";
  one("#flip").textContent = mismatch ? "Restore bit" : "Flip one bit";
  one("#range").textContent = (offset + 1) + "–" + Math.min(offset + pageSize, original.length) + " of " + original.length;
  one("#prev").disabled = offset === 0;
  one("#more").disabled = offset + pageSize >= original.length;
  showBytes(one("#original"), original);
  showBytes(one("#rebuilt"), rebuilt);
}

one("#flip").onclick = () => {
  rebuilt[alteredByte] ^= 1;
  offset = 0;
  compareImages();
};
one("#prev").onclick = () => { offset -= pageSize; compareImages(); };
one("#more").onclick = () => { offset += pageSize; compareImages(); };

const steps = [
  [one("#title").textContent, one("#description").textContent, one("#next").textContent],
  ["Ember builds Nova", "Ember starts up, rebuilds its own C compiler and follows Nova’s recipe. Nova now has the tools to build another machine, even without a network connection.", "Rebuild Ember →"],
  ["Nova rebuilds Ember", "Nova starts in a fresh virtual machine. It tests its compiler by building a program that draws a triangle of stars. Then it follows Ember’s recipe to make a new copy of Ember.", "Compare bytes →"],
  ["Did every byte survive?", "Two machines can look and behave alike even when their files differ. Flip one bit in the rebuilt copy to see what Lithra would catch before saving Nova.", "Start over ↺"],
];
const stages = [["Packed", "Waiting"], ["First boot", "Assembled"], ["Rebuilt", "Cold boot"], ["Original", "Child"]];
let current = 0;
const buttons = document.querySelectorAll(".steps button");
function step(index) {
  if (index === current) return;
  current = index;
  [one(".ember small").textContent, one(".nova small").textContent] = stages[index];
  one(".display").dataset.phase = index;
  buttons.forEach((button, i) => {
    if (i === index) button.setAttribute("aria-current", "step");
    else button.removeAttribute("aria-current");
  });
  [one("#title").textContent, one("#description").textContent, one("#next").textContent] = steps[index];
  one(".compare").hidden = index !== 3;
  if (index === 3) {
    offset = 0;
    rebuilt[alteredByte] = original[alteredByte];
    compareImages();
  }
  count("step");
  if (index === 3) count("compare");
  const target = index === 3 ? one(".controls") : one(".case");
  target.scrollIntoView({ block: "nearest" });
}
buttons.forEach((button, index) => { button.onclick = () => step(index); });
one("#next").onclick = () => step((current + 1) % steps.length);

for (const name of ["ember", "nova"]) {
  const block = one("#" + name + "-recipe");
  block.textContent = machines[name].recipe;
  const details = block.closest("details");
  details.ontoggle = () => { if (details.open) count("explore"); };
}

const roles = {
  linux: "The kernel boots each guest and manages its memory. Nova reuses Ember’s kernel.",
  musl: "This C library supplies the runtime functions that guest programs call, including printf.",
  busybox: "One executable supplies the shell and tools such as vi and sed for editing a machine.",
  make: "GNU Make reads build instructions and runs the commands that turn source into programs.",
  tinycc: "Both guests rebuild this C compiler and its runtime, then compile their startup programs.",
};
const select = one("#pick");
for (const pin of pins.filter(pin => pin.bootstrap)) select.add(new Option(pin.name, pin.name));
const inputs = document.querySelectorAll("[data-pin]");
function inspect(name) {
  const tools = name === "bootstrap";
  const pin = pins.find(pin => pin.name === (tools ? select.value : name));
  inputs.forEach(button => button.setAttribute("aria-pressed", button.dataset.pin === name));
  one("#tool").hidden = !tools;
  one("#pin").textContent = pin.name + " " + pin.version;
  one("#role").textContent = roles[pin.name] ??
    "Forge pins this archive to build its toolchain on the host. The guests can boot without the original archive.";
  one("#sha").textContent = pin.hash;
}
for (const button of inputs) button.onclick = () => { inspect(button.dataset.pin); count("explore"); };
select.onchange = () => { inspect("bootstrap"); count("explore"); };
inspect("linux");

for (const button of document.querySelectorAll("[data-copy]")) button.onclick = async () => {
  const source = document.getElementById(button.dataset.copy);
  const status = document.getElementById(button.dataset.status);
  try {
    await navigator.clipboard.writeText(source.textContent);
    status.textContent = "Copied.";
    count("install");
  } catch {
    const range = document.createRange();
    range.selectNodeContents(source);
    getSelection().removeAllRanges();
    getSelection().addRange(range);
    status.textContent = "Use Copy on the selected text.";
  }
};
for (const link of document.querySelectorAll("[data-event]"))
  link.addEventListener("click", () => count(link.dataset.event));
document.addEventListener("visibilitychange", () => count("view"));
count("view");
