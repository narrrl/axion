// Run from the repository root with Playwright, Chromium and ffmpeg installed.
// Build target/debug/psh and target/web first.
const { test } = require("node:test");
const assert = require("node:assert/strict");
const { execFileSync, spawn } = require("node:child_process");
const { randomUUID } = require("node:crypto");
const { once } = require("node:events");
const { createInterface } = require("node:readline");
const { mkdtemp, readFile, rm, stat } = require("node:fs/promises");
const { tmpdir } = require("node:os");
const path = require("node:path");
const { chromium } = require("playwright");

test("Drive previews, file operations and dashboard unlock in Chromium", { timeout: 240_000 }, async t => {
  const directory = await mkdtemp(path.join(tmpdir(), "psh-web-stream-"));
  const file = path.join(directory, "stream.webm");
  // A plain MP4 with its index after the media data, as most cameras and
  // recorders write it: it plays through range requests, not MSE.
  const clip = path.join(directory, "clip.mp4");
  const password = randomUUID();
  const env = {
    PATH: process.env.PATH,
    PSH_STORAGE__DATA_DIR: directory,
    PSH_LOG__FORMAT: "json",
    PSH_METRICS__LISTEN: "127.0.0.1:0",
    PSH_METRICS__DASHBOARD: "true",
    PSH_SERVER__LISTEN: "127.0.0.1:0",
    PSH_SERVER__WEB_ASSETS: path.resolve("target/web"),
  };
  let server;
  let stopped;
  let browser;
  t.after(async () => {
    await browser?.close();
    server?.kill();
    await stopped;
    await rm(directory, { recursive: true, force: true });
  });
  execFileSync("ffmpeg", ["-v", "error", "-f", "lavfi", "-i", "testsrc2=s=640x480:r=24",
    "-t", "25", "-c:v", "libvpx-vp9", "-b:v", "3M", "-speed", "8", "-threads", "4", file]);
  assert.ok((await stat(file)).size > 4 * 1024 * 1024);
  execFileSync("ffmpeg", ["-v", "error", "-f", "lavfi", "-i", "testsrc2=s=640x480:r=24",
    "-t", "20", "-c:v", "libx264", "-preset", "ultrafast", "-b:v", "5M", "-pix_fmt", "yuv420p", clip]);
  assert.ok((await stat(clip)).size > 8 * 1024 * 1024);
  execFileSync("target/debug/psh", ["user", "create", "preview", "--password-stdin"], {
    env, input: password + "\n",
  });
  server = spawn("target/debug/psh", ["serve"], { env, stdio: ["ignore", "ignore", "pipe"] });
  stopped = once(server, "exit");
  const { address, admin } = await new Promise((resolve, reject) => {
    const timeout = setTimeout(() => reject(new Error("Fixture server did not start")), 15_000);
    const listeners = {};
    createInterface({ input: server.stderr }).on("line", line => {
      try {
        const event = JSON.parse(line);
        if (event.message === "listening") listeners.address = event.addr;
        if (event.message === "serving metrics") listeners.admin = event.addr;
        if (listeners.address && listeners.admin) {
          clearTimeout(timeout);
          resolve(listeners);
        }
      } catch { /* Startup errors can also be plain text. */ }
    });
    stopped.then(() => reject(new Error("Fixture server exited")));
  });
  browser = await chromium.launch({ executablePath: process.env.CHROMIUM, args: ["--autoplay-policy=no-user-gesture-required"] });
  const context = await browser.newContext();
  const page = await context.newPage();
  await page.goto(`http://${address}/web/`);
  await page.locator("#username").fill("preview");
  await page.locator("#password").fill(password);
  await page.getByRole("button", { name: "Sign in", exact: true }).click();
  await page.waitForFunction(() => !document.querySelector("#workspace").hidden && document.querySelector("#main .empty-state, #main .file-table"));
  const row = name => page.locator(".file-row").filter({ has: page.locator(".name-text").getByText(name, { exact: true }) });
  const settled = () => page.waitForFunction(() => !document.querySelector(".transfer.running, .transfer.queued"));
  await page.locator("#file-input").setInputFiles(file);
  const open = row("stream.webm");
  await open.waitFor();
  await settled();

  await page.locator("#file-input").setInputFiles(clip);
  await row("clip.mp4").waitFor();
  await settled();
  await row("clip.mp4").dblclick();
  await page.waitForFunction(() => document.querySelector("dialog.preview video")?.readyState >= 2);
  // Its index sits in the last block: playback started without reading
  // the blocks between. Ranges come back byte for byte.
  const original = await readFile(clip);
  for (const [start, end] of [[0, 99], [4194000, 4194700], [original.length - 5000, original.length - 1]]) {
    const served = await page.locator("dialog.preview video").evaluate(async (video, [start, end]) => {
      const response = await fetch(video.src, { headers: { range: `bytes=${start}-${end}` } });
      return { src: video.src, status: response.status, bytes: Array.from(new Uint8Array(await response.arrayBuffer())) };
    }, [start, end]);
    assert.match(served.src, /\/web\/media\//);
    assert.equal(served.status, 206);
    assert.deepEqual(Buffer.from(served.bytes), original.subarray(start, end + 1));
  }
  await page.keyboard.press("Escape");
  await page.locator("dialog.preview").waitFor({ state: "detached" });

  // Use Chromium itself to produce a real two-page PDF. Disable reliance on
  // its built-in PDF viewer by asserting on the application's rendered canvas.
  const source = await context.newPage();
  await source.setContent('<p style="break-after:page">First sheet</p><p>Second sheet</p>');
  const pdf = await source.pdf();
  await source.close();
  await page.locator("#file-input").setInputFiles({ name: "notes.pdf", mimeType: "application/pdf", buffer: pdf });
  await row("notes.pdf").waitFor();
  await settled();
  const viewer = page.locator("dialog.preview");
  async function checkPdf(name = "notes.pdf") {
    await row(name).dblclick();
    await viewer.getByText("Page 1 of 2").waitFor();
    await viewer.getByLabel("Page zoom").selectOption("2");
    await page.waitForFunction(() => {
      const sheet = document.querySelector(".pdf-sheet");
      return sheet.scrollWidth > sheet.clientWidth;
    });
    await viewer.getByRole("button", { name: "Next page", exact: true }).click();
    await viewer.getByText("Page 2 of 2").waitFor();
    await viewer.getByRole("button", { name: "Read text" }).click();
    await viewer.getByText("Second sheet").waitFor();
    await page.keyboard.press("Escape");
    await viewer.waitFor({ state: "detached" });
  }
  await checkPdf();
  await page.getByRole("button", { name: "New folder", exact: true }).click();
  await page.locator("dialog.modal input").fill("Archive");
  await page.locator("dialog.modal").getByRole("button", { name: "Create", exact: true }).click();
  await row("Archive").waitFor();
  await page.getByLabel("Actions for notes.pdf", { exact: true }).click();
  await page.getByRole("menuitem", { name: "Make a copy…" }).click();
  await row("Archive").dblclick();
  await page.getByRole("button", { name: "Copy here", exact: true }).click();
  await page.getByText("Item copied.").waitFor();
  await checkPdf();
  await page.locator(".breadcrumbs").getByRole("button", { name: "My files" }).click();
  await row("Archive").waitFor();
  await page.getByLabel("Actions for notes.pdf", { exact: true }).click();
  await page.getByRole("menuitem", { name: "Rename" }).click();
  await page.locator("dialog.modal input").fill("returned.pdf");
  await page.locator("dialog.modal").getByRole("button", { name: "Rename", exact: true }).click();
  await row("returned.pdf").waitFor();
  await page.getByLabel("Actions for returned.pdf", { exact: true }).click();
  await page.getByRole("menuitem", { name: "Move to…" }).click();
  await row("Archive").dblclick();
  await page.getByRole("button", { name: "Move here", exact: true }).click();
  await page.getByText("Item moved.").waitFor();
  await row("returned.pdf").waitFor();

  await page.getByLabel("Actions for returned.pdf", { exact: true }).click();
  await page.getByRole("menuitem", { name: "Share link" }).click();
  await page.locator("dialog.modal").getByRole("button", { name: "Create link", exact: true }).click();
  await page.waitForFunction(() => document.querySelector(".link-box input")?.value.includes("#"));
  const shared = await context.newPage();
  await shared.goto(await page.locator(".link-box input").inputValue());
  await shared.getByRole("button", { name: "Preview", exact: true }).click();
  await shared.getByText("Page 1 of 2").waitFor();
  await shared.close();
  await page.locator("dialog.modal").getByRole("button", { name: "Done", exact: true }).click();
  await page.locator(".breadcrumbs").getByRole("button", { name: "My files" }).click();
  await open.waitFor();

  const adminPage = await context.newPage();
  const origin = `http://${admin}`;
  await context.grantPermissions(["clipboard-read", "clipboard-write"], { origin });
  await adminPage.goto(origin + "/admin/#/accounts");
  const token = execFileSync("target/debug/psh", ["admin", "token"], {
    env, stdio: ["ignore", "pipe", "ignore"], encoding: "utf8",
  }).trim();
  await adminPage.evaluate(value => navigator.clipboard.writeText(value), token);
  await adminPage.getByRole("button", { name: "Paste token" }).click();
  await adminPage.getByRole("button", { name: "Unlock", exact: true }).click();
  await adminPage.locator("#account-rows tr").first().waitFor();
  await adminPage.close();
  await page.bringToFront();

  let mode;
  let blocks;
  let release;
  let refreshes = 0;
  await context.route("**/revisions/*?*", async route => {
    const response = await route.fetch();
    const json = await response.json();
    if (mode === "manifest") json.Revision.ManifestSignature = "invalid";
    if (new URL(route.request().url()).searchParams.get("PageSize") === "1") refreshes++;
    await route.fulfill({ response, json });
  });
  await context.route("**/storage/blocks/*", async route => {
    blocks++;
    if (mode === "expired" && blocks === 1) return route.fulfill({ status: 404, body: "" });
    if (mode === "slow" && blocks === 2) await new Promise(resolve => { release = resolve; });
    if (mode === "corrupt") {
      const response = await route.fetch();
      const body = await response.body();
      body[0] ^= 1;
      return route.fulfill({ response, body });
    }
    await route.continue();
  });
  for (mode of ["manifest", "corrupt", "expired", "slow"]) {
    blocks = 0;
    await open.dblclick();
    const dialog = viewer;
    if (mode === "manifest" || mode === "corrupt") {
      await dialog.getByText("This file failed its integrity check.").waitFor();
      assert.equal(blocks, mode === "manifest" ? 0 : 1);
    } else {
      try {
        await page.waitForFunction(() => document.querySelector("dialog.preview video")?.readyState >= 2);
        if (mode === "expired") assert.equal(refreshes, 1);
        if (mode === "slow") {
          await dialog.locator("video").evaluate(video => video.play());
          await page.waitForFunction(() => document.querySelector("dialog.preview video").currentTime > 0);
          assert.equal(blocks, 2);
        }
      } finally { release?.(); }
    }
    await page.keyboard.press("Escape");
    await viewer.waitFor({ state: "detached" });
  }
});
