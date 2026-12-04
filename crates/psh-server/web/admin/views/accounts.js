// Accounts: search, sort, details and every operator action.

import { h, $ } from "../js/dom.js";
import { icon } from "../js/icons.js";
import { toast, modal, field, confirmAction, openMenu, errorText } from "../js/ui.js";
import { api, Locked, bytes, parseSize, date, ago, pill, meter, pageHeader, number } from "./common.js";
import { fact } from "./overview.js";

const SORTS = {
  username: (a, b) => a.username.localeCompare(b.username),
  used: (a, b) => b.usedBytes - a.usedBytes,
  created: (a, b) => b.createdAt - a.createdAt,
};

export class Accounts {
  constructor(app) {
    this.app = app;
    this.list = [];
    this.query = "";
    this.filter = "all";
    this.sortKey = "username";
  }

  async render() {
    const main = $("#main");
    this.search = h("input", { type: "search", placeholder: "Search by name or address", "aria-label": "Search accounts", value: this.query,
      oninput: () => { this.query = this.search.value; this.renderRows(); } });
    const filters = h("div", { class: "segmented", role: "group", "aria-label": "Show" },
      ...[["all", "All"], ["active", "Active"], ["disabled", "Disabled"], ["totp", "With 2FA"]].map(([value, label]) =>
        h("button", { type: "button", "aria-pressed": String(this.filter === value), text: label, onclick: event => {
          this.filter = value;
          for (const button of filters.children) button.setAttribute("aria-pressed", String(button === event.currentTarget));
          this.renderRows();
        } })));
    this.count = h("span", { class: "count", role: "status" });
    this.rows = h("tbody", { id: "account-rows" });
    this.empty = h("p", { class: "empty", hidden: true });
    this.head = h("tr");
    main.replaceChildren(
      pageHeader("Accounts", "Quota changes apply at once. Disabling an account or signing it out ends every session.",
        h("a", { class: "btn primary", href: "#/invites" }, icon("plus", { size: 16 }), h("span", { text: "Invite someone" }))),
      h("section", { class: "panel flush", "aria-label": "Accounts" },
        h("div", { class: "panel-header" }, h("div", { class: "toolbar" }, this.search, filters), this.count),
        h("div", { class: "table-wrap" }, h("table", { class: "data-table" }, h("thead", {}, this.head), this.rows)),
        this.empty));
    this.renderHead();
    await this.load();
  }

  renderHead() {
    const sortable = (key, label, className = "") => {
      const sorted = this.sortKey === key;
      return h("th", { scope: "col", class: className, "aria-sort": sorted ? (key === "username" ? "ascending" : "descending") : "none" },
        h("button", { type: "button", class: "sort", onclick: () => { this.sortKey = key; this.renderHead(); this.renderRows(); } },
          label, sorted ? icon("chevron-down", { size: 14 }) : null));
    };
    this.head.replaceChildren(
      sortable("username", "Account"),
      sortable("used", "Storage"),
      sortable("created", "Created", "hide-narrow"),
      h("th", { scope: "col", text: "Status" }),
      h("th", { scope: "col", class: "actions-cell" }, h("span", { class: "sr-only", text: "Actions" })));
  }

  async load() {
    try {
      this.list = await api("GET", "/admin/accounts");
      this.renderRows();
    } catch (error) {
      if (error instanceof Locked) return this.app.locked(error.message);
      this.empty.hidden = false;
      this.empty.textContent = errorText(error);
    }
  }

  visible() {
    const query = this.query.trim().toLowerCase();
    return this.list
      .filter(account => !query || [account.username, account.displayName, account.email].some(value => value.toLowerCase().includes(query)))
      .filter(account => this.filter === "all" || (this.filter === "disabled" ? account.disabled
        : this.filter === "active" ? !account.disabled : account.totp))
      .sort(SORTS[this.sortKey]);
  }

  renderRows() {
    const accounts = this.visible();
    this.rows.replaceChildren(...accounts.map(account => this.row(account)));
    this.count.textContent = accounts.length === this.list.length ? `${number.format(this.list.length)} accounts`
      : `${number.format(accounts.length)} of ${number.format(this.list.length)}`;
    this.empty.hidden = accounts.length > 0;
    this.empty.textContent = this.list.length ? "No account matches." : "No accounts yet. Invite someone, or run psh user create.";
  }

