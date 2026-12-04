const $ = id => document.getElementById(id);
const show = (id, shown) => { $(id).hidden = !shown; };
const text = (id, value) => { $(id).textContent = value; };
const number = new Intl.NumberFormat(undefined, { maximumFractionDigits: 1 });
const time = new Intl.DateTimeFormat(undefined, { hour: "numeric", minute: "2-digit", second: "2-digit" });
const cadence = 5_000;
const windowSeconds = 120;

let previous;
let history = [];

function bytes(value) {
  const units = ["B", "KiB", "MiB", "GiB", "TiB", "PiB", "EiB"];
  let unit = 0;
  while (value >= 1024 && unit < units.length - 1) {
    value /= 1024;
    unit++;
  }
  return `${number.format(value)} ${units[unit]}`;
}

function duration(seconds) {
  if (seconds < 1) return `${number.format(seconds * 1000)} ms`;
  return `${number.format(seconds)} s`;
}

function uptime(seconds) {
  if (seconds < 60) return `${Math.floor(seconds)}s`;
  const minutes = Math.floor(seconds / 60);
  if (minutes < 60) return `${minutes}m`;
  const hours = Math.floor(minutes / 60);
  return hours < 24 ? `${hours}h ${minutes % 60}m` : `${Math.floor(hours / 24)}d ${hours % 24}h`;
}

async function get(path, signal = AbortSignal.timeout(10_000)) {
  const result = await fetch(path, { signal });
  if (!result.ok) throw new Error(`HTTP ${result.status}`);
  return result.json();
}

function draw() {
  const canvas = $("history");
  const width = canvas.clientWidth;
  const height = canvas.clientHeight;
  const scale = window.devicePixelRatio || 1;
  canvas.width = width * scale;
  canvas.height = height * scale;
  const ctx = canvas.getContext("2d");
  ctx.scale(scale, scale);
  const css = getComputedStyle(canvas);
  const colors = {
    line: css.getPropertyValue("--line"),
    ink: css.getPropertyValue("--muted"),
    accent: css.getPropertyValue("--accent"),
  };
  const max = Math.max(1, ...history.map(sample => sample.rate));
  const top = 14;
  const bottom = height - 19;
  const left = Math.min(60, width / 4);
  const right = width - 8;
  const span = right - left;
  ctx.font = "11px system-ui";
  ctx.textAlign = "right";
  for (const fraction of [0, .5, 1]) {
    const y = bottom - (bottom - top) * fraction;
    ctx.strokeStyle = colors.line;
    ctx.beginPath();
    ctx.moveTo(left, y);
    ctx.lineTo(right, y);
    ctx.stroke();
    ctx.fillStyle = colors.ink;
    ctx.fillText(number.format(max * fraction), left - 7, y + 4);
  }
  ctx.fillText("Now", right, height - 3);
  ctx.textAlign = "left";
  ctx.fillText("2 min ago", left, height - 3);
  if (!history.length) return;
  const now = history.at(-1).time;
  ctx.strokeStyle = colors.accent;
  ctx.lineWidth = 2;
  ctx.beginPath();
  history.forEach(({ time: at, rate }, index) => {
    const x = right - span * (now - at) / windowSeconds;
    const y = bottom - (bottom - top) * rate / max;
    if (index) ctx.lineTo(x, y);
    else ctx.moveTo(x, y);
    if (history.length === 1) ctx.lineTo(x - 2, y);
  });
  ctx.stroke();
}

let latestRoutes = [];
let sampledAt;
let timer;
let generation = 0;
let pollController;
let paused = false;

function renderRoutes() {
  const filter = $("route-filter").value.trim().toLowerCase();
  const key = $("route-sort").value;
  const routes = latestRoutes.filter(route => route.route.toLowerCase().includes(filter)
    && (!$("errors-only").checked || route.serverErrors > 0));
  routes.sort((a, b) => (b[key] ?? Infinity) - (a[key] ?? Infinity) || a.route.localeCompare(b.route));
  text("routes-empty", latestRoutes.length ? "No matching routes." : "Waiting for API traffic…");
  const rows = document.createDocumentFragment();
  for (const route of routes) {
    const row = rows.appendChild(document.createElement("tr"));
    row.insertCell().textContent = route.route;
    row.insertCell().textContent = number.format(route.requests);
    row.insertCell().textContent = route.p95Seconds == null ? "> 10 s" : `≤ ${duration(route.p95Seconds)}`;
    row.insertCell().textContent = number.format(route.serverErrors);
  }
  $("route-rows").replaceChildren(rows);
  show("routes", routes.length > 0);
  show("routes-empty", routes.length === 0);
}

