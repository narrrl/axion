// Settings: what operators change without a restart. Each field falls back
// to the configuration file when left blank.

import { h, $ } from "../js/dom.js";
import { toast, field, errorText } from "../js/ui.js";
import { api, Locked, bytes, parseSize, pageHeader } from "./common.js";

export class Settings {
  constructor(app) {
    this.app = app;
  }

  async render() {
    const body = h("div", { class: "stack" }, h("p", { class: "muted", text: "Loading…" }));
    $("#main").replaceChildren(
      pageHeader("Settings", "Changes apply at once, without a restart. Leave a field blank to use the configuration file’s value."),
      body);
    let settings;
    try {
      settings = await api("GET", "/admin/settings");
    } catch (error) {
      if (error instanceof Locked) return this.app.locked(error.message);
      body.replaceChildren(h("p", { class: "form-error", text: errorText(error) }));
      return;
    }
    body.replaceChildren(this.form(settings));
  }

  form({ overrides, defaults }) {
    const name = h("input", { type: "text", maxLength: 40, value: overrides.name ?? "", placeholder: defaults.name, autocomplete: "off" });
    const announcement = h("textarea", { rows: 3, maxLength: 500, placeholder: "Shown at the top of the web app for every user." });
    announcement.value = overrides.announcement ?? "";
    const quota = h("input", { type: "text", value: overrides.defaultQuota != null ? bytes(overrides.defaultQuota) : "",
      placeholder: bytes(defaults.defaultQuota), autocomplete: "off", spellcheck: false });
    const retention = h("input", { type: "number", min: 0, max: 3650, step: 1, value: overrides.trashRetentionDays ?? "",
      placeholder: defaults.trashRetentionDays ? String(defaults.trashRetentionDays) : "Keep until deleted" });
    const error = h("p", { class: "form-error", role: "alert", hidden: true });
    const save = h("button", { type: "submit", class: "btn primary", text: "Save settings" });
    const form = h("form", { class: "panel settings-form", novalidate: true },
      h("div", { class: "panel-header" }, h("h2", { text: "Instance" })),
      h("div", { class: "form-grid" },
        field("Name", name, `What users see in titles and on the sign-in page. Default: ${defaults.name}.`),
        field("Announcement", announcement, "Plain text, up to 500 characters. Blank shows nothing."),
        field("Default quota", quota, `For new accounts and invites without their own, e.g. 100 GiB. Default: ${bytes(defaults.defaultQuota)}.`),
        field("Trash retention (days)", retention, `Items trashed longer ago are deleted for good, hourly. 0 keeps them until the user deletes them. Default: ${defaults.trashRetentionDays ? `${defaults.trashRetentionDays} days` : "keep"}.`)),
      error,
      h("div", { class: "form-actions" }, save));
    form.addEventListener("submit", async event => {
      event.preventDefault();
      error.hidden = true;
      const quotaBytes = quota.value.trim() ? parseSize(quota.value) : null;
      if (quota.value.trim() && !quotaBytes) {
        error.textContent = "Enter a quota such as 50 GiB or 500 MiB.";
        error.hidden = false;
        quota.focus();
        return;
      }
      const days = retention.value.trim() === "" ? null : Number(retention.value);
      if (days != null && (!Number.isInteger(days) || days < 0 || days > 3650)) {
        error.textContent = "Trash retention is a whole number of days from 0 to 3650.";
        error.hidden = false;
        retention.focus();
        return;
      }
      save.disabled = true;
      try {
        const saved = await api("PUT", "/admin/settings", {
          name: name.value.trim() || null,
          announcement: announcement.value.trim() || null,
          defaultQuota: quotaBytes,
          trashRetentionDays: days,
        });
        toast("Settings saved.", { kind: "success" });
        form.replaceWith(this.form(saved));
      } catch (failure) {
        if (failure instanceof Locked) return this.app.locked(failure.message);
        error.textContent = errorText(failure);
        error.hidden = false;
      } finally {
        save.disabled = false;
      }
    });
    return form;
  }
}