  row(account) {
    const more = h("button", { type: "button", class: "btn icon-only ghost", "aria-label": `Actions for ${account.username}`, "aria-haspopup": "menu",
      onclick: event => { event.stopPropagation(); this.menu(account, event.currentTarget); } }, icon("more"));
    const row = h("tr", { class: "clickable", tabIndex: 0, onclick: () => this.details(account.username),
      onkeydown: event => { if (event.key === "Enter" && event.target === row) this.details(account.username); } },
      h("td", {}, h("div", { class: "cell-title" }, h("strong", { text: account.username }), h("span", { text: account.email }))),
      h("td", {}, h("div", { class: "usage" }, meter(account.usedBytes, account.maxBytes),
        h("span", { text: `${bytes(account.usedBytes)} of ${bytes(account.maxBytes)}` }))),
      h("td", { class: "hide-narrow", text: date(account.createdAt) }),
      h("td", {}, account.disabled ? pill("Disabled", "bad") : pill("Active", "ok"), " ", account.totp ? pill("2FA", "info") : null),
      h("td", { class: "actions-cell" }, more));
    return row;
  }

  menu(account, anchor) {
    openMenu(anchor, [
      { label: "Details", icon: "info", run: () => this.details(account.username) },
      { label: "Change quota", icon: "cloud", run: () => this.quota(account) },
      { label: "Sign out everywhere", icon: "logout", run: () => this.signOut(account) },
      account.totp ? { label: "Remove two-factor", icon: "shield", run: () => this.resetTotp(account) } : null,
      "-",
      { label: account.disabled ? "Enable account" : "Disable account", icon: account.disabled ? "check" : "ban", run: () => this.toggle(account) },
      { label: "Delete account…", icon: "trash", danger: true, run: () => this.remove(account) },
    ].filter(Boolean), { label: `Actions for ${account.username}` });
  }

  path(account) {
    return `/admin/accounts/${encodeURIComponent(account.username)}`;
  }

  async act(message, work) {
    try {
      await work();
      toast(message, { kind: "success" });
      await this.load();
      return true;
    } catch (error) {
      if (error instanceof Locked) return this.app.locked(error.message);
      toast(errorText(error), { kind: "error" });
      return false;
    }
  }

  quota(account) {
    const input = h("input", { type: "text", value: bytes(account.maxBytes).replace(" ", ""), required: true, spellcheck: false, autocomplete: "off" });
    return modal({
      title: `Quota for ${account.username}`,
      description: `${bytes(account.usedBytes)} in use. A quota below that blocks new uploads but keeps existing files.`,
      submit: "Save quota",
      content: [field("Quota", input, "For example 50GiB, 500MiB or 0.")],
      action: async () => {
        const maxBytes = parseSize(input.value);
        if (maxBytes == null) throw "Write a size like 50GiB, 500MiB or 0.";
        await api("PUT", `${this.path(account)}/quota`, { maxBytes });
        toast(`Quota for ${account.username} is now ${bytes(maxBytes)}.`, { kind: "success" });
        await this.load();
        return true;
      },
    });
  }

  signOut(account) {
    return confirmAction({
      title: `Sign ${account.username} out everywhere?`,
      message: "Every app and browser has to sign in again. Files are not affected.",
      submit: "Sign out", danger: false,
      action: async () => {
        const result = await api("POST", `${this.path(account)}/sign-out`);
        toast(`Ended ${number.format(result.sessions)} sessions for ${account.username}.`, { kind: "success" });
        return true;
      },
    });
  }

  resetTotp(account) {
    return confirmAction({
      title: `Remove two-factor from ${account.username}?`,
      message: "They will sign in with the password alone until a new authenticator is set up. Do this only after verifying who asked.",
      submit: "Remove two-factor",
      action: async () => {
        await api("DELETE", `${this.path(account)}/totp`);
        toast(`Two-factor removed from ${account.username}.`, { kind: "success" });
        await this.load();
        return true;
      },
    });
  }

  toggle(account) {
    if (account.disabled) return this.act(`${account.username} can sign in again.`, () => api("PUT", `${this.path(account)}/disabled`, { disabled: false }));
    return confirmAction({
      title: `Disable ${account.username}?`,
      message: "They are signed out everywhere and cannot sign in. Their files and public links stay until you delete the account.",
      submit: "Disable account",
      action: async () => {
        await api("PUT", `${this.path(account)}/disabled`, { disabled: true });
        toast(`${account.username} is disabled.`, { kind: "success" });
        await this.load();
        return true;
      },
    });
  }

  remove(account) {
    const input = h("input", { type: "text", autocomplete: "off", spellcheck: false, required: true });
    return modal({
      title: `Delete ${account.username}?`,
      description: `This permanently deletes the account, its ${bytes(account.usedBytes)} of files, its shares and public links, and its mail. It cannot be undone.`,
      submit: "Delete account", danger: true,
      content: [field(`Type ${account.username} to confirm`, input)],
      action: async () => {
        if (input.value.trim().toLowerCase() !== account.username) throw "The name does not match.";
        await api("DELETE", this.path(account), { confirm: input.value.trim() });
        toast(`${account.username} was deleted.`, { kind: "success" });
        await this.load();
        return true;
      },
    });
  }