for (const id of ["route-filter", "errors-only", "route-sort"]) $(id).oninput = renderRoutes;

function trafficStatus(state) {
  text("traffic-status", sampledAt ? `${state} · Last sample ${sampledAt}` : state);
}

$("pause-traffic").onclick = () => {
  paused = !paused;
  generation++;
  clearTimeout(timer);
  pollController?.abort();
  previous = undefined;
  text("pause-traffic", paused ? "Resume" : "Pause");
  trafficStatus(paused ? "Paused" : "Connecting…");
  if (!paused) traffic();
};

async function traffic() {
  const version = generation;
  try {
    pollController = new AbortController();
    const signal = AbortSignal.any([pollController.signal, AbortSignal.timeout(10_000)]);
    const next = await get("/admin/traffic", signal);
    if (version !== generation) return;
    const elapsed = next.uptimeSeconds - (previous?.uptimeSeconds ?? next.uptimeSeconds);
    if (elapsed > 0 && next.requests >= previous.requests) {
      const requests = next.requests - previous.requests;
      const rate = requests / elapsed;
      text("rate", number.format(rate));
      text("latency", requests ? duration(Math.max(0, next.durationSeconds - previous.durationSeconds) / requests) : "—");
      text("errors", requests ? `${number.format(100 * (next.serverErrors - previous.serverErrors) / requests)}%` : "—");
      const incoming = bytes((next.requestBytes - previous.requestBytes) / elapsed);
      const outgoing = bytes((next.responseBytes - previous.responseBytes) / elapsed);
      text("throughput", `${incoming}/s · ${outgoing}/s`);
      history.push({ time: next.uptimeSeconds, rate });
      history = history.filter(sample => next.uptimeSeconds - sample.time <= windowSeconds);
    } else {
      history = [];
      for (const id of ["rate", "latency", "errors", "throughput"]) text(id, "—");
    }
    previous = next;
    text("build", `Version ${next.version} · Up ${uptime(next.uptimeSeconds)}`);
    sampledAt = time.format(new Date());
    trafficStatus("Live");
    show("faults", next.faultsActive);
    latestRoutes = next.routes;
    renderRoutes();
    draw();
  } catch {
    if (version !== generation) return;
    trafficStatus("Retrying…");
    previous = undefined;
  } finally {
    if (version === generation) timer = setTimeout(traffic, cadence);
  }
}

async function diagnostics() {
  $("refresh").disabled = true;
  text("system-status", "Reading database…");
  try {
    const data = await get("/admin/diagnostics");
    const counters = data.counters;
    const used = counters["quota.used_bytes"];
    const limit = counters["quota.limit_bytes"];
    text("database", data.database);
    text("schema", number.format(data.schemaVersion));
    text("users", number.format(counters.users));
    text("sessions", number.format(counters["sessions.live"]));
    text("orphans", number.format(counters.orphan_blobs));
    text("quota-label", `${bytes(used)} used of ${bytes(limit)} allocated`);
    text("quota-full", `${number.format(counters["quota.accounts_at_limit"])} at or above quota`);
    $("quota-bar").value = limit ? Math.min(used / limit, 1) : Number(used > 0);
    const rows = document.createDocumentFragment();
    for (const [label, value] of Object.entries(counters)) {
      const row = rows.appendChild(document.createElement("div"));
      row.appendChild(document.createElement("dt")).textContent = label;
      row.appendChild(document.createElement("dd")).textContent = number.format(value);
    }
    $("counters").replaceChildren(rows);
    show("system", true);
    text("system-status", `Sampled at ${time.format(new Date(data.sampledAt * 1000))}`);
  } catch {
    text("system-status", "Database snapshot unavailable. Refresh to try again.");
    show("system", false);
  } finally {
    $("refresh").disabled = false;
  }
}

const tokenKey = "psh-operator-token";
let operatorToken;
try { operatorToken = sessionStorage.getItem(tokenKey); } catch { /* Storage may be disabled. */ }
function rememberToken(value) {
  operatorToken = value;
  try {
    if (value) sessionStorage.setItem(tokenKey, value);
    else sessionStorage.removeItem(tokenKey);
  } catch { /* The current page can still unlock. */ }
}
$("paste-token").onclick = async () => {
  const input = $("token");
  try {
    const value = (await navigator.clipboard.readText()).trim();
    if (!value) throw new Error();
    input.value = value;
    text("accounts-status", "Token pasted. Select Unlock.");
  } catch {
    text("accounts-status", "Paste into the focused field with Ctrl+V or Command+V.");
  }
  input.focus();
};

