// Live updates: two browsers signed in as the same user; what one adds
// shows up in the other without a refresh, through axion/v1/events/stream.
const { test } = require("node:test");
const assert = require("node:assert/strict");
const { start } = require("./harness.cjs");

test("Changes from another browser appear live in Chromium", { timeout: 180_000 }, async t => {
  const instance = await start(t, "live");
  const watcher = await instance.signIn("alice");
  const writer = await instance.signIn("alice");

  await writer.locator("#new-button").click();
  await writer.getByRole("menuitem", { name: "New folder" }).click();
  await writer.getByRole("textbox", { name: "Name", exact: true }).fill("From elsewhere");
  await writer.getByRole("button", { name: "Create" }).click();
  await writer.getByText("From elsewhere", { exact: true }).waitFor();

  // No reload, no click: the stream tells the other browser.
  await watcher.getByText("From elsewhere", { exact: true }).waitFor({ timeout: 20_000 });
  await instance.shot(watcher, "watcher");

  // Trash in one, gone in the other.
  await writer.getByLabel("Actions for From elsewhere", { exact: true }).click();
  await writer.getByRole("menuitem", { name: "Move to trash" }).click();
  await watcher.getByText("From elsewhere", { exact: true }).waitFor({ state: "detached", timeout: 20_000 });

  assert.deepEqual(instance.errors, []);
});
