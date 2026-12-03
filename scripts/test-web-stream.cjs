// Run from the repository root with Playwright, Chromium and ffmpeg installed.
// Build target/debug/psh and target/web first.
const { test } = require("node:test");
const assert = require("node:assert/strict");
const { execFileSync, spawn } = require("node:child_process");
const { randomUUID } = require("node:crypto");
const { once } = require("node:events");
const { createInterface } = require("node:readline");
const { mkdtemp, rm, stat } = require("node:fs/promises");
const { tmpdir } = require("node:os");
const path = require("node:path");
const { chromium } = require("playwright");

test("verified progressive playback in Chromium", { timeout: 180_000 }, async t => {
  const directory = await mkdtemp(path.join(tmpdir(), "psh-web-stream-"));
  const file = path.join(directory, "stream.webm");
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
  t.after(async () => {
    await browser?.close();
    server?.kill();
    await stopped;
    await rm(directory, { recursive: true, force: true });
  });
  execFileSync("ffmpeg", ["-v", "error", "-f", "lavfi", "-i", "testsrc2=s=640x480:r=24",
    "-t", "25", "-c:v", "libvpx-vp9", "-b:v", "3M", "-speed", "8", "-threads", "4", file]);
  assert.ok((await stat(file)).size > 4 * 1024 * 1024);
  execFileSync("target/debug/psh", ["user", "create", "preview", "--password-stdin"], {
    env, input: password + "\n",
  });
  server = spawn("target/debug/psh", ["serve"], { env, stdio: ["ignore", "ignore", "pipe"] });
  stopped = once(server, "exit");
  const address = await new Promise((resolve, reject) => {
    const timeout = setTimeout(() => reject(new Error("Fixture server did not start")), 15_000);
    createInterface({ input: server.stderr }).on("line", line => {
      try {
        const event = JSON.parse(line);
        if (event.message === "listening") {
          clearTimeout(timeout);
          resolve(event.addr);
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
  await page.waitForFunction(() => !document.querySelector("#workspace").hidden && !document.querySelector("#upload").disabled);
  await page.locator("#files").setInputFiles(file);
  const open = page.getByRole("button", { name: "Preview stream.webm", exact: true });
  await open.waitFor();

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
    await open.click();
    const dialog = page.locator(".file-preview");
    if (mode === "manifest" || mode === "corrupt") {
      await dialog.getByText("This file failed its integrity check.").waitFor();
      assert.equal(blocks, mode === "manifest" ? 0 : 1);
    } else {
      try {
        await page.waitForFunction(() => document.querySelector(".file-preview video")?.readyState >= 2);
        if (mode === "expired") assert.equal(refreshes, 1);
        if (mode === "slow") {
          await dialog.locator("video").evaluate(video => video.play());
          await page.waitForFunction(() => document.querySelector(".file-preview video").currentTime > 0);
          assert.equal(blocks, 2);
        }
      } finally { release?.(); }
    }
    await page.keyboard.press("Escape");
    await page.waitForFunction(() => !document.querySelector("#upload").disabled);
  }
});
