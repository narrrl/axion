// A reload keeps the tab signed in: the worker seals the refresh token and
// key passphrases into sessionStorage. Short access tokens make the worker
// refresh, so the saved copy must follow the rotated refresh token. A new
// tab and a signed-out tab start at the sign-in form.
const { test } = require("node:test");
const assert = require("node:assert/strict");
const { start } = require("./harness.cjs");

test("A reload resumes the session in Chromium", { timeout: 180_000 }, async t => {
  const instance = await start(t, "session", { env: { PSH_AUTH__ACCESS_TOKEN_TTL: "3s" } });
  const page = await instance.signIn("alice");
  await page.locator("#new-button").click();
  await page.getByRole("menuitem", { name: "New folder" }).click();
  await page.getByRole("textbox", { name: "Name", exact: true }).fill("Kept");
  await page.getByRole("button", { name: "Create" }).click();
  await page.getByText("Kept", { exact: true }).dblclick();
  await page.locator("#page-title").getByText("Kept").waitFor();
  const folder = page.url();
  const saved = await page.evaluate(() => sessionStorage.getItem("psh.session"));
  assert.ok(saved && !saved.includes("alice"), "only a sealed session is stored");

  await page.reload();
  await page.locator("#page-title").getByText("Kept").waitFor();
  assert.equal(page.url(), folder);

  // Let the access token expire; the next command refreshes it.
  await page.waitForTimeout(4_000);
  await page.locator('.nav-item[data-route="files"]').click();
  await page.getByText("Kept", { exact: true }).waitFor();
  await page.waitForFunction(old => sessionStorage.getItem("psh.session") !== old, saved);
  await page.reload();
  await instance.waitForWorkspace(page);
  await page.getByText("Kept", { exact: true }).waitFor();

  // Another tab of the same browser does not inherit the session.
  const other = await page.context().newPage();
  await other.goto(instance.url);
  await other.locator("#username").waitFor();
  assert.equal(await other.locator("#workspace").isHidden(), true);
  await other.close();

  await page.locator("#account-button").click();
  await page.getByRole("menuitem", { name: "Sign out" }).click();
  await page.locator("#username").waitFor();
  assert.equal(await page.evaluate(() => sessionStorage.getItem("psh.session")), null);
  await page.reload();
  await page.locator("#username").waitFor();
  assert.equal(await page.locator("#workspace").isHidden(), true);

  assert.deepEqual(instance.errors, []);
});
