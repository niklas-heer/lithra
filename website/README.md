# Lithra website

[Step through the round trip](https://lithra.nheer.io/#demo) to see Ember build Nova and Nova rebuild Ember. Flip one bit in the reconstructed image to see why Lithra would refuse to save Nova. You can also read both recipes and explore all 21 source archives in [Forge](../src/recipes/forge.mr).

The [examples](https://lithra.nheer.io/#examples) cover checking a teammate’s build, testing a service update and teaching offline. The [two-computer comparison](https://lithra.nheer.io/#proof) describes a separate [full bootstrap experiment](../docs/bootstrap.md#compare-complete-bootstraps-across-hosts). The site build reads the file counts from its [comparison report](../tests/fixtures/boots/chain/chain.report).

## What the simulation checks

The browser compares two miniature images byte for byte. It simulates the boots and compiler rebuilds. It never runs QEMU or executes guest programs. For the full test, follow the [Linux instructions](../README.md#make-a-machine-that-can-make-another).

The [Rust test fixture](../src/machine.rs) supplies short labels for the runner, kernel, root and compiler. The site uses the complete [Ember](../examples/ember.mr) and [Nova](../examples/nova.mr) recipes. It computes a BLAKE3 digest for each fixture using the [machine format](../src/machine/image.rs). The browser reuses the four labels from the previous image and appends the new recipe, section lengths, precomputed digest and trailer. Flipping a bit changes only the rebuilt copy in memory.

## Build and test

Run these commands from the repository root with Node.js 24 or later. Playwright and axe-core are for tests only.

```sh
npm ci --prefix website
mise run site
website/node_modules/.bin/playwright install chromium webkit
mise run test-site
```

The build produces static files in `website/dist`. The tests verify each image section, check all 21 pins and change every byte in turn. Browser checks cover keyboard and touch controls, both color schemes, 13 viewport widths, accessibility, clipboard failure and the counting rules below.

## Daily totals

The browser sends an empty same-origin POST to `/_events/<action>` at most once per action per page load. The Worker forwards just the action name. No recipe, selected input, byte, clipboard text or visitor ID travels with it. Local previews, hidden pages, automated browsers, Do Not Track and Global Privacy Control skip counting.

| Action | When it counts |
| --- | --- |
| `view` | Someone views the page |
| `step` | They move to a different step |
| `explore` | They open a recipe or select a Forge input |
| `compare` | They reach the byte comparison |
| `install` | They successfully copy the local commands |
| `docs` | They follow a guide or source link |
| `github` | They follow the repository link in the header |

## Deploy and roll back

Publish the private counter Worker with the `LithraMetrics` entrypoint first. Verify the bindings and domain with a placeholder service name.

```sh
COUNTER_SERVICE=sample-counters node website/deploy.mjs --dry-run
```

Sign in to Wrangler for the account that owns the domain. Set `COUNTER_SERVICE` to the real service name in the environment. The deploy task writes the binding to the ignored `website/.wrangler/production.json`. The live check blocks browser counters and uses Do Not Track to check the event route.

```sh
mise run deploy-site
node website/browser.test.cjs --live
```

To roll back, restore the previous version of the `lithra` Worker in Cloudflare. Keep the private binding until all versions that use it have retired.
