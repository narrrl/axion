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

  await page.locator(".toolbar").getByRole("button", { name: "Favorites", exact: true }).click();
  // sunrise.bmp is already on screen in All photos, so wait for the
  // filtered grid itself before counting.
  await page.waitForFunction(() => document.querySelectorAll(".photo-tile").length === 1);
  await page.getByRole("button", { name: "Open sunrise.bmp" }).waitFor();
  await page.locator(".toolbar").getByRole("button", { name: "All photos", exact: true }).click();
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
  await page.locator(".toolbar").getByRole("button", { name: "Favorites", exact: true }).click();
  await page.waitForFunction(() => document.querySelectorAll(".photo-tile").length === 2);
  await page.getByRole("button", { name: "Open harbour.bmp" }).waitFor();

  // Albums: make one from a selection, add more from the picker, remove one.
  await page.locator(".toolbar").getByRole("button", { name: "All photos", exact: true }).click();
  await page.getByRole("checkbox", { name: "Select sunrise.bmp" }).click();
  await page.getByRole("checkbox", { name: "Select meadow.bmp" }).click();
  await page.getByText("2 selected").waitFor();
  await page.getByRole("button", { name: "Add to album" }).click();
  await page.getByRole("menuitem", { name: "New album…" }).click();
  await page.getByRole("textbox", { name: "Name", exact: true }).fill("Holidays");
  await page.getByRole("button", { name: "Create" }).click();
  await page.getByText("2 photos added.").waitFor();
  await page.locator(".toolbar").getByRole("button", { name: "Albums", exact: true }).click();
  await page.getByRole("button", { name: /^Holidays/ }).click();
  await page.locator("#page-title").getByText("Holidays").waitFor();
  await page.locator(".photo-tile").nth(1).waitFor();
  assert.equal(await page.locator(".photo-tile").count(), 2);
  await page.getByRole("button", { name: "Add photos" }).click();
  await page.getByRole("checkbox", { name: "harbour.bmp" }).click();
  await page.getByRole("button", { name: "Add photos" }).last().click();
  await page.getByText("1 photo added to “Holidays”.").waitFor();
  await page.locator(".photo-tile").nth(2).waitFor();
  await page.getByRole("checkbox", { name: "Select meadow.bmp" }).click();
  await page.getByRole("button", { name: "Remove from album" }).click();
  await page.getByText("1 photo removed from the album.").waitFor();
  await page.waitForFunction(() => document.querySelectorAll(".photo-tile").length === 2);
  await instance.shot(page, "album");
  await page.getByRole("button", { name: "Albums" }).first().click();
  await page.getByText("2 photos", { exact: true }).waitFor();

  // Hiding the album takes its photos out of the timeline; they show only
  // behind Albums › Hidden, which locks again on the way out.
  await page.getByRole("button", { name: "Actions for Holidays" }).click();
  await page.getByRole("menuitem", { name: "Hide album" }).click();
  await page.getByRole("button", { name: "Hide album" }).click();
  await page.getByText("Album hidden.").waitFor();
  await page.getByText("No albums yet").waitFor();
  await page.locator(".toolbar").getByRole("button", { name: "All photos", exact: true }).click();
  await page.getByRole("button", { name: "Open meadow.bmp" }).waitFor();
  assert.equal(await page.locator(".photo-tile").count(), 1);
  await page.locator(".toolbar").getByRole("button", { name: "Albums", exact: true }).click();
  // The Hidden button opens the section in one click.
  await page.getByRole("button", { name: "Hidden", exact: true }).click();
  await page.getByRole("button", { name: /^Holidays/ }).click();
  await page.getByRole("button", { name: "Open sunrise.bmp" }).waitFor();
  assert.equal(await page.locator(".photo-tile").count(), 2);
  await page.locator(".photo-tile img").first().waitFor();
  await instance.shot(page, "hidden-album");
  await page.getByRole("button", { name: "Album actions" }).click();
  await page.getByRole("menuitem", { name: "Show album" }).click();
  await page.getByRole("button", { name: "Show album" }).click();
  await page.getByText("Album shown again.").waitFor();
  await page.locator("#page-title").getByText("Holidays").waitFor();
  await page.locator(".breadcrumbs").getByRole("button", { name: "Albums", exact: true }).click();
  await page.locator(".toolbar").getByRole("button", { name: "All photos", exact: true }).click();
  await page.locator(".photo-tile").nth(2).waitFor();
  assert.equal(await page.locator(".photo-tile").count(), 3);

  // Hiding a photo makes a hidden album for it; deleting that album shows
  // the photo again instead of failing on the photo that lives in it.
  await page.getByRole("checkbox", { name: "Select meadow.bmp" }).click();
  await page.locator(".selection-bar").getByRole("button", { name: "Hide", exact: true }).click();
  await page.getByText("1 photo hidden.").waitFor();
  await page.waitForFunction(() => document.querySelectorAll(".photo-tile").length === 2);
  await page.locator(".toolbar").getByRole("button", { name: "Albums", exact: true }).click();
  await page.getByRole("button", { name: "Hidden", exact: true }).click();
  // A hidden photo lives in its album, and joins a second hidden album
  // from there; only hidden albums are offered.
  await page.getByRole("button", { name: /^Hidden/ }).click();
  await page.getByRole("checkbox", { name: "Select meadow.bmp" }).click();
  await page.locator(".selection-bar").getByRole("button", { name: "Add to album" }).click();
  await page.getByRole("menuitem", { name: "New hidden album" }).click();
  await page.getByText("1 photo hidden.").waitFor();
  await page.locator(".breadcrumbs").getByRole("button", { name: "Hidden albums", exact: true }).click();
  await page.getByText("2 albums", { exact: true }).waitFor();
  for (const left of ["1 album", "No hidden albums"]) {
    await page.getByRole("button", { name: "Actions for Hidden" }).first().click();
    await page.getByRole("menuitem", { name: "Delete album" }).click();
    await page.getByText("Its photos go back to the timeline").waitFor();
    await page.getByRole("button", { name: "Delete album" }).click();
    await page.getByText(left, { exact: true }).waitFor();
  }
  await page.getByRole("button", { name: "Trash", exact: true }).click();
  await page.getByText("No hidden photos in the trash").waitFor();
  await page.locator(".toolbar").getByRole("button", { name: "All photos", exact: true }).click();
  await page.getByRole("button", { name: "Open meadow.bmp" }).waitFor();
  assert.equal(await page.locator(".photo-tile").count(), 3);

  // Upload a photo from the browser; the phone apps would see it too.
  await page.locator(".toolbar").getByRole("button", { name: "All photos", exact: true }).click();
  const png = Buffer.from("iVBORw0KGgoAAAANSUhEUgAAAAIAAAACCAIAAAD91JpzAAAAFklEQVR4nGP4z8DAwMDAxMDAwMDAAAANHQEDasKb6QAAAABJRU5ErkJggg==", "base64");
  const [chooser] = await Promise.all([
    page.waitForEvent("filechooser"),
    page.getByRole("button", { name: "Upload", exact: true }).click(),
  ]);
  await chooser.setFiles({ name: "upload.png", mimeType: "image/png", buffer: png });
  await page.getByRole("button", { name: "Open upload.png" }).waitFor({ timeout: 20_000 });
  assert.equal(await page.locator(".photo-tile").count(), 4);

  await page.locator('.nav-item[data-route="computers"]').click();
  await page.getByRole("button", { name: /Studio desktop/ }).click();
  await page.locator("#page-title").getByText("Studio desktop").waitFor();
  await page.getByText("Documents", { exact: true }).dblclick();
  await page.getByText("notes.txt").waitFor();
  assert.match(page.url(), /#\/computers\//);
  await instance.shot(page, "computer");

  assert.deepEqual(instance.errors, []);
});
