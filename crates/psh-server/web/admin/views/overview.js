// Live traffic, routes, the database snapshot and job health.

import { h, $ } from "../js/dom.js";
import { icon } from "../js/icons.js";
import { toast, errorText } from "../js/ui.js";
import { api, Locked, number, bytes, duration, uptime, clock, ago, pill, meter, pageHeader, saveBlob } from "./common.js";

const CADENCE = 5_000;
const WINDOW = 120;
const JOB_LABELS = {
  session_purge: "Expired session cleanup",
  event_prune: "Old event cleanup",
  audit_prune: "Old audit entry cleanup",
  block_sweep: "Deleted block cleanup",
  invite_mail: "Invite email",
  trash_retention: "Expired trash cleanup",
  backup: "Scheduled backup",
};

export class Overview {
  constructor(app) {
    this.app = app;
    this.previous = undefined;
    this.history = [];
    this.routes = [];
    this.timer = undefined;
    this.paused = false;
    this.generation = 0;
  }

  async render() {
    const main = $("#main");
    this.stats = {
      rate: h("dd", { text: "—" }), latency: h("dd", { text: "—" }),
      errors: h("dd", { text: "—" }), throughput: h("dd", { text: "—" }),
    };
    this.canvas = h("canvas", { class: "chart", role: "img", "aria-label": "Requests per second over the last 2 minutes" });
    this.status = h("span", { class: "muted small", role: "status", text: "Connecting…" });
    this.pause = h("button", { type: "button", class: "btn secondary small", text: "Pause", onclick: () => this.togglePause() });
    this.filter = h("input", { type: "search", placeholder: "Filter routes", "aria-label": "Filter routes", oninput: () => this.renderRoutes() });
    this.sort = h("select", { "aria-label": "Sort routes by", onchange: () => this.renderRoutes() },
      h("option", { value: "requests", text: "Most requests" }),
      h("option", { value: "p95Seconds", text: "Slowest (P95)" }),
      h("option", { value: "serverErrors", text: "Most 5xx" }));
    this.routeBody = h("tbody");
    this.routeEmpty = h("p", { class: "empty", text: "Waiting for API traffic…" });
    this.system = h("div", { class: "stack" }, h("p", { class: "muted", text: "Reading database…" }));
    this.health = h("div", { class: "stack" }, h("p", { class: "muted", text: "Checking…" }));
    const prometheus = h("a", { class: "btn secondary", href: "/metrics", target: "_blank", rel: "noopener" }, icon("external", { size: 16 }), h("span", { text: "Prometheus" }));
    this.prometheus = prometheus;
    main.replaceChildren(
      pageHeader("Overview", "Live traffic and the state of this instance.", prometheus),
      h("dl", { class: "tiles" },
        tile("Requests / second", this.stats.rate),
        tile("Mean latency", this.stats.latency),
        tile("HTTP 5xx", this.stats.errors),
        tile("Traffic in / out", this.stats.throughput)),
      h("section", { class: "panel", "aria-labelledby": "traffic-title" },
        h("div", { class: "panel-header" }, h("h2", { id: "traffic-title", text: "Request rate" }), h("div", { class: "toolbar" }, this.status, this.pause)),
        this.canvas),
      h("div", { class: "columns" },
        h("section", { class: "panel flush", "aria-labelledby": "routes-title" },
          h("div", { class: "panel-header" }, h("div", {}, h("h2", { id: "routes-title", text: "API routes" }), h("p", { text: "Since startup" })),
            h("div", { class: "toolbar" }, this.filter, this.sort)),
          h("div", { class: "table-wrap" }, h("table", { class: "data-table", id: "routes" },
            h("thead", {}, h("tr", {}, h("th", { scope: "col", text: "Route" }), h("th", { scope: "col", class: "num", text: "Requests" }),
              h("th", { scope: "col", class: "num", text: "P95" }), h("th", { scope: "col", class: "num", text: "5xx" }))),
            this.routeBody)),
          this.routeEmpty),
        h("div", { class: "stack" },
          h("section", { class: "panel", "aria-labelledby": "health-title" },
            h("div", { class: "panel-header" }, h("h2", { id: "health-title", text: "Health" })), this.health),
          h("section", { class: "panel", "aria-labelledby": "system-title" },
            h("div", { class: "panel-header" }, h("h2", { id: "system-title", text: "System snapshot" }),
              h("div", { class: "toolbar" },
                h("button", { type: "button", class: "btn ghost small", onclick: () => this.diagnostics() }, icon("refresh", { size: 16 }), h("span", { text: "Refresh" })),
                h("button", { type: "button", class: "btn ghost small", onclick: () => this.download() }, icon("download", { size: 16 }), h("span", { text: "Download" })))),
            this.system))));
    this.resize = new ResizeObserver(() => this.draw());
    this.resize.observe(this.canvas);
    this.start();
    await Promise.all([this.diagnostics(), this.healthCheck()]);
  }

