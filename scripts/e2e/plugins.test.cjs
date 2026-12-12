// Web plugins end to end: a maintainer signs a repository, the operator
// adds it and installs from it with the CLI, and the app shows a file
// with the plugin in a sandboxed frame, and applies a plugin theme.
const { test } = require("node:test");
const assert = require("node:assert/strict");
const { execFileSync } = require("node:child_process");
const fs = require("node:fs");
const path = require("node:path");
const { start } = require("./harness.cjs");

function writePlugin(dir) {
  fs.mkdirSync(path.join(dir, "viewer/web"), { recursive: true });
  fs.writeFileSync(path.join(dir, "viewer/axion-plugin.toml"), [
    'id = "upper-viewer"', 'version = "1.0.0"', "api = 1", 'name = "Upper viewer"',
    "[web]", 'entry = "web/index.html"', "[[web.previewers]]", 'extensions = ["note"]', "edits = true",
    "[[web.options]]", 'key = "shout"', 'label = "Shout"', "default = true", "",
  ].join("\n"));
  fs.writeFileSync(path.join(dir, "viewer/web/index.html"),
    '<!doctype html><meta charset="utf-8"><p id="out">waiting</p><button id="edit" hidden>Edit</button>' +
    '<p id="state"></p><script src="page.js"></script>');
  // The page edits by prefixing the text; the app's Save asks for it.
  fs.writeFileSync(path.join(dir, "viewer/web/page.js"), `
    let edited = "";
    const post = message => parent.postMessage({ axion: 1, ...message }, "*");
    document.getElementById("edit").onclick = () => post({ type: "changed", dirty: true });
    addEventListener("message", event => {
      const message = event.data;
      if (message?.type === "open") {
        const text = new TextDecoder().decode(message.data);
        edited = "edited: " + text;
        let storage = "open";
        try { localStorage.length; } catch { storage = "blocked"; }
        document.getElementById("out").textContent =
          [message.file.name, message.options?.shout === false ? text : text.toUpperCase(), self.origin, storage].join(" | ");
        document.getElementById("edit").hidden = !message.editable;
      } else if (message?.type === "save-request") {
        post({ type: "save", data: new TextEncoder().encode(edited).buffer });
      } else if (message?.type === "saved") {
        document.getElementById("state").textContent = "saved";
      }
    });
    post({ type: "ready" });
  `);
  fs.mkdirSync(path.join(dir, "theme/web"), { recursive: true });
  fs.writeFileSync(path.join(dir, "theme/axion-plugin.toml"), [
    'id = "green-theme"', 'version = "1.0.0"', "api = 1", 'name = "Green"',
    "[[web.themes]]", 'name = "Green"', 'css = "web/green.css"', "",
  ].join("\n"));
  fs.writeFileSync(path.join(dir, "theme/web/green.css"), ":root { --primary: rgb(0, 128, 0); }");
}

