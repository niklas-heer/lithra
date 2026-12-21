import { compare, pack } from "./demo.js";
import { machines, pins } from "./data.js";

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

one("#copy").onclick = async () => {
  const source = one("#source");
  try {
    await navigator.clipboard.writeText(source.textContent);
    one("#copy-status").textContent = "Commands copied.";
    count("install");
  } catch {
    const range = document.createRange();
    range.selectNodeContents(source);
    getSelection().removeAllRanges();
    getSelection().addRange(range);
    one("#copy-status").textContent = "Use Copy on the selected commands.";
  }
};
for (const link of document.querySelectorAll("[data-event]"))
  link.addEventListener("click", () => count(link.dataset.event));
document.addEventListener("visibilitychange", () => count("view"));
count("view");
