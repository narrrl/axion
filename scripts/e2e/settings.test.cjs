// The operator renames the instance, posts an announcement and sets trash
// retention in the dashboard; the web app shows all three.
const { test } = require("node:test");
const assert = require("node:assert/strict");
const { start } = require("./harness.cjs");

test("Dashboard settings reach the web app in Chromium", { timeout: 180_000 }, async t => {
  const instance = await start(t, "settings", { dashboard: true });
  const admin = await instance.openDashboard("settings");
  await admin.getByLabel("Name").waitFor();
  await admin.getByLabel("Name").fill("Family Cloud");
  await admin.getByLabel("Announcement").fill("Maintenance on Sunday at 9:00.");
  await admin.getByLabel("Trash retention (days)").fill("14");
  await admin.getByLabel("Default quota").fill("not a size");
  await admin.getByRole("button", { name: "Save settings" }).click();
  await admin.getByText("Enter a quota such as").waitFor();
  await admin.getByLabel("Default quota").fill("20 GiB");
  await admin.getByRole("button", { name: "Save settings" }).click();
  await admin.getByText("Settings saved.").waitFor();
  await instance.shot(admin, "dashboard");
  await admin.goto(`http://${instance.admin}/admin/#/audit`);
  await admin.getByText("Changed settings").first().waitFor();

  const page = await instance.open("alice");
  await page.getByText("to continue to Family Cloud").waitFor();
  assert.equal(await page.title(), "Family Cloud");
  await instance.submitSignIn(page, "alice");
  await instance.waitForWorkspace(page);
  await page.locator("#announcement").getByText("Maintenance on Sunday at 9:00.").waitFor();
  await page.locator("#sidebar .brand-name").getByText("Family Cloud").waitFor();
  await page.locator('.nav-item[data-route="trash"]').click();
  await page.getByText("for 14 days, then they are deleted for good").waitFor();
  await instance.shot(page, "app");

  assert.deepEqual(instance.errors, []);
});
