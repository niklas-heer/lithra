const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const { chromium, webkit } = require("playwright");

const origin = "https://lithra.nheer.io";
const live = process.argv.includes("--live");
const policy = fs.readFileSync(path.join(__dirname, "public/_headers"), "utf8")
  .match(/Content-Security-Policy: (.*)/)[1];
const errors = [];

async function open(browser, options, mode) {
  const page = await browser.newPage({ reducedMotion: "reduce", ...options });
  page.setDefaultTimeout(5000);
  page.on("pageerror", (e) => errors.push(e.message));
  page.on("request", (r) => {
    const url = new URL(r.url());
    if (url.origin !== origin || url.pathname.startsWith("/_events/")) errors.push(url.pathname);
  });
  if (live) {
    await page.route("**/_events/**", route => route.abort());
  } else {
    // All non-static requests are errors, including any real counter calls.
    await page.route("**/*", (route) => {
      const url = new URL(route.request().url());
      if (url.origin !== origin || url.pathname.startsWith("/_events/")) return route.abort();
      const file = path.join(__dirname, "dist", url.pathname === "/" ? "index.html" : url.pathname);
      return route.fulfill({ path: file, headers: { "content-security-policy": policy } });
    });
  }
  if (mode) await page.addInitScript((mode) => {
    Object.defineProperties(navigator, {
      webdriver: { value: mode === "automated" },
      doNotTrack: { value: mode === "dnt" ? "1" : "0" },
      globalPrivacyControl: { value: mode === "gpc" },
    });
    if (mode === "hidden") Object.defineProperty(document, "visibilityState", { value: "hidden", configurable: true });
    window.sent = [];
    window.fetch = (url, init) => {
      window.sent.push([url, init]);
      return Promise.reject(Error("Offline"));
    };
    document.addEventListener("click", (e) => { if (e.target.closest("a")) e.preventDefault(); });
  }, mode);
  const response = await page.goto(origin + "/#demo");
  assert.equal(response.status(), 200);
  assert.equal(response.headers()["content-security-policy"], policy);
  if (live) {
    assert.equal(response.headers()["referrer-policy"], "no-referrer");
    assert.equal(response.headers()["x-frame-options"], undefined);
    assert.equal(response.headers()["set-cookie"], undefined);
  }
  await page.waitForSelector("#pin:not(:empty)");
  return page;
}

async function accessibility(page) {
  await page.evaluate(fs.readFileSync(require.resolve("axe-core/axe.min.js"), "utf8"));
  const issues = await page.evaluate(async () =>
    (await window.axe.run()).violations.map((v) => [v.id, v.nodes.map((n) => n.target)]));
  assert.deepEqual(issues, []);
}

async function privacy(browser) {
  for (const mode of ["normal", "automated", "dnt", "gpc", "hidden"]) {
    const page = await open(browser, {}, mode);
    if (mode === "hidden") {
      assert.deepEqual(await page.evaluate(() => window.sent), []);
      await page.evaluate(() => {
        delete document.visibilityState;
        document.dispatchEvent(new Event("visibilitychange"));
      });
    }
    await page.evaluate(() => Object.defineProperty(navigator, "clipboard",
      { value: { writeText: async (value) => { window.copiedCommand = value; } } }));
    const enabled = ["normal", "hidden"].includes(mode);
    await page.evaluate(() => { navigator.clipboard.writeText = async () => { throw Error("blocked"); }; });
    await page.click("#copy");
    assert.equal(await page.evaluate(() => getSelection().toString()), await page.textContent("#source"));
    assert.deepEqual(await page.evaluate(() => window.sent.map(([url]) => url)),
      enabled ? ["/_events/view"] : []);
    await page.evaluate(() => { navigator.clipboard.writeText = async value => { window.copiedCommand = value; }; });
    for (let pass = 0; pass < 2; pass++) {
      await page.click("#next");
      await page.fill("#setting", "private text");
      await page.click(".entry button");
      await page.click("#typo");
      await page.click("[data-pin=tinycc]");
      await page.click(".steps button:last-child");
      await page.click("#flip");
      await page.click("#next");
      await page.click("#copy");
      assert.equal(await page.evaluate(() => window.copiedCommand), await page.textContent("#source"));
      await page.locator("[data-event=docs]").first().click();
      await page.click("[data-event=github]");
    }
    const expected = enabled ? ["view", "step", "explore", "compare", "install", "docs", "github"] : [];
    assert.deepEqual(await page.evaluate(() => window.sent), expected.map((name) => ["/_events/" + name, {
      method: "POST", headers: { "X-Site-Event": "1" }, keepalive: true,
      credentials: "omit", referrerPolicy: "no-referrer", redirect: "error",
    }]));
    await page.close();
  }
}