  async details(username) {
    let detail;
    try {
      detail = await api("GET", `/admin/accounts/${encodeURIComponent(username)}`);
    } catch (error) {
      if (error instanceof Locked) return this.app.locked(error.message);
      return toast(errorText(error), { kind: "error" });
    }
    const sessions = h("div", { class: "session-list" });
    const renderSessions = () => {
      sessions.replaceChildren(...(detail.sessions.length ? detail.sessions.map(session => h("div", {},
        h("div", {},
          h("strong", { text: client(session) }),
          h("span", { text: `Signed in ${date(session.createdAt)} · last active ${ago(session.lastSeenAt)}${session.awaitingSecondFactor ? " · waiting for two-factor code" : ""}` })),
        h("button", { type: "button", class: "btn secondary small", text: "End", "aria-label": `End session ${session.uid}`, onclick: async event => {
          event.currentTarget.disabled = true;
          try {
            await api("DELETE", `/admin/accounts/${encodeURIComponent(username)}/sessions/${encodeURIComponent(session.uid)}`);
            detail.sessions = detail.sessions.filter(other => other.uid !== session.uid);
            renderSessions();
            toast("Session ended.", { kind: "success" });
          } catch (error) {
            toast(errorText(error), { kind: "error" });
          }
        } })))
        : [h("p", { class: "muted", text: "Not signed in anywhere." })]));
    };
    renderSessions();
    const account = detail;
    const closeAnd = run => event => { event.currentTarget.closest("dialog").close(); run(); };
    await modal({
      title: account.displayName && account.displayName !== account.username ? `${account.displayName} (${account.username})` : account.username,
      description: account.email,
      size: "drawer", cancel: null, submit: "Close",
      content: [
        h("div", { class: "detail-grid" },
          h("dl", { class: "facts" },
            fact("Status", account.disabled ? pill("Disabled", "bad") : pill("Active", "ok")),
            fact("Two-factor", account.totp ? pill("On", "info") : pill("Off")),
            fact("Created", date(account.createdAt))),
          h("div", { class: "usage" },
            h("strong", { text: `${bytes(account.usedBytes)} of ${bytes(account.maxBytes)}` }),
            meter(account.usedBytes, account.maxBytes),
            h("button", { type: "button", class: "btn secondary small", text: "Change quota", onclick: closeAnd(() => this.quota(account)) }))),
        h("h3", { text: `Sessions (${detail.sessions.length})` }),
        sessions,
        h("section", { class: "panel danger-zone" },
          h("div", { class: "setting" }, h("div", {}, h("strong", { text: "Sign out everywhere" }), h("span", { text: "Ends every session." })),
            h("button", { type: "button", class: "btn secondary small", text: "Sign out", onclick: closeAnd(() => this.signOut(account)) })),
          account.totp ? h("div", { class: "setting" }, h("div", {}, h("strong", { text: "Remove two-factor" }), h("span", { text: "For a lost authenticator." })),
            h("button", { type: "button", class: "btn secondary small", text: "Remove", onclick: closeAnd(() => this.resetTotp(account)) })) : null,
          h("div", { class: "setting" }, h("div", {}, h("strong", { text: account.disabled ? "Enable account" : "Disable account" }),
            h("span", { text: account.disabled ? "Lets them sign in again." : "Blocks sign-in and keeps the data." })),
          h("button", { type: "button", class: "btn secondary small", text: account.disabled ? "Enable" : "Disable", onclick: closeAnd(() => this.toggle(account)) })),
          h("div", { class: "setting" }, h("div", {}, h("strong", { text: "Delete account" }), h("span", { text: "Removes everything. Cannot be undone." })),
            h("button", { type: "button", class: "btn danger small", text: "Delete…", onclick: closeAnd(() => this.remove(account)) }))),
      ],
    });
  }
}

/// A readable client name from the app version and user agent.
function client(session) {
  const app = session.appVersion?.split("@")[0] ?? "";
  const agent = session.userAgent ?? "";
  const browser = /Firefox\//.test(agent) ? "Firefox" : /Edg\//.test(agent) ? "Edge" : /Chrome\//.test(agent) ? "Chrome"
    : /Safari\//.test(agent) ? "Safari" : "";
  const os = /Windows/.test(agent) ? "Windows" : /Mac OS X|Macintosh/.test(agent) ? "macOS" : /Android/.test(agent) ? "Android"
    : /iPhone|iPad/.test(agent) ? "iOS" : /Linux/.test(agent) ? "Linux" : "";
  const where = [browser, os].filter(Boolean).join(" on ");
  return [app || "Unknown app", where].filter(Boolean).join(" · ");
}