test("Web plugins install from a signed repository and preview files in Chromium", { timeout: 240_000 }, async t => {
  const instance = await start(t, "plugins", { env: { PSH_PLUGINS__OFFICIAL: "false" } });
  const psh = args => execFileSync("target/debug/psh", args, { env: instance.env, encoding: "utf8" });
  const work = path.join(instance.directory, "work");
  const repo = path.join(work, "repo");
  fs.mkdirSync(repo, { recursive: true });
  writePlugin(work);
  psh(["plugin", "pack", path.join(work, "viewer"), "--out", repo]);
  psh(["plugin", "pack", path.join(work, "theme"), "--out", repo]);
  const key = path.join(work, "repo.key");
  const publicKey = psh(["plugin", "keygen", key]).match(/public key: (\S+)/)[1];
  psh(["plugin", "sign", repo, "--key", key]);
  psh(["plugin", "repo", "add", repo, "--key", publicKey]);
  assert.match(psh(["plugin", "search"]), /upper-viewer\s+1\.0\.0/);
  psh(["plugin", "install", "upper-viewer", "--yes"]);
  psh(["plugin", "install", "green-theme", "--yes"]);
  assert.match(psh(["plugin", "list"]), /upper-viewer\s+1\.0\.0\s+enabled/);

  const page = await instance.signIn("alice");
  await page.locator("#file-input").setInputFiles({ name: "hello.note", mimeType: "text/plain", buffer: Buffer.from("secret words") });
  const row = page.locator(".file-row").filter({ has: page.locator(".name-text").getByText("hello.note", { exact: true }) });
  await row.waitFor();
  await page.waitForFunction(() => !document.querySelector(".transfer.running, .transfer.queued"));
  await row.dblclick();
  const frame = page.frameLocator("iframe.plugin-frame");
  await frame.locator("#out").getByText("hello.note | SECRET WORDS | null | blocked").waitFor();
  assert.equal(await page.locator("iframe.plugin-frame").getAttribute("sandbox"), "allow-scripts allow-popups allow-popups-to-escape-sandbox");

  // Editing: Save is off until the page reports a change, closing asks
  // before losing it, and saving makes a new version.
  const saveButton = page.locator(".preview-header").getByRole("button", { name: "Save" });
  assert.equal(await saveButton.isDisabled(), true);
  await frame.locator("#edit").click();
  await page.waitForFunction(() => !document.querySelector(".preview-header .btn.primary").disabled);
  await page.getByRole("button", { name: "Close preview" }).click();
  await page.getByRole("dialog", { name: "Discard changes?" }).getByRole("button", { name: "Cancel" }).click();
  await saveButton.click();
  await frame.locator("#state").getByText("saved").waitFor();
  assert.equal(await saveButton.isDisabled(), true);
  await page.getByRole("button", { name: "Close preview" }).click();
  await page.locator("dialog.preview").waitFor({ state: "detached" });
  await row.dblclick();
  await frame.locator("#out").getByText("hello.note | EDITED: SECRET WORDS | null | blocked").waitFor();
  await page.keyboard.press("Escape");

  // Settings: pick the plugin theme, then turn the viewer off for this user.
  await page.locator('.nav-item[data-route="settings"]').click();
  await page.getByRole("combobox", { name: "Colours" }).selectOption({ label: "Green (Green)" });
  await page.waitForFunction(() => getComputedStyle(document.documentElement).getPropertyValue("--primary").trim() === "rgb(0, 128, 0)");
  // The viewer's own option: the page gets the user's pick with the file.
  await page.getByRole("group", { name: "Upper viewer: Shout" }).getByRole("button", { name: "Off" }).click();
  await page.locator('.nav-item[data-route="files"]').click();
  await row.dblclick();
  await frame.locator("#out").getByText("hello.note | edited: secret words | null | blocked").waitFor();
  await page.keyboard.press("Escape");
  await page.locator("dialog.preview").waitFor({ state: "detached" });
  await page.locator('.nav-item[data-route="settings"]').click();
  await page.getByRole("group", { name: "Upper viewer", exact: true }).getByRole("button", { name: "Off" }).click();
  await page.locator('.nav-item[data-route="files"]').click();
  await row.dblclick();
  await page.getByText("No preview for this kind of file.").waitFor();
  assert.equal(await page.locator("iframe.plugin-frame").count(), 0);
  await page.keyboard.press("Escape");

  // A disabled plugin's files are no longer served.
  psh(["plugin", "disable", "upper-viewer"]);
  const response = await page.request.get(`http://${instance.address}/web/plugins/upper-viewer/1.0.0/web/index.html`);
  assert.equal(response.status(), 404);
  psh(["plugin", "remove", "upper-viewer"]);
  assert.doesNotMatch(psh(["plugin", "list"]), /upper-viewer/);

  assert.deepEqual(instance.errors, []);
});

test("The dashboard plugin store installs with progress in Chromium", { timeout: 240_000 }, async t => {
  const instance = await start(t, "plugin-store", { dashboard: true, env: { PSH_PLUGINS__OFFICIAL: "false" } });
  const psh = args => execFileSync("target/debug/psh", args, { env: instance.env, encoding: "utf8" });
  const work = path.join(instance.directory, "work");
  const repo = path.join(work, "repo");
  fs.mkdirSync(repo, { recursive: true });
  writePlugin(work);
  psh(["plugin", "pack", path.join(work, "viewer"), "--out", repo]);
  const key = path.join(work, "repo.key");
  const publicKey = psh(["plugin", "keygen", key]).match(/public key: (\S+)/)[1];
  psh(["plugin", "sign", repo, "--key", key]);

  const admin = await instance.openDashboard("plugins");
  await admin.getByRole("heading", { name: "Plugins" }).waitFor();
  await admin.getByRole("button", { name: /^Repositories/ }).click();
  await admin.getByRole("button", { name: "Add repository" }).click();
  const add = admin.getByRole("dialog", { name: "Add a repository" });
  await add.getByLabel("Address").fill(repo);
  await add.getByLabel("Public key").fill(publicKey);
  await add.getByRole("button", { name: "Add" }).click();
  await admin.getByText("Repository added with 1 plugin.").waitFor();

  await admin.getByRole("button", { name: /^Browse/ }).click();
  const card = admin.locator(".plugin-card").filter({ hasText: "Upper viewer" });
  await card.getByRole("button", { name: "Install" }).click();
  const consent = admin.getByRole("dialog", { name: "Install Upper viewer?" });
  await consent.getByText("It asks for no server permissions").waitFor();
  await consent.getByRole("button", { name: "Install" }).click();
  await admin.getByText("Upper viewer 1.0.0 installed.").waitFor();
  await instance.shot(admin, "store");

  await admin.getByRole("button", { name: /^Installed/ }).click();
  await card.getByRole("group", { name: "Upper viewer on or off" }).getByRole("button", { name: "Off" }).click();
  await admin.getByText("Upper viewer turned off for everyone.").waitFor();
  assert.match(psh(["plugin", "list"]), /upper-viewer\s+1\.0\.0\s+disabled/);

  await card.getByRole("button", { name: "Remove Upper viewer" }).click();
  await admin.getByRole("dialog", { name: "Remove Upper viewer?" }).getByRole("button", { name: "Remove" }).click();
  await admin.getByText("No plugins installed yet.").waitFor();
  await admin.goto(`http://${instance.admin}/admin/#/audit`);
  await admin.getByText("Installed plugin").first().waitFor();

  assert.deepEqual(instance.errors, []);
});
