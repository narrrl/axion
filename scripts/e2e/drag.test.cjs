// Dragging a row onto a folder moves it, without the "Drop to upload"
// overlay that files from the desktop show.
const { test } = require("node:test");
const assert = require("node:assert/strict");
const { start } = require("./harness.cjs");

test("Rows dragged onto a folder move there in Chromium", { timeout: 180_000 }, async t => {
  const instance = await start(t, "drag");
  const page = await instance.signIn("alice");
  for (const name of ["Target", "Moved"]) {
    await page.locator("#new-button").click();
    await page.getByRole("menuitem", { name: "New folder" }).click();
    await page.getByRole("textbox", { name: "Name", exact: true }).fill(name);
    await page.getByRole("button", { name: "Create" }).click();
    await page.getByText(name, { exact: true }).waitFor();
  }
  const moved = page.locator("#main tr", { hasText: "Moved" });
  const target = page.locator("#main tr", { hasText: "Target" });
  await moved.hover();
  await page.mouse.down();
  const box = await target.boundingBox();
  await page.mouse.move(box.x + box.width / 2, box.y + box.height / 2, { steps: 8 });
  await page.mouse.move(box.x + box.width / 2 + 4, box.y + box.height / 2, { steps: 2 });
  await target.and(page.locator(".drop-target")).waitFor();
  assert.equal(await page.locator("#drop-overlay").isHidden(), true, "no upload overlay for a move");
  await page.mouse.up();
  await moved.waitFor({ state: "detached" });
  await target.dblclick();
  await page.locator("#page-title").getByText("Target").waitFor();
  await page.getByText("Moved", { exact: true }).waitFor();
  assert.deepEqual(instance.errors, []);
});
