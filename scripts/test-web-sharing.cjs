// Run from the repository root with Playwright and Chromium installed.
// Build target/debug/psh and target/web first.
//
// Two people share a folder through the web app: Alice invites Bob as an
// editor, Bob accepts and adds a file, Alice sees it. Then Alice protects
// a public link with an extra password and a visitor opens it.
const { test } = require("node:test");
const assert = require("node:assert/strict");
const { execFileSync, spawn } = require("node:child_process");
const { randomUUID } = require("node:crypto");
const { once } = require("node:events");
const { createInterface } = require("node:readline");
const { mkdtemp, rm } = require("node:fs/promises");
const { tmpdir } = require("node:os");
const path = require("node:path");
const { chromium } = require("playwright");

test("Sharing with people and protected links in Chromium", { timeout: 240_000 }, async t => {
  // PSH_TEST_DATA puts the instance elsewhere when /tmp is small.
  const directory = await mkdtemp(path.join(process.env.PSH_TEST_DATA ?? tmpdir(), "psh-web-sharing-"));
  const password = randomUUID();
  const env = {
    PATH: process.env.PATH,
    PSH_STORAGE__DATA_DIR: directory,
    PSH_LOG__FORMAT: "json",
    PSH_SERVER__LISTEN: "127.0.0.1:0",
    PSH_SERVER__WEB_ASSETS: path.resolve("target/web"),
  };
  let server;
  let stopped;
  let browser;
  const pages = [];
  t.after(async () => {
    // PSH_SHOTS=dir keeps the last screen of each page for debugging.
    if (process.env.PSH_SHOTS) {
      for (const [index, page] of pages.entries()) {
        await page.screenshot({ path: `${process.env.PSH_SHOTS}/sharing-${index}.png` }).catch(() => {});
      }
    }
    await browser?.close();
    server?.kill();
    await stopped;
    await rm(directory, { recursive: true, force: true });
  });
  for (const name of ["alice", "bob"]) {
    execFileSync("target/debug/psh", ["user", "create", name, "--password-stdin"], { env, input: password + "\n" });
  }
  server = spawn("target/debug/psh", ["serve"], { env, stdio: ["ignore", "ignore", "pipe"] });
  stopped = once(server, "exit");
  const address = await new Promise((resolve, reject) => {
    const timeout = setTimeout(() => reject(new Error("Fixture server did not start")), 15_000);
    createInterface({ input: server.stderr }).on("line", line => {
      try {
        const event = JSON.parse(line);
        if (process.env.PSH_SHOTS && /ERROR|WARN/.test(event.level ?? "")) console.log("SERVER", line);
        if (event.message === "listening") {
          clearTimeout(timeout);
          resolve(event.addr);
        }
      } catch { /* Startup errors can also be plain text. */ }
    });
    stopped.then(() => reject(new Error("Fixture server exited")));
  });
  browser = await chromium.launch({ executablePath: process.env.CHROMIUM });
  const errors = [];

  async function signIn(name) {
    const context = await browser.newContext();
    const page = await context.newPage();
    page.on("pageerror", error => errors.push(`${name}: ${error}`));
    pages.push(page);
    await page.goto(`http://${address}/web/`);
    await page.locator("#username").fill(name);
    await page.locator("#password").fill(password);
    await page.getByRole("button", { name: "Sign in", exact: true }).click();
    await page.waitForFunction(() => !document.querySelector("#workspace").hidden && document.querySelector("#main .empty-state, #main .file-table"));
    return page;
  }
  const shot = (page, name) => process.env.PSH_SHOTS && page.screenshot({ path: `${process.env.PSH_SHOTS}/sharing-${name}.png` });
  const row = (page, name) => page.locator(".file-row").filter({ has: page.locator(".name-text").getByText(name, { exact: true }) });
  const settled = page => page.waitForFunction(() => !document.querySelector(".transfer.running, .transfer.queued"));

  // Alice makes a folder with a file and invites Bob as an editor.
  const alice = await signIn("alice");
  await alice.getByRole("button", { name: "New folder", exact: true }).click();
  await alice.locator("dialog.modal input").fill("Team");
  await alice.locator("dialog.modal").getByRole("button", { name: "Create", exact: true }).click();
  await row(alice, "Team").dblclick();
  await alice.locator("#main .empty-state").waitFor();
  await alice.locator("#file-input").setInputFiles({ name: "plan.txt", mimeType: "text/plain", buffer: Buffer.from("from alice") });
  await row(alice, "plan.txt").waitFor();
  await settled(alice);
  await alice.locator(".breadcrumbs").getByRole("button", { name: "My files" }).click();
  await alice.getByLabel("Actions for Team", { exact: true }).click();
  await alice.getByRole("menuitem", { name: "Share with people" }).click();
  const access = alice.locator("dialog.modal");
  await access.getByLabel("Email addresses").fill("bob@localhost");
  await access.getByLabel("Role", { exact: true }).selectOption("editor");
  await access.getByRole("button", { name: "Invite", exact: true }).click();
  await access.getByText("waiting for them to accept").waitFor();
  await shot(alice, "access");
  // Inviting the same person again changes nothing.
  await access.getByLabel("Email addresses").fill("bob@localhost");
  await access.getByRole("button", { name: "Invite", exact: true }).click();
  await alice.getByText("Nobody new to invite.").waitFor();
  await access.getByLabel("Email addresses").fill("nobody@localhost");
  await access.getByRole("button", { name: "Invite", exact: true }).click();
  await access.getByText("has no account on this instance").waitFor();
  await access.getByRole("button", { name: "Done", exact: true }).click();
  await row(alice, "Team").locator(".badge").getByText("Shared").waitFor();

  // Bob accepts, opens the folder, reads Alice's file and adds his own.
  const bob = await signIn("bob");
  await bob.locator('.nav-item[data-route="shared"]').click();
  await bob.getByText("alice@localhost invited you").waitFor();
  await shot(bob, "invitation");
  await bob.getByRole("button", { name: "Accept", exact: true }).click();
  await row(bob, "Team").waitFor();
  await shot(bob, "with-me");
  await row(bob, "Team").click();
  await row(bob, "plan.txt").waitFor();
  await bob.locator(".crumb.current").getByText("Team").waitFor();
  await bob.locator("#file-input").setInputFiles({ name: "reply.txt", mimeType: "text/plain", buffer: Buffer.from("from bob") });
  await row(bob, "reply.txt").waitFor();
  await settled(bob);
  await row(bob, "plan.txt").dblclick();
  await bob.locator("dialog.preview").getByText("from alice").waitFor();
  await bob.keyboard.press("Escape");
  await bob.locator("dialog.preview").waitFor({ state: "detached" });

  // Alice sees Bob's file, and Bob under Shared by me nowhere.
  await alice.locator(".breadcrumbs").getByRole("button", { name: "My files" }).click().catch(() => {});
  await row(alice, "Team").dblclick();
  await row(alice, "reply.txt").waitFor();
  await alice.locator('.nav-item[data-route="shared"]').click();
  await alice.getByRole("button", { name: "Shared by me" }).click();
  await row(alice, "Team").waitFor();

  // A link with an extra password asks the visitor for it.
  await alice.locator('.nav-item[data-route="files"]').click();
  await alice.getByLabel("Actions for Team", { exact: true }).click();
  await alice.getByRole("menuitem", { name: "Share link" }).click();
  const linkDialog = alice.locator("dialog.modal");
  await linkDialog.getByRole("button", { name: "Create link", exact: true }).click();
  await alice.waitForFunction(() => document.querySelector(".link-box input")?.value.includes("#"));
  await linkDialog.getByText("Require an extra password").click();
  await linkDialog.locator('input[type="password"]').fill("open sesame");
  await linkDialog.getByRole("button", { name: "Save settings" }).click();
  await linkDialog.getByText("Needs an extra password", { exact: false }).or(linkDialog.getByText("needs an extra password")).first().waitFor();
  await shot(alice, "link");
  const url = await linkDialog.locator(".link-box input").inputValue();
  await linkDialog.getByRole("button", { name: "Done", exact: true }).click();
  const visitor = await (await browser.newContext()).newPage();
  visitor.on("pageerror", error => errors.push(`visitor: ${error}`));
  // Save through a link, which the test can catch, not a save dialog.
  await visitor.addInitScript(() => { delete window.showSaveFilePicker; });
  await visitor.goto(url);
  await visitor.locator("#link-password").fill("wrong guess");
  await visitor.keyboard.press("Enter");
  await visitor.getByText("password is wrong", { exact: false }).waitFor();
  await shot(visitor, "visitor-password");
  await visitor.locator("#link-password").fill("open sesame");
  await visitor.keyboard.press("Enter");
  await visitor.getByText("reply.txt").waitFor();
  // Download all saves the folder as one ZIP file.
  const [archive] = await Promise.all([
    visitor.waitForEvent("download"),
    visitor.getByRole("button", { name: "Download all" }).click(),
  ]);
  assert.equal(archive.suggestedFilename(), "Team.zip");
  const zip = await require("node:fs/promises").readFile(await archive.path());
  assert.equal(zip.readUInt32LE(0), 0x04034b50);
  assert.ok(zip.includes(Buffer.from("reply.txt")) && zip.includes(Buffer.from("plan.txt")));

  // Bob leaves; the folder disappears from his list.
  await bob.locator('.nav-item[data-route="shared"]').click();
  await bob.getByLabel("Actions for Team", { exact: true }).click();
  await bob.getByRole("menuitem", { name: "Leave" }).click();
  await bob.locator("dialog.modal").getByRole("button", { name: "Leave", exact: true }).click();
  await bob.getByText("Nothing shared with you").waitFor();

  assert.deepEqual(errors, []);
});
