// Photos and Computers: the seed example uploads photos and a synced
// computer folder through the SDK, as the phone and desktop apps would;
// the web app shows the timeline, favourites, the lightbox, and the
// computer's files.
const { test } = require("node:test");
const assert = require("node:assert/strict");
const { execFileSync } = require("node:child_process");
const { start } = require("./harness.cjs");

test("Photos and Computers in Chromium", { timeout: 240_000 }, async t => {
  const instance = await start(t, "photos");
  execFileSync("target/debug/examples/seed", [`http://${instance.address}/`, "alice"], { input: instance.password + "\n" });

  const page = await instance.signIn("alice");
  await page.locator('.nav-item[data-route="photos"]').click();
  await page.locator(".photo-tile").nth(2).waitFor();
  assert.equal(await page.locator(".photo-tile").count(), 3);
  // Newest first, grouped by month.
  const months = await page.locator(".photo-group h2").allTextContents();
  assert.equal(months.length, 2);
  assert.match(months[0], /2024/);
  await page.locator(".photo-tile img").first().waitFor();
  await instance.shot(page, "timeline");

  await page.getByRole("button", { name: "Favorites", exact: true }).click();
  await page.getByRole("button", { name: "Open sunrise.bmp" }).waitFor();
  assert.equal(await page.locator(".photo-tile").count(), 1);
  await page.getByRole("button", { name: "All photos", exact: true }).click();
  await page.getByRole("button", { name: "Add harbour.bmp to favorites" }).click();
  await page.getByRole("button", { name: "Remove harbour.bmp from favorites" }).waitFor();

  // The lightbox steps through the timeline.
  await page.getByRole("button", { name: "Open harbour.bmp" }).click();
  const preview = page.locator("dialog.preview");
  await preview.locator(".preview-title").getByText("harbour.bmp").waitFor();
  await preview.locator("img").waitFor();
  await preview.getByRole("button", { name: "Next file" }).click();
  await preview.locator(".preview-title").getByText("sunrise.bmp").waitFor();
  await instance.shot(page, "lightbox");
  await preview.getByRole("button", { name: "Close preview" }).click();

  // Favourites persist on the server.
  await page.getByRole("button", { name: "Refresh", exact: true }).click();
  await page.getByRole("button", { name: "Favorites", exact: true }).click();
  await page.getByRole("button", { name: "Open harbour.bmp" }).waitFor();
  assert.equal(await page.locator(".photo-tile").count(), 2);

  await page.locator('.nav-item[data-route="computers"]').click();
  await page.getByRole("button", { name: /Studio desktop/ }).click();
  await page.locator("#page-title").getByText("Studio desktop").waitFor();
  await page.getByText("Documents", { exact: true }).dblclick();
  await page.getByText("notes.txt").waitFor();
  assert.match(page.url(), /#\/computers\//);
  await instance.shot(page, "computer");

  assert.deepEqual(instance.errors, []);
});
