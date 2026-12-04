// Invites: one-time sign-up links.

import { h, $ } from "../js/dom.js";
import { icon } from "../js/icons.js";
import { toast, modal, field, confirmAction, errorText } from "../js/ui.js";
import { api, Locked, bytes, parseSize, date, ago, pill, pageHeader } from "./common.js";

const EXPIRY = [["1 day", 86_400], ["3 days", 3 * 86_400], ["7 days", 7 * 86_400], ["30 days", 30 * 86_400], ["90 days", 90 * 86_400]];
const STATES = { open: ["Open", "ok"], used: ["Used", "info"], expired: ["Expired", ""] };

export class Invites {
  constructor(app) {
    this.app = app;
    this.list = [];
    this.showClosed = false;
  }

  async render() {
    this.rows = h("tbody", { id: "invite-rows" });
    this.empty = h("p", { class: "empty", hidden: true });
    this.count = h("span", { class: "count", role: "status" });
    const closed = h("label", { class: "check" },
      h("input", { type: "checkbox", checked: this.showClosed, onchange: event => { this.showClosed = event.target.checked; this.renderRows(); } }),
      h("span", { text: "Show used and expired" }));
    $("#main").replaceChildren(
      pageHeader("Invites", "Each link creates one account. The person who opens it chooses a username and password; the server never sees the password.",
        h("button", { type: "button", class: "btn primary", onclick: () => this.create() }, icon("plus", { size: 16 }), h("span", { text: "New invite" }))),
      h("section", { class: "panel flush", "aria-label": "Invites" },
        h("div", { class: "panel-header" }, h("div", { class: "toolbar" }, closed), this.count),
        h("div", { class: "table-wrap" }, h("table", { class: "data-table" },
          h("thead", {}, h("tr", {},
            h("th", { scope: "col", text: "Invite" }), h("th", { scope: "col", text: "Quota" }),
            h("th", { scope: "col", text: "Expires" }), h("th", { scope: "col", text: "Status" }),
            h("th", { scope: "col", class: "actions-cell" }, h("span", { class: "sr-only", text: "Actions" })))),
          this.rows)),
        this.empty));
    if (!this.app.health) api("GET", "/admin/health").then(health => { this.app.health = health; }, () => {});
    await this.load();
  }

  async load() {
    try {
      this.list = await api("GET", "/admin/invites");
      this.renderRows();
    } catch (error) {
      if (error instanceof Locked) return this.app.locked(error.message);
      this.empty.hidden = false;
      this.empty.textContent = errorText(error);
    }
  }

  renderRows() {
    const invites = this.list.filter(invite => this.showClosed || invite.state === "open");
    this.rows.replaceChildren(...invites.map(invite => {
      const [label, kind] = STATES[invite.state] ?? [invite.state, ""];
      return h("tr", {},
        h("td", {}, h("div", { class: "cell-title" }, h("strong", { class: "mono", text: invite.id.slice(0, 12) }),
          h("span", { text: `Created ${date(invite.createdAt)}` }))),
        h("td", { text: bytes(invite.maxBytes) }),
        h("td", { text: invite.state === "open" ? `${date(invite.expiresAt)} (${ago(invite.expiresAt)})` : date(invite.expiresAt) }),
        h("td", {}, pill(label, kind), invite.usedBy ? h("span", { class: "muted small", text: ` by ${invite.usedBy}` }) : null),
        h("td", { class: "actions-cell" },
          h("button", { type: "button", class: "btn secondary small", text: invite.state === "open" ? "Revoke" : "Remove",
            "aria-label": `${invite.state === "open" ? "Revoke" : "Remove"} invite ${invite.id.slice(0, 12)}`, onclick: () => this.revoke(invite) })));
    }));
    const open = this.list.filter(invite => invite.state === "open").length;
    this.count.textContent = `${open} open · ${this.list.length} total`;
    this.empty.hidden = invites.length > 0;
    this.empty.textContent = this.list.length ? "No open invites." : "No invites yet.";
  }

  create() {
    const smtp = this.app.health?.smtp;
    const quota = h("input", { type: "text", placeholder: "Instance default", autocomplete: "off", spellcheck: false });
    const expiry = h("select", {}, ...EXPIRY.map(([label, seconds]) => h("option", { value: seconds, text: label, selected: seconds === 7 * 86_400 })));
    const email = h("input", { type: "email", autocomplete: "off", placeholder: "name@example.com", disabled: this.app.health && !smtp });
    return modal({
      title: "New invite",
      description: "The link is shown once. Send it over a channel you trust.",
      submit: "Create invite",
      content: [
        field("Storage quota", quota, "For example 50GiB. Leave empty for the instance default."),
        field("Link expires after", expiry),
        field("Send by email (optional)", email, this.app.health && !smtp
          ? "Configure [smtp] on the server to send invites by email."
          : "Leave empty to copy the link yourself."),
      ],
      action: async () => {
        let maxBytes;
        if (quota.value.trim()) {
          maxBytes = parseSize(quota.value);
          if (maxBytes == null) throw "Write a size like 50GiB or 500MiB.";
        }
        const created = await api("POST", "/admin/invites", {
          maxBytes, expiresInSeconds: Number(expiry.value), email: email.value.trim() || undefined,
        });
        await this.load();
        if (created.emailed) toast(`Invite sent to ${email.value.trim()}.`, { kind: "success" });
        else requestAnimationFrame(() => this.showLink(created));
        return created;
      },
    });
  }

  showLink(created) {
    const input = h("input", { type: "text", value: created.url, readOnly: true, "aria-label": "Invite link" });
    const copy = h("button", { type: "button", class: "btn primary", onclick: async () => {
      try {
        await navigator.clipboard.writeText(created.url);
        copy.lastElementChild.textContent = "Copied";
      } catch {
        input.select();
        toast("Press Ctrl+C or Command+C to copy.");
      }
    } }, icon("copy", { size: 16 }), h("span", { text: "Copy" }));
    return modal({
      title: "Invite created",
      description: `For ${bytes(created.maxBytes)} of storage, open until ${date(created.expiresAt)}. This is the only time the link is shown.`,
      cancel: null, submit: "Done",
      content: [h("div", { class: "link-result" }, input, copy)],
      initialFocus: () => copy,
    });
  }

  revoke(invite) {
    const open = invite.state === "open";
    return confirmAction({
      title: open ? "Revoke this invite?" : "Remove this invite?",
      message: open ? "The link stops working at once." : "It disappears from this list. Accounts made with it are not affected.",
      submit: open ? "Revoke" : "Remove",
      action: async () => {
        await api("DELETE", `/admin/invites/${encodeURIComponent(invite.id)}`);
        toast(open ? "Invite revoked." : "Invite removed.", { kind: "success" });
        await this.load();
        return true;
      },
    });
  }
}