async function desktop(browser) {
  const page = await open(browser, { viewport: { width: 1440, height: 980 } });
  assert.equal(await page.locator("link[rel=canonical]").getAttribute("href"), origin + "/");
  for (const href of ["https://nheer.io/?v=1", "https://github.com/niklas-heer/lithra",
    "https://github.com/niklas-heer/lithra/blob/main/src/recipes/forge.mr",
    "https://github.com/niklas-heer/lithra#build-and-boot-the-source-system"])
    assert.ok(await page.locator('a[href="' + href + '"]').count(), href);
  assert.equal(await page.innerText("#title"), "Pack Ember");
  assert.equal(await page.locator("#examples article a").count(), 3);
  assert.match(await page.innerText("#proof h2"), /13,419 identical files/);
  assert.deepEqual(await page.locator("#proof dd").allTextContents(), ["10,716", "1,979", "724", "0"]);
  for (const href of await page.locator('a[href^="#"]').evaluateAll(links => links.map(a => a.hash)))
    assert.equal(await page.locator(href).count(), 1, href);
  assert.equal(await page.innerText("#source"), "lithra pack -o ember\n./ember demo -o nova");
  await accessibility(page);
  await page.focus("#next");
  for (const title of ["Ember builds Nova", "Nova rebuilds Ember", "Did every byte survive?"]) {
    await page.keyboard.press("Enter");
    assert.equal(await page.innerText("#title"), title);
  }
  assert.match(await page.innerText("#result"), /^All \d+ bytes match$/);
  assert.equal(await page.isDisabled("#prev"), true);
  await page.keyboard.press("Tab");
  await page.keyboard.press("Space");
  assert.match(await page.innerText("#range"), /^9–16/);
  await page.keyboard.press("Tab");
  await page.keyboard.press("Enter");
  assert.equal(await page.innerText("#result"), "Byte 1 differs");
  assert.deepEqual(await page.locator("mark").allTextContents(), ["65", "64"]);
  for (const name of ["ember", "nova"]) {
    const details = page.locator("details").filter({ hasText: name + ".mr" });
    await details.locator("summary").click();
    assert.equal(await details.locator("code").textContent(), fs.readFileSync(path.join(__dirname, "../examples/" + name + ".mr"), "utf8"));
  }
  await page.click("[data-pin=bootstrap]");
  assert.equal(await page.locator("#pick option").count(), 16);
  await page.selectOption("#pick", "libelf");
  assert.match(await page.innerText("#pin"), /^libelf /);
  await accessibility(page);
  await page.emulateMedia({ colorScheme: "dark" });
  await accessibility(page);
  for (const width of [320, 360, 390, 430, 620, 621, 768, 800, 801, 920, 1024, 1440, 1920]) {
    await page.setViewportSize({ width, height: 900 });
    for (const pin of ["tinycc", "bootstrap"]) {
      await page.click('[data-pin="' + pin + '"]');
      const overflow = await page.evaluate(() => Array.from(document.querySelectorAll(
        "body, .intro, h1, header, .bench, .settings, .entry, .plan, .package, .terminal, .prompt, #diff, #problem, #tools, #tools li, .facts, .scenarios, .evidence, .tally, .rim, #demo, .scene, .controls, .steps, .step, .compare, .hex, .tree, .detail, .commands, pre, footer"
      )).filter((el) => el.scrollWidth > el.clientWidth + 1).map((el) => el.id || el.className || el.nodeName));
      assert.deepEqual(overflow, [], width + " " + pin + " " + overflow);
    }
  }
  await page.click("#next");
  assert.equal(await page.isVisible(".compare"), false);
  await page.click(".steps button:last-child");
  assert.equal(await page.locator("mark").count(), 0);
  assert.deepEqual(await page.context().cookies(), []);
  if (live) {
    assert.equal((await page.request.get(origin + "/unknown-page/")).status(), 404);
    const res = await page.request.post(origin + "/_events/view", {
      headers: { Origin: origin, "Sec-Fetch-Site": "same-origin", "X-Site-Event": "1", DNT: "1" },
    });
    assert.equal(res.status(), 204);
  }
  await page.close();
}