  leave() {
    this.generation++;
    clearTimeout(this.timer);
    this.resize?.disconnect();
  }

  start() {
    this.generation++;
    clearTimeout(this.timer);
    this.previous = undefined;
    this.traffic(this.generation);
  }

  togglePause() {
    this.paused = !this.paused;
    this.pause.textContent = this.paused ? "Resume" : "Pause";
    if (this.paused) {
      this.generation++;
      clearTimeout(this.timer);
      this.status.textContent = "Paused";
    } else {
      this.start();
    }
  }

  async traffic(generation) {
    try {
      const next = await api("GET", "/admin/traffic");
      if (generation !== this.generation) return;
      const previous = this.previous;
      const elapsed = next.uptimeSeconds - (previous?.uptimeSeconds ?? next.uptimeSeconds);
      if (previous && elapsed > 0 && next.requests >= previous.requests) {
        const requests = next.requests - previous.requests;
        const rate = requests / elapsed;
        this.stats.rate.textContent = number.format(rate);
        this.stats.latency.textContent = requests ? duration(Math.max(0, next.durationSeconds - previous.durationSeconds) / requests) : "—";
        this.stats.errors.textContent = requests ? `${number.format(100 * (next.serverErrors - previous.serverErrors) / requests)}%` : "—";
        this.stats.throughput.textContent = `${bytes((next.requestBytes - previous.requestBytes) / elapsed)}/s · ${bytes((next.responseBytes - previous.responseBytes) / elapsed)}/s`;
        this.history.push({ time: next.uptimeSeconds, rate });
        this.history = this.history.filter(sample => next.uptimeSeconds - sample.time <= WINDOW);
      }
      this.previous = next;
      $("#build").textContent = `Version ${next.version} · up ${uptime(next.uptimeSeconds)}`;
      $("#faults").hidden = !next.faultsActive;
      this.status.textContent = `Live · ${clock(new Date())}`;
      this.routes = next.routes;
      this.renderRoutes();
      this.draw();
    } catch (error) {
      if (generation !== this.generation) return;
      if (error instanceof Locked) {
        this.app.locked(error.message);
        return;
      }
      this.status.textContent = "Reconnecting…";
      this.previous = undefined;
    }
    if (generation === this.generation) this.timer = setTimeout(() => this.traffic(generation), CADENCE);
  }

  renderRoutes() {
    const filter = this.filter.value.trim().toLowerCase();
    const key = this.sort.value;
    const routes = this.routes.filter(route => route.route.toLowerCase().includes(filter));
    routes.sort((a, b) => (b[key] ?? Infinity) - (a[key] ?? Infinity) || a.route.localeCompare(b.route));
    this.routeBody.replaceChildren(...routes.map(route => h("tr", {},
      h("td", { class: "mono", text: route.route }),
      h("td", { class: "num", text: number.format(route.requests) }),
      h("td", { class: "num", text: route.p95Seconds == null ? "> 10 s" : `≤ ${duration(route.p95Seconds)}` }),
      h("td", { class: "num" }, route.serverErrors ? pill(number.format(route.serverErrors), "bad") : "0"))));
    this.routeEmpty.hidden = routes.length > 0;
    this.routeEmpty.textContent = this.routes.length ? "No matching routes." : "Waiting for API traffic…";
  }

  draw() {
    const canvas = this.canvas;
    if (!canvas?.isConnected) return;
    const width = canvas.clientWidth;
    const height = canvas.clientHeight;
    const scale = window.devicePixelRatio || 1;
    canvas.width = width * scale;
    canvas.height = height * scale;
    const ctx = canvas.getContext("2d");
    ctx.scale(scale, scale);
    const line = color("--border");
    const ink = color("--text-muted");
    const accent = color("--primary");
    const max = Math.max(1, ...this.history.map(sample => sample.rate));
    const top = 10, bottom = height - 20, left = Math.min(52, width / 4), right = width - 4, span = right - left;
    ctx.font = "11px system-ui";
    ctx.textAlign = "right";
    for (const fraction of [0, 0.5, 1]) {
      const y = bottom - (bottom - top) * fraction;
      ctx.strokeStyle = line;
      ctx.beginPath();
      ctx.moveTo(left, y);
      ctx.lineTo(right, y);
      ctx.stroke();
      ctx.fillStyle = ink;
      ctx.fillText(number.format(max * fraction), left - 8, y + 4);
    }
    ctx.fillText("Now", right, height - 4);
    ctx.textAlign = "left";
    ctx.fillText("2 min ago", left, height - 4);
    if (!this.history.length) return;
    const now = this.history.at(-1).time;
    const points = this.history.map(({ time, rate }) => [right - span * (now - time) / WINDOW, bottom - (bottom - top) * rate / max]);
    ctx.beginPath();
    points.forEach(([x, y], index) => (index ? ctx.lineTo(x, y) : ctx.moveTo(x, y)));
    ctx.lineTo(points.at(-1)[0], bottom);
    ctx.lineTo(points[0][0], bottom);
    ctx.closePath();
    ctx.globalAlpha = 0.12;
    ctx.fillStyle = accent;
    ctx.fill();
    ctx.globalAlpha = 1;
    ctx.strokeStyle = accent;
    ctx.lineWidth = 2;
    ctx.beginPath();
    points.forEach(([x, y], index) => (index ? ctx.lineTo(x, y) : ctx.moveTo(x, y)));
    if (points.length === 1) ctx.lineTo(points[0][0] - 2, points[0][1]);
    ctx.stroke();
  }

