// An editor link: the owner lets visitors add files to a folder; a visitor
// without an account uploads, makes a folder and renames, signing with node
// keys; the owner then opens what they added.
const { test } = require("node:test");
const assert = require("node:assert/strict");
const { start } = require("./harness.cjs");

test("Visitors add files through an editor link in Chromium", { timeout: 240_000 }, async t => {
  const instance = await start(t, "editor-link");
  const alice = await instance.signIn("alice");
  await alice.locator("#new-button").click();
  await alice.getByRole("menuitem", { name: "New folder" }).click();
  await alice.getByRole("textbox", { name: "Name", exact: true }).fill("Drop box");
  await alice.getByRole("button", { name: "Create" }).click();
  await alice.getByLabel("Actions for Drop box", { exact: true }).click();
  await alice.getByRole("menuitem", { name: "Share link" }).click();
  const dialog = alice.locator("dialog.modal");
  await dialog.getByRole("button", { name: "Create link", exact: true }).click();
  await alice.waitForFunction(() => document.querySelector(".link-box input")?.value.includes("#"));
  await dialog.getByText("Let visitors add files").click();
  await dialog.getByRole("button", { name: "Save settings" }).click();
  await dialog.getByText("visitors can add files", { exact: false }).waitFor();
  const url = await dialog.locator(".link-box input").inputValue();
  await dialog.getByRole("button", { name: "Done", exact: true }).click();

  const visitor = await (await instance.browser.newContext()).newPage();
  visitor.on("pageerror", error => instance.errors.push(`visitor: ${error}`));
  instance.pages.push(visitor);
  await visitor.goto(url);
  await visitor.getByText("This folder is empty").waitFor();
  const [chooser] = await Promise.all([
    visitor.waitForEvent("filechooser"),
    visitor.getByRole("button", { name: "Upload" }).click(),
  ]);
  await chooser.setFiles({ name: "hello.txt", mimeType: "text/plain", buffer: Buffer.from("from a visitor") });
  await visitor.getByText("hello.txt").waitFor();
  await visitor.getByRole("button", { name: "New folder" }).click();
  await visitor.getByRole("textbox", { name: "Name", exact: true }).fill("Inbox");
  await visitor.getByRole("button", { name: "Create" }).click();
  await visitor.getByText("Inbox", { exact: true }).waitFor();
  await visitor.getByLabel("Actions for hello.txt", { exact: true }).click();
  await visitor.getByRole("menuitem", { name: "Rename" }).click();
  await visitor.getByRole("textbox", { name: "Name", exact: true }).fill("greeting.txt");
  await visitor.getByRole("button", { name: "Rename" }).click();
  await visitor.getByText("greeting.txt").waitFor();
  await instance.shot(visitor, "visitor");

  await alice.getByText("Drop box", { exact: true }).dblclick();
  await alice.getByText("greeting.txt").waitFor();
  await alice.getByText("Inbox", { exact: true }).waitFor();
  await alice.getByText("greeting.txt").dblclick();
  await alice.locator("dialog.preview").getByText("from a visitor").waitFor();
  await instance.shot(alice, "owner");

  assert.deepEqual(instance.errors, []);
});
