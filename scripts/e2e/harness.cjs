// A disposable instance for the browser tests: a fresh data directory,
// accounts made with the CLI, `psh serve` on a free port, and Chromium.
// Run from the repository root after building target/debug/psh and
// target/web. CHROMIUM picks the browser; PSH_TEST_DATA moves the data
// directory off /tmp; PSH_SHOTS=dir keeps screenshots.
const { execFileSync, spawn } = require("node:child_process");
const { randomUUID, createHmac } = require("node:crypto");
const { once } = require("node:events");
const { createInterface } = require("node:readline");
const { mkdtemp, rm } = require("node:fs/promises");
const { tmpdir } = require("node:os");
const path = require("node:path");
const { chromium } = require("playwright");

/// Starts an instance with `users`, all with one random password. Cleans up
/// through `t.after`.
/// `dashboard: true` also serves the operator dashboard on a loopback
/// metrics listener, at `instance.admin`.
async function start(t, name, { users = ["alice"], env: extra = {}, dashboard = false } = {}) {
  const directory = await mkdtemp(path.join(process.env.PSH_TEST_DATA ?? tmpdir(), `psh-${name}-`));
  const password = randomUUID();
  const env = {
    PATH: process.env.PATH,
    PSH_STORAGE__DATA_DIR: directory,
    PSH_LOG__FORMAT: "json",
    PSH_SERVER__LISTEN: "127.0.0.1:0",
    PSH_SERVER__WEB_ASSETS: path.resolve("target/web"),
    ...(dashboard ? { PSH_METRICS__LISTEN: "127.0.0.1:0", PSH_METRICS__DASHBOARD: "true" } : {}),
    ...extra,
  };
  const instance = { env, password, pages: [], errors: [], directory };
  let stopped;
  t.after(async () => {
    if (process.env.PSH_SHOTS) {
      for (const [index, page] of instance.pages.entries()) {
        await page.screenshot({ path: `${process.env.PSH_SHOTS}/${name}-${index}.png` }).catch(() => {});
      }
    }
    await instance.browser?.close();
    instance.server?.kill();
    await stopped;
    await rm(directory, { recursive: true, force: true });
  });
  for (const user of users) {
    execFileSync("target/debug/psh", ["user", "create", user, "--password-stdin"], { env, input: password + "\n" });
  }
  instance.server = spawn("target/debug/psh", ["serve"], { env, stdio: ["ignore", "ignore", "pipe"] });
  stopped = once(instance.server, "exit");
  const listeners = {};
  await new Promise((resolve, reject) => {
    const timeout = setTimeout(() => reject(new Error("Fixture server did not start")), 15_000);
    createInterface({ input: instance.server.stderr }).on("line", line => {
      try {
        const event = JSON.parse(line);
        if (process.env.PSH_SHOTS && /ERROR|WARN/.test(event.level ?? "")) console.log("SERVER", line);
        if (event.message === "listening") listeners.address = event.addr;
        if (event.message === "serving metrics") listeners.admin = event.addr;
        if (listeners.address && (!dashboard || listeners.admin)) {
          clearTimeout(timeout);
          resolve();
        }
      } catch { /* Startup errors can also be plain text. */ }
    });
    stopped.then(() => reject(new Error("Fixture server exited")));
  });
  instance.browser = await chromium.launch({ executablePath: process.env.CHROMIUM });
  instance.address = listeners.address;
  instance.admin = listeners.admin;
  instance.url = `http://${instance.address}/web/`;

  /// A dashboard page unlocked with a fresh operator token.
  instance.openDashboard = async (route = "overview") => {
    const context = await instance.browser.newContext();
    const origin = `http://${instance.admin}`;
    await context.grantPermissions(["clipboard-read", "clipboard-write"], { origin });
    const page = await context.newPage();
    page.on("pageerror", error => instance.errors.push(`dashboard: ${error}`));
    instance.pages.push(page);
    await page.goto(`${origin}/admin/#/${route}`);
    const token = execFileSync("target/debug/psh", ["admin", "token"], {
      env, stdio: ["ignore", "pipe", "ignore"], encoding: "utf8",
    }).trim();
    await page.evaluate(value => navigator.clipboard.writeText(value), token);
    await page.getByRole("button", { name: "Paste token" }).click();
    await page.getByRole("button", { name: "Unlock", exact: true }).click();
    return page;
  };

  /// A new browser context on the sign-in page.
  instance.open = async label => {
    const context = await instance.browser.newContext();
    const page = await context.newPage();
    page.on("pageerror", error => instance.errors.push(`${label}: ${error}`));
    instance.pages.push(page);
    await page.goto(instance.url);
    return page;
  };
  /// Fills the sign-in form and submits it.
  instance.submitSignIn = async (page, user) => {
    await page.locator("#username").fill(user);
    await page.locator("#password").fill(password);
    await page.getByRole("button", { name: "Sign in", exact: true }).click();
  };
  instance.waitForWorkspace = page =>
    page.waitForFunction(() => !document.querySelector("#workspace").hidden && document.querySelector("#main .empty-state, #main .file-table"));
  /// A signed-in page in a fresh context.
  instance.signIn = async user => {
    const page = await instance.open(user);
    await instance.submitSignIn(page, user);
    await instance.waitForWorkspace(page);
    return page;
  };
  instance.shot = (page, shotName) => process.env.PSH_SHOTS && page.screenshot({ path: `${process.env.PSH_SHOTS}/${name}-${shotName}.png` });
  return instance;
}

/// RFC 6238 code for a base32 secret at `step` (30-second steps).
function totp(secret, step = Math.floor(Date.now() / 30_000)) {
  const alphabet = "ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
  let bits = "";
  for (const c of secret.replace(/[\s=]/g, "").toUpperCase()) bits += alphabet.indexOf(c).toString(2).padStart(5, "0");
  const key = Buffer.from(bits.match(/.{8}/g).map(b => parseInt(b, 2)));
  const counter = Buffer.alloc(8);
  counter.writeBigUInt64BE(BigInt(step));
  const digest = createHmac("sha1", key).update(counter).digest();
  const offset = digest[19] & 0xf;
  const value = (digest.readUInt32BE(offset) & 0x7fffffff) % 1_000_000;
  return String(value).padStart(6, "0");
}

module.exports = { start, totp };