  async diagnostics() {
    try {
      const data = await api("GET", "/admin/diagnostics");
      this.snapshot = data;
      const counters = data.counters;
      const used = counters["quota.used_bytes"];
      const limit = counters["quota.limit_bytes"];
      const all = h("dl", { class: "facts" }, ...Object.entries(counters).map(([label, value]) => fact(label, number.format(value))));
      this.system.replaceChildren(
        h("dl", { class: "facts" },
          fact("Database", data.database),
          fact("Schema version", number.format(data.schemaVersion)),
          fact("Accounts", number.format(counters.users)),
          fact("Signed-in sessions", number.format(counters["sessions.live"])),
          fact("Blocks awaiting cleanup", number.format(counters.orphan_blobs))),
        h("div", { class: "usage" },
          h("strong", { text: `${bytes(used)} used of ${bytes(limit)} allocated` }),
          meter(used, limit),
          h("span", { text: `${number.format(counters["quota.accounts_at_limit"])} accounts at or above quota · sampled ${clock(new Date(data.sampledAt * 1000))}` })),
        h("details", {}, h("summary", { text: "All counters" }), all));
    } catch (error) {
      if (error instanceof Locked) return this.app.locked(error.message);
      this.system.replaceChildren(h("p", { class: "form-error", text: "The database snapshot is unavailable. Refresh to try again." }));
    }
  }

  download() {
    if (!this.snapshot) return toast("Wait for the snapshot first.");
    saveBlob(new Blob([JSON.stringify(this.snapshot, null, 2)], { type: "application/json" }), "psh-system-snapshot.json");
  }

  async healthCheck() {
    if (!this.app.unlocked()) {
      this.health.replaceChildren(h("p", { class: "muted" }, "Unlock the dashboard to see job and service health. ",
        h("a", { href: "#/accounts", text: "Unlock" })));
      return;
    }
    try {
      const health = await api("GET", "/admin/health");
      this.app.health = health;
      this.prometheus.hidden = health.mount !== "local";
      const jobs = Object.entries(health.jobs);
      this.health.replaceChildren(
        h("dl", { class: "facts" },
          fact("Database", h("span", {}, pill(health.database.ok ? "Reachable" : "Unreachable", health.database.ok ? "ok" : "bad"),
            ` ${number.format(health.database.latencyMs)} ms`)),
          fact("Block storage", health.blobs),
          fact("Outbound email", health.smtp ? pill(health.smtp, "ok") : pill("Not configured")),
          fact("Mail intake (LMTP)", health.lmtp ? pill(health.lmtp, "ok") : pill("Off")),
          fact("Dashboard on the API port", health.publicDashboard ? pill("On", "warn") : pill("Off"))),
        jobs.length
          ? h("dl", { class: "facts" }, ...jobs.map(([name, run]) => fact(JOB_LABELS[name] ?? name,
            h("span", { title: run.lastFailure ? `Last failure ${ago(run.lastFailure)}` : "" },
              pill(run.ok ? "OK" : "Failed", run.ok ? "ok" : "bad"), ` ${ago(run.lastRun)}`))))
          : h("p", { class: "muted small", text: "Background jobs report here after their first run." }));
    } catch (error) {
      this.health.replaceChildren(h("p", { class: "form-error", text: errorText(error) }));
    }
  }
}

/// The computed colour of a token. Tokens use `light-dark()`, which a
/// canvas cannot parse, so resolve them through an element.
function color(token) {
  const probe = h("span", { hidden: true });
  probe.style.color = `var(${token})`;
  document.body.append(probe);
  const value = getComputedStyle(probe).color;
  probe.remove();
  return value;
}

function tile(label, value) {
  return h("div", { class: "tile" }, h("dt", { text: label }), value);
}

export function fact(label, value) {
  return h("div", {}, h("dt", { text: label }), h("dd", {}, value));
}
