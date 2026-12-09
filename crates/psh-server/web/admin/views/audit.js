// The audit log of operator actions, and the effective configuration.

import { h, $ } from "../js/dom.js";
import { icon } from "../js/icons.js";
import { toast, errorText } from "../js/ui.js";
import { api, Locked, date, ago, pill, pageHeader, saveBlob } from "./common.js";
import { fact } from "./overview.js";

const ACTIONS = {
  "account.create": "Created account",
  "account.delete": "Deleted account",
  "account.quota": "Changed quota",
  "account.disable": "Disabled account",
  "account.enable": "Enabled account",
  "account.sign_out": "Signed out everywhere",
  "account.session.revoke": "Ended a session",
  "account.totp.enable": "Turned on two-factor",
  "account.totp.disable": "Removed two-factor",
  "invite.create": "Created invite",
  "invite.revoke": "Revoked invite",
  "account.signup": "Signed up with invite",
  "settings.update": "Changed settings",
  "plugin.install": "Installed plugin",
  "plugin.update": "Updated plugin",
  "plugin.enable": "Turned plugin on",
  "plugin.disable": "Turned plugin off",
  "plugin.remove": "Removed plugin",
  "plugin.repository.add": "Added plugin repository",
  "plugin.repository.remove": "Removed plugin repository",
};

export class Audit {
  constructor(app) {
    this.app = app;
    this.entries = [];
    this.next = null;
  }

  async render() {
    this.rows = h("tbody", { id: "audit-rows" });
    this.empty = h("p", { class: "empty", hidden: true });
    this.more = h("button", { type: "button", class: "btn secondary", text: "Load older entries", hidden: true, onclick: () => this.load(this.next) });
    this.filter = h("input", { type: "search", placeholder: "Filter by account, action or actor", "aria-label": "Filter the audit log", oninput: () => this.renderRows() });
    this.failures = h("input", { type: "checkbox", onchange: () => this.renderRows() });
    $("#main").replaceChildren(
      pageHeader("Audit log", "Every account, invite, settings and plugin change from the dashboard and the psh command. Entries are kept for 400 days.",
        h("button", { type: "button", class: "btn secondary", onclick: () => this.export() }, icon("download", { size: 16 }), h("span", { text: "Export CSV" }))),
      h("section", { class: "panel flush", "aria-label": "Audit log" },
        h("div", { class: "panel-header" }, h("div", { class: "toolbar" }, this.filter,
          h("label", { class: "check" }, this.failures, h("span", { text: "Failures only" })))),
        h("div", { class: "table-wrap" }, h("table", { class: "data-table" },
          h("thead", {}, h("tr", {},
            h("th", { scope: "col", text: "When" }), h("th", { scope: "col", text: "Action" }),
            h("th", { scope: "col", text: "Target" }), h("th", { scope: "col", text: "By" }), h("th", { scope: "col", text: "Result" }))),
          this.rows)),
        this.empty,
        h("div", { class: "panel-header" }, this.more)));
    this.entries = [];
    await this.load();
  }

  async load(before) {
    try {
      const page = await api("GET", `/admin/audit?limit=200${before ? `&before=${before}` : ""}`);
      this.entries.push(...page.entries);
      this.next = page.next ?? null;
      this.renderRows();
    } catch (error) {
      if (error instanceof Locked) return this.app.locked(error.message);
      this.empty.hidden = false;
      this.empty.textContent = errorText(error);
    }
  }

  renderRows() {
    const query = this.filter.value.trim().toLowerCase();
    const entries = this.entries.filter(entry => (!this.failures.checked || entry.outcome !== "ok")
      && (!query || [entry.action, ACTIONS[entry.action] ?? "", entry.target ?? "", entry.actor].some(value => value.toLowerCase().includes(query))));
    this.rows.replaceChildren(...entries.map(entry => h("tr", {},
      h("td", { title: date(entry.at), text: ago(entry.at) }),
      h("td", { text: ACTIONS[entry.action] ?? entry.action }),
      h("td", { class: entry.action.startsWith("invite") ? "mono" : "", text: entry.target ? (entry.action.startsWith("invite") ? entry.target.slice(0, 12) : entry.target) : "—" }),
      h("td", { text: entry.actor === "cli" ? "psh command" : entry.actor === "dashboard" ? "Dashboard" : entry.actor === "invite" ? "Invite link" : entry.actor }),
      h("td", {}, entry.outcome === "ok" ? pill("Done", "ok") : pill(entry.outcome, "bad")))));
    this.empty.hidden = entries.length > 0;
    this.empty.textContent = this.entries.length ? "No entry matches." : "Nothing recorded yet.";
    this.more.hidden = !this.next;
  }

  async export() {
    try {
      const response = await api("GET", "/admin/audit.csv", undefined, { raw: true });
      saveBlob(await response.blob(), "psh-audit-log.csv");
    } catch (error) {
      if (error instanceof Locked) return this.app.locked(error.message);
      toast(errorText(error), { kind: "error" });
    }
  }
}

export class Config {
  constructor(app) {
    this.app = app;
  }

  async render() {
    const body = h("div", { class: "stack" }, h("p", { class: "muted", text: "Loading…" }));
    $("#main").replaceChildren(
      pageHeader("Configuration", "What this server runs with. Change the config file or PSH_* environment variables and restart to apply."),
      body);
    try {
      const [health, config] = await Promise.all([
        api("GET", "/admin/health"),
        api("GET", "/admin/config", undefined, { raw: true }).then(response => response.text()),
      ]);
      this.app.health = health;
      body.replaceChildren(
        h("section", { class: "panel" },
          h("div", { class: "panel-header" }, h("h2", { text: "Instance" })),
          h("dl", { class: "facts" },
            fact("Version", health.version),
            fact("Address domain", health.domain),
            fact("Public URL", health.publicUrl ?? "Follows each request’s Host header"),
            fact("Database", health.database.label),
            fact("Block storage", health.blobs),
            fact("Outbound email", health.smtp ?? "Not configured"),
            fact("Mail intake (LMTP)", health.lmtp ?? "Off"),
            fact("Dashboard on the API port", health.publicDashboard ? "On (metrics.dashboard_public)" : "Off"))),
        h("section", { class: "panel" },
          h("div", { class: "panel-header" }, h("div", {}, h("h2", { text: "Effective configuration" }),
            h("p", { text: "Passwords, keys and database URLs are redacted." }))),
          h("pre", { class: "config", tabIndex: 0, "aria-label": "Effective configuration", text: config })));
    } catch (error) {
      if (error instanceof Locked) return this.app.locked(error.message);
      body.replaceChildren(h("p", { class: "form-error", text: errorText(error) }));
    }
  }
}