async function playground(browser) {
  const page = await open(browser, { viewport: { width: 1100, height: 900 } });
  const { diffs } = JSON.parse(fs.readFileSync(path.join(__dirname, "playground.json"), "utf8"));
  const shows = async (line, state) => {
    assert.equal(await page.textContent("#diff-command"), line);
    assert.equal((await page.textContent("#diff")).trimEnd(), diffs[line].output);
    if (state) assert.deepEqual(await page.locator(".package").evaluateAll(nodes => Object.fromEntries(
      nodes.filter(n => n.dataset.state !== "same").map(n => [n.querySelector("b").textContent, n.dataset.state]))), state);
  };
  const regex = "lithra diff toolbox --set jq.regex=false";
  await shows(regex, { jq: "changed", oniguruma: "removed" });
  assert.match(await page.innerText("#tools"), /compiled without ONIGURUMA/);
  await page.click("#typo");
  await shows("lithra diff toolbox --set jq.regx=false", { jq: "changed", oniguruma: "removed" });
  await accessibility(page);
  await page.click("#problem button");
  await shows(regex);
  assert.equal(await page.textContent("#problem"), "");
  await page.click("#reset");
  await shows("lithra diff toolbox", {});
  assert.doesNotMatch(await page.innerText("#tools"), /compiled without/);

  // Keyboard only: turn off JSON, then ask for an option of the missing tool.
  await page.focus("[data-option='toolbox.json']");
  await page.keyboard.press("Space");
  await shows("lithra diff toolbox --set toolbox.json=false", { jq: "removed", oniguruma: "removed" });
  assert.equal(await page.isDisabled("[data-option='jq.regex']"), true);
  assert.equal(await page.locator("#tools .missing h4").innerText(), "jq");
  await page.focus("#setting");
  await page.keyboard.type("jq.regex=false");
  await page.keyboard.press("Enter");
  await shows("lithra diff toolbox --set toolbox.json=false --set jq.regex=false");
  await page.click("#problem button");
  await shows(regex, { jq: "changed", oniguruma: "removed" });

  await page.fill("#setting", "<img src=x>");
  await page.keyboard.press("Enter");
  assert.equal(await page.textContent("#diff-command"), "lithra diff toolbox --set '<img src=x>'");
  assert.match(await page.innerText("#diff"), /no saved output/);
  assert.equal(await page.locator("#playground img").count(), 0);
  assert.equal(await page.locator("#problem button").count(), 0);
  assert.equal(await page.textContent("#project"),
    "mkdir try-lithra\ncd try-lithra\nlithra init\nlithra dev --plan");
  for (const name of ["toolbox", "jq", "ripgrep"])
    assert.equal(await page.locator("#playground details").filter({ hasText: "Read " + name + ".mr" }).locator("code").textContent(),
      fs.readFileSync(path.join(__dirname, "../src/recipes/" + name + ".mr"), "utf8"));
  await page.close();

  const plain = await browser.newContext({ javaScriptEnabled: false });
  const still = await plain.newPage();
  await still.setContent(fs.readFileSync(path.join(__dirname, "dist/index.html"), "utf8"));
  assert.equal(await still.textContent("#diff"), diffs[regex].output);
  await plain.close();
}

async function touch(browser) {
  const page = await open(browser, { viewport: { width: 390, height: 844 }, isMobile: true, hasTouch: true });
  await page.tap("#typo");
  assert.match(await page.innerText("#diff"), /did you mean `regex`/);
  await page.tap("#problem button");
  assert.match(await page.innerText("#summary"), /^Removes oniguruma/);
  for (let i = 0; i < 3; i++) await page.tap("#next");
  assert.equal(await page.innerText("#verdict"), "Lithra would save Nova.");
  await page.tap("#more");
  await page.tap("#prev");
  await page.tap("#flip");
  assert.equal(await page.innerText("#result"), "Byte 1 differs");
  await page.tap("#flip");
  assert.match(await page.innerText("#result"), /^All \d+ bytes match$/);
  await page.tap("[data-pin=busybox]");
  assert.match(await page.innerText("#pin"), /^busybox /);
  await page.reload();
  await page.waitForSelector("#pin:not(:empty)");
  assert.equal(await page.innerText("#title"), "Pack Ember");
  await page.close();
}

(async () => {
  for (const engine of [chromium, webkit]) {
    const browser = await engine.launch();
    try {
      if (engine === chromium) {
        await desktop(browser);
        await playground(browser);
        if (!live) await privacy(browser);
      }
      await touch(browser);
    } finally { await browser.close(); }
    assert.deepEqual(errors, []);
    console.log(engine.name(), live ? "live" : "local", "passed");
  }
})().catch((e) => { console.error(e); process.exitCode = 1; });
