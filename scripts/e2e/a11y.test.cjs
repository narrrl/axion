// Accessibility smoke test: on each main view, in both themes, every
// button, link and form control has an accessible name, images have alt
// text, and keyboard focus moves into and back out of a dialog.
const { test } = require("node:test");
const assert = require("node:assert/strict");
const { execFileSync } = require("node:child_process");
const { start } = require("./harness.cjs");

/// Controls without a name, described for the failure message.
function unnamed(page) {
  return page.evaluate(() => {
    const visible = element => element.getClientRects().length && getComputedStyle(element).visibility !== "hidden";
    const name = element => {
      const labelled = element.getAttribute("aria-labelledby");
      const text = (element.getAttribute("aria-label")
        ?? (labelled && labelled.split(" ").map(id => document.getElementById(id)?.textContent ?? "").join(" "))
        ?? "") || [...(element.labels ?? [])].map(label => label.textContent).join(" ")
        || element.title || element.placeholder || element.textContent || element.alt || element.value || "";
      return text.trim();
    };
    const missing = [];
    for (const element of document.querySelectorAll("button, a[href], input:not([type=hidden]), select, textarea, [role=button], [role=checkbox], [role=menuitem]")) {
      if (!visible(element)) continue;
      if (element.type === "file") continue;
      if (!name(element)) missing.push(element.outerHTML.slice(0, 120));
    }
    for (const image of document.querySelectorAll("img")) {
      if (visible(image) && !image.hasAttribute("alt")) missing.push(image.outerHTML.slice(0, 120));
    }
    return missing;
  });
}

test("Main views are named and keyboard reachable in Chromium", { timeout: 300_000 }, async t => {
  const instance = await start(t, "a11y");
  execFileSync("target/debug/examples/seed", [`http://${instance.address}/`, "alice"], { input: instance.password + "\n" });
  const page = await instance.signIn("alice");
  const views = ["#/files", "#/shared", "#/shared/by-me", "#/photos", "#/photos/albums", "#/computers", "#/recent", "#/trash", "#/settings"];
  for (const scheme of ["light", "dark"]) {
    await page.emulateMedia({ colorScheme: scheme });
    for (const view of views) {
      await page.evaluate(hash => { location.hash = hash; }, view);
      await page.waitForFunction(() => !document.querySelector("#main .loading-state"));
      await page.waitForTimeout(150);
      assert.deepEqual(await unnamed(page), [], `${scheme} ${view}`);
    }
  }

  // Dialogs take focus, keep Tab inside, and give it back on Escape.
  await page.evaluate(() => { location.hash = "#/files"; });
  await page.waitForFunction(() => !document.querySelector("#main .loading-state"));
  const opener = page.locator("#new-button");
  await opener.focus();
  await page.keyboard.press("Enter");
  await page.keyboard.press("ArrowDown");
  await page.getByRole("menuitem", { name: "New folder" }).press("Enter");
  await page.locator("dialog[open]").waitFor();
  for (let i = 0; i < 8; i++) {
    await page.keyboard.press("Tab");
    assert.ok(await page.evaluate(() => Boolean(document.activeElement?.closest("dialog[open]"))), "focus stays in the dialog");
  }
  assert.deepEqual(await unnamed(page), []);
  await page.keyboard.press("Escape");
  await page.locator("dialog[open]").waitFor({ state: "detached" });
  await page.waitForFunction(() => document.activeElement?.id === "new-button");

  assert.deepEqual(instance.errors, []);
});