function parseSize(input) {
  const match = /^\s*(\d+(?:\.\d+)?)\s*([kmgtp]?)i?b?\s*$/i.exec(input);
  if (!match) return null;
  const power = " kmgtp".indexOf((match[2] || " ").toLowerCase());
  return Math.round(Number(match[1]) * 1024 ** power);
}

async function operator(method, path, body) {
  const result = await fetch(path, {
    method,
    headers: {
      Authorization: `Bearer ${operatorToken ?? ""}`,
      ...(body ? { "Content-Type": "application/json" } : {}),
    },
    body: body ? JSON.stringify(body) : undefined,
    signal: AbortSignal.timeout(10_000),
  });
  if (result.status === 401 || result.status === 403) {
    rememberToken(null);
    showAccounts(false);
  }
  if (!result.ok) throw new Error((await result.text()) || `HTTP ${result.status}`);
  return result.status === 204 ? null : result.json();
}

function showAccounts(unlocked) {
  show("accounts", unlocked);
  show("unlock", !unlocked);
  if (!unlocked) $("account-rows").replaceChildren();
}

async function act(label, work) {
  text("accounts-status", `${label}…`);
  try {
    await work();
    text("accounts-status", `${label}: done`);
    await accounts();
    diagnostics();
  } catch (error) {
    text("accounts-status", `${label} failed: ${error.message}`);
  }
}

function accountRow(account) {
  const row = document.createElement("tr");
  const path = `/admin/accounts/${encodeURIComponent(account.username)}`;
  const name = row.insertCell();
  name.textContent = account.username;
  name.title = account.displayName;
  row.insertCell().textContent = bytes(account.usedBytes);
  row.insertCell().textContent = bytes(account.maxBytes);
  const status = row.insertCell();
  status.textContent = account.disabled ? "Disabled" : account.totp ? "Active · 2FA" : "Active";
  status.className = account.disabled ? "off" : "";
  const actions = row.insertCell().appendChild(document.createElement("div"));
  actions.className = "actions";
  const quota = actions.appendChild(document.createElement("input"));
  quota.value = bytes(account.maxBytes).replace(" ", "");
  quota.setAttribute("aria-label", `New quota for ${account.username}`);
  const save = actions.appendChild(document.createElement("button"));
  save.type = "button";
  save.textContent = "Set quota";
  save.addEventListener("click", () => {
    const maxBytes = parseSize(quota.value);
    if (maxBytes == null) {
      text("accounts-status", "Write a quota like 5GiB, 500MiB or 0.");
      return;
    }
    act(`Quota for ${account.username}`, () => operator("PUT", `${path}/quota`, { maxBytes }));
  });
  const toggle = actions.appendChild(document.createElement("button"));
  toggle.type = "button";
  toggle.textContent = account.disabled ? "Enable" : "Disable";
  toggle.addEventListener("click", () =>
    act(`${toggle.textContent} ${account.username}`, () =>
      operator("PUT", `${path}/disabled`, { disabled: !account.disabled })));
  const signOut = actions.appendChild(document.createElement("button"));
  signOut.type = "button";
  signOut.textContent = "Sign out";
  signOut.addEventListener("click", () =>
    act(`Sign out ${account.username}`, () => operator("POST", `${path}/sign-out`)));
  return row;
}

async function accounts() {
  const list = await operator("GET", "/admin/accounts");
  $("account-rows").replaceChildren(...list.map(accountRow));
  showAccounts(true);
}

$("unlock").addEventListener("submit", async event => {
  event.preventDefault();
  rememberToken($("token").value.trim());
  $("token").value = "";
  try {
    await accounts();
    text("accounts-status", "");
  } catch (error) {
    text("accounts-status", error.message);
  }
});
$("lock").addEventListener("click", () => {
  rememberToken(null);
  showAccounts(false);
  text("accounts-status", "");
});
if (operatorToken) accounts().catch(error => text("accounts-status", error.message));

$("refresh").addEventListener("click", diagnostics);
new ResizeObserver(draw).observe($("history"));
matchMedia("(prefers-color-scheme: dark)").addEventListener("change", draw);
traffic();
diagnostics();
