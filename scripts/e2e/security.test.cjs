// Two-factor setup with recovery codes, signing in with them, and ending
// other sessions from Settings.
const { test } = require("node:test");
const assert = require("node:assert/strict");
const { start, totp } = require("./harness.cjs");

test("Two-factor authentication and sessions in Chromium", { timeout: 240_000 }, async t => {
  const instance = await start(t, "security");
  const alice = await instance.signIn("alice");
  const laptop = await instance.signIn("alice");

  // Settings lists both sessions; the other one can be signed out.
  await alice.goto(`${instance.url}#/settings`);
  const sessions = alice.locator(".sessions .session");
  await sessions.nth(1).waitFor();
  assert.equal(await sessions.count(), 2);
  await alice.locator(".session").filter({ hasText: "This browser" }).waitFor();
  await instance.shot(alice, "sessions");
  await alice.locator(".session").getByRole("button", { name: /^Sign out/ }).click();
  await alice.getByText("Session signed out.").waitFor();
  await alice.waitForFunction(() => document.querySelectorAll(".sessions .session").length === 1);
  await laptop.reload();
  await laptop.locator("#username").waitFor();

  // Set up an authenticator app.
  await alice.getByRole("button", { name: "Set up", exact: true }).click();
  let dialog = alice.locator("dialog.modal");
  await dialog.getByLabel("Password").fill(instance.password);
  await dialog.getByRole("button", { name: "Continue" }).click();
  await alice.locator(".totp-qr svg").waitFor();
  await instance.shot(alice, "qr");
  await alice.getByText("Can't scan? Enter the key by hand").click();
  const secret = (await alice.locator(".totp-secret code").textContent()).replace(/\s/g, "");
  assert.match(secret, /^[A-Z2-7]{32}$/);
  dialog = alice.locator("dialog.modal");
  await dialog.getByLabel("Code from the app").fill("000000");
  await dialog.getByRole("button", { name: "Turn on" }).click();
  await dialog.locator(".form-error").waitFor();
  assert.match(await dialog.locator(".form-error").textContent(), /does not match/);
  const step = Math.floor(Date.now() / 30_000);
  await dialog.getByLabel("Code from the app").fill(totp(secret, step));
  await dialog.getByRole("button", { name: "Turn on" }).click();
  await alice.locator(".recovery-codes code").first().waitFor();
  const codes = await alice.locator(".recovery-codes code").allTextContents();
  assert.equal(codes.length, 10);
  await instance.shot(alice, "recovery");
  await alice.getByRole("button", { name: "I saved them" }).click();
  await alice.getByText("10 of 10 recovery codes left").waitFor();

  // Signing in now asks for a code; a recovery code works once.
  const phone = await instance.open("phone");
  await instance.submitSignIn(phone, "alice");
  await phone.locator("#code").waitFor();
  await phone.getByRole("button", { name: "Use a recovery code instead" }).click();
  await phone.locator("#code").fill(codes[0]);
  await phone.getByRole("button", { name: "Authenticate" }).click();
  await instance.waitForWorkspace(phone);

  const tablet = await instance.open("tablet");
  await instance.submitSignIn(tablet, "alice");
  await tablet.getByRole("button", { name: "Use a recovery code instead" }).click();
  await tablet.locator("#code").fill(codes[0]);
  await tablet.getByRole("button", { name: "Authenticate" }).click();
  await tablet.locator("#auth-error").waitFor();
  if (await tablet.locator("#cancel-login").isVisible()) await tablet.locator("#cancel-login").click();
  await tablet.locator("#username").waitFor();
  await instance.submitSignIn(tablet, "alice");
  await tablet.locator("#code").fill(totp(secret, step + 1));
  await tablet.getByRole("button", { name: "Authenticate" }).click();
  await instance.waitForWorkspace(tablet);

  // Turning it off takes the password and a code; a recovery code will do.
  await alice.locator('.nav-item[data-route="files"]').click();
  await alice.locator('.nav-item[data-route="settings"]').click();
  await alice.getByText("9 of 10 recovery codes left").waitFor();
  await alice.getByRole("button", { name: "Turn off", exact: true }).click();
  dialog = alice.locator("dialog.modal");
  await dialog.getByLabel("Password").fill(instance.password);
  await dialog.getByLabel("Code from your app").fill(codes[1]);
  await dialog.getByRole("button", { name: "Turn off" }).click();
  await alice.getByText("Two-factor authentication is off.").waitFor();
  await alice.getByRole("button", { name: "Set up", exact: true }).waitFor();

  // Sign out every other session.
  await alice.getByRole("button", { name: "Sign out others" }).click();
  await alice.locator("dialog.modal").getByRole("button", { name: "Sign out others" }).click();
  await alice.getByText("Other sessions signed out.").waitFor();
  await alice.waitForFunction(() => document.querySelectorAll(".sessions .session").length === 1);

  assert.deepEqual(instance.errors, []);
});
