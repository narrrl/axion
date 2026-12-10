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

// "Keep me signed in" keeps a sealed session in localStorage that no tab
// calls with; each new tab forks its own session from it, so two tabs that
// refresh their tokens do not sign each other out.
test("Keep me signed in opens new tabs signed in", { timeout: 180_000 }, async t => {
  const instance = await start(t, "kept", { env: { PSH_AUTH__ACCESS_TOKEN_TTL: "3s" } });
  const page = await instance.open("alice");
  await page.getByRole("checkbox", { name: /Keep me signed in/ }).check();
  await instance.submitSignIn(page, "alice");
  await instance.waitForWorkspace(page);
  await page.waitForFunction(() => localStorage.getItem("psh.kept"));
  const kept = await page.evaluate(() => localStorage.getItem("psh.kept"));
  assert.ok(!kept.includes("alice"), "only a sealed session is stored");

  const other = await page.context().newPage();
  await other.goto(instance.url);
  await instance.waitForWorkspace(other);

  // Both tabs outlive their access tokens and refresh on their own.
  await page.waitForTimeout(4_000);
  for (const tab of [page, other, page, other]) {
    await tab.locator('.nav-item[data-route="files"]').click();
    await instance.waitForWorkspace(tab);
  }
  assert.equal(await other.locator("#workspace").isHidden(), false);
  assert.equal(await page.evaluate(() => localStorage.getItem("psh.kept")), kept, "tabs leave the kept session alone");

  // Closing every tab and opening the address again stays signed in.
  await other.close();
  const third = await page.context().newPage();
  await third.goto(instance.url);
  await instance.waitForWorkspace(third);

  // Signing out ends the kept session: a new tab asks for the password,
  // and the choice is offered again.
  await third.locator("#account-button").click();
  await third.getByRole("menuitem", { name: "Sign out" }).click();
  await third.locator("#username").waitFor();
  assert.equal(await third.evaluate(() => localStorage.getItem("psh.kept")), null);
  const fourth = await page.context().newPage();
  await fourth.goto(instance.url);
  await fourth.locator("#username").waitFor();
  assert.equal(await fourth.locator("#workspace").isHidden(), true);
  assert.equal(await fourth.getByRole("checkbox", { name: /Keep me signed in/ }).isChecked(), true);

  assert.deepEqual(instance.errors, []);
});
