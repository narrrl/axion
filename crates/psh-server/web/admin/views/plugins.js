// Plugins: browse the signed repositories, install with live progress,
// turn plugins on and off, and manage repositories.

import { h, $ } from "../js/dom.js";
import { icon } from "../js/icons.js";
import { toast, modal, field, confirmAction, errorText, announce } from "../js/ui.js";
import { api, Locked, bytes, pill, pageHeader } from "./common.js";

const TABS = [["browse", "Browse"], ["installed", "Installed"], ["repositories", "Repositories"]];
const POLL_MS = 400;

/// What a server permission lets a plugin do, for the install dialog.
const PERMISSIONS = permission => {
  if (permission.startsWith("http:")) return `send requests to ${permission.slice(5)}`;
  return {
    events: "learn of sign-ins, new accounts, shares, quota warnings, mail and backups (no file names or contents)",
    kv: "keep its own small values on the server",
    schedule: "run on a schedule",
  }[permission] ?? "";
};

export class Plugins {
  constructor(app) {
    this.app = app;
    this.tab = "browse";
    this.query = "";
    this.store = null;
    /// Install jobs by plugin ID: the latest one the page knows of.
    this.jobs = new Map();
    /// Progress slots by plugin ID, so polling does not redraw the page.
    this.slots = new Map();
    this.polling = new Set();
    this.active = false;
  }

  async render() {
    this.active = true;
    this.tabs = h("div", { class: "segmented", role: "group", "aria-label": "Show" });
    this.search = h("input", { type: "search", placeholder: "Search plugins", "aria-label": "Search plugins", value: this.query,
      oninput: event => { this.query = event.target.value; this.draw(); } });
    this.count = h("span", { class: "count", role: "status" });
    this.body = h("div", { class: "store-body" });
    $("#main").replaceChildren(
      pageHeader("Plugins", "Signed packages from the repositories below. Web plugins run in a sandboxed frame with no network and see a file only when someone opens it with them.",
        h("button", { type: "button", class: "btn secondary", onclick: () => this.load(true) }, icon("refresh", { size: 16 }), h("span", { text: "Refresh" }))),
      h("section", { class: "panel flush", "aria-label": "Plugin store" },
        h("div", { class: "panel-header" }, h("div", { class: "toolbar" }, this.tabs, this.search, this.count)),
        this.body));
    await this.load();
  }

  leave() {
    this.active = false;
  }

  async load(announced = false) {
    this.body.replaceChildren(h("p", { class: "empty", text: "Reading the repositories…" }));
    try {
      this.store = await api("GET", "/admin/plugins");
    } catch (error) {
      if (error instanceof Locked) return this.app.locked(error.message);
      this.body.replaceChildren(h("p", { class: "empty", text: errorText(error) }));
      return;
    }
    for (const job of this.store.jobs) this.follow(job);
    this.draw();
    if (announced) announce("Plugin list refreshed.");
  }

  draw() {
    if (!this.store) return;
    const plugins = this.store.plugins;
    const installed = plugins.filter(plugin => plugin.installed);
    const counts = { browse: plugins.filter(plugin => plugin.available).length, installed: installed.length, repositories: this.store.repositories.length };
    this.tabs.replaceChildren(...TABS.map(([value, label]) => h("button", {
      type: "button", "aria-pressed": String(this.tab === value),
      onclick: () => { this.tab = value; this.draw(); },
    }, `${label} (${counts[value]})`)));
    this.search.hidden = this.tab === "repositories";
    this.slots.clear();
    if (this.tab === "repositories") return this.drawRepositories();
    const text = this.query.trim().toLowerCase();
    const shown = (this.tab === "installed" ? installed : plugins.filter(plugin => plugin.available))
      .filter(plugin => !text || `${plugin.id} ${plugin.name} ${plugin.description} ${plugin.previews.join(" ")} ${plugin.themes.join(" ")}`.toLowerCase().includes(text));
    this.count.textContent = text ? `${shown.length} found` : "";
    const failing = this.store.repositories.filter(repository => repository.error);
    this.body.replaceChildren(
      ...failing.map(repository => h("p", { class: "banner warning store-banner", role: "status", text: `${repository.official ? "The official repository" : repository.url} could not be read: ${repository.error}` })),
      shown.length
        ? h("div", { class: "plugin-grid" }, ...shown.map(plugin => this.card(plugin)))
        : h("p", { class: "empty", text: text ? "No plugin matches." : this.tab === "installed" ? "No plugins installed yet. Browse to add some." : "The repositories offer no plugins." }));
  }

  card(plugin) {
    const tags = [
      ...plugin.previews.slice(0, 6).map(kind => h("span", { class: "tag", text: kind })),
      plugin.previews.length > 6 ? h("span", { class: "tag", text: `+${plugin.previews.length - 6}` }) : null,
      ...plugin.themes.map(theme => h("span", { class: "tag", text: `Theme: ${theme}` })),
      plugin.edits ? h("span", { class: "tag", text: "Edits files" }) : null,
      plugin.server ? h("span", { class: "tag", text: "Runs on the server" }) : null,
    ];
    const status = plugin.installed
      ? pill(plugin.enabled ? "On" : "Off", plugin.enabled ? "ok" : "")
      : null;
    const version = plugin.installed
      ? plugin.updateAvailable ? `${plugin.installed} → ${plugin.available}` : plugin.installed
      : plugin.available;
    const progress = h("div", { class: "plugin-progress", hidden: true });
    const actions = h("div", { class: "plugin-actions" }, ...this.actions(plugin));
    this.slots.set(plugin.id, { progress, actions, plugin });
    const card = h("article", { class: "plugin-card", "aria-labelledby": `plugin-${plugin.id}` },
      h("header", {},
        h("div", { class: "cell-title" },
          h("strong", { id: `plugin-${plugin.id}`, text: plugin.name }),
          h("span", { class: "mono", text: `${plugin.id} ${version ?? ""}` })),
        status),
      plugin.description ? h("p", { class: "plugin-description", text: plugin.description }) : null,
      plugin.fault ? h("p", { class: "form-error", role: "alert", text: `Turned off after failing repeatedly: ${plugin.fault}` }) : null,
      h("div", { class: "tags" }, tags),
      h("p", { class: "plugin-source muted small" },
        plugin.official ? h("span", {}, icon("shield", { size: 14 }), " Official") : h("span", { text: plugin.repository === "local file" ? "Installed from a file" : hostOf(plugin.repository) }),
        plugin.license ? ` · ${plugin.license}` : "",
        plugin.size && !plugin.installed ? ` · ${bytes(plugin.size)}` : ""),
      progress,
      actions);
    const job = this.jobs.get(plugin.id);
    if (job) this.showJob(job);
    return card;
  }

  actions(plugin) {
    const buttons = [];
    if (!plugin.installed) {
      buttons.push(h("button", { type: "button", class: "btn primary small", onclick: event => this.install(plugin, event.currentTarget) },
        icon("download", { size: 16 }), h("span", { text: "Install" })));
      return buttons;
    }
    if (plugin.updateAvailable) {
      buttons.push(h("button", { type: "button", class: "btn primary small", onclick: event => this.install(plugin, event.currentTarget) },
        icon("download", { size: 16 }), h("span", { text: `Update to ${plugin.available}` })));
    }
    const toggle = h("div", { class: "segmented", role: "group", "aria-label": `${plugin.name} on or off` },
      ...[["on", "On"], ["off", "Off"]].map(([value, label]) => h("button", {
        type: "button", text: label, "aria-pressed": String((value === "on") === plugin.enabled),
        onclick: () => this.setEnabled(plugin, value === "on"),
      })));
    buttons.push(toggle);
    if (plugin.settings?.properties) {
      buttons.push(h("button", { type: "button", class: "btn ghost small", onclick: () => this.configure(plugin) },
        icon("settings", { size: 16 }), h("span", { text: "Settings" })));
    }
    buttons.push(h("button", { type: "button", class: "btn ghost small icon-only", "aria-label": `Remove ${plugin.name}`, title: "Remove",
      onclick: () => this.remove(plugin) }, icon("trash", { size: 16 })));
    return buttons;
  }

  install(plugin, button) {
    const permissions = plugin.permissions.length
      ? h("ul", { class: "permission-list" }, ...plugin.permissions.map(permission => h("li", {}, h("code", { text: permission }))))
      : h("p", { text: "It asks for no server permissions. It runs only in the browser, in a sandboxed frame with no network, and sees a file only when someone opens it with this plugin." });
    if (plugin.permissions.length) {
      permissions.querySelectorAll("li").forEach((item, index) => {
        item.append(" ", h("span", { class: "muted small", text: PERMISSIONS(plugin.permissions[index]) }));
      });
    }
    const update = Boolean(plugin.installed);
    return modal({
      title: update ? `Update ${plugin.name}?` : `Install ${plugin.name}?`,
      description: update
        ? `From ${plugin.installed} to ${plugin.available}. Its on or off state is kept.`
        : `Version ${plugin.available}, ${bytes(plugin.size)}. It is turned on for every user, and each user can turn it off in Settings.`,
      submit: update ? "Update" : "Install",
      content: [
        h("dl", { class: "facts" },
          h("div", {}, h("dt", { text: "From" }), h("dd", { text: plugin.official ? "The official repository" : plugin.repository })),
          h("div", {}, h("dt", { text: "Signature" }), h("dd", { text: "Checked against the repository's key before anything is unpacked" }))),
        h("div", { class: "field" }, h("span", { class: "field-title", text: "Permissions" }), permissions),
      ],
      action: async () => {
        const job = await api("POST", "/admin/plugins/install", { id: plugin.id, version: plugin.available, permissions: plugin.permissions });
        this.follow(job);
        return job;
      },
    }).then(job => { if (!job) button?.focus(); });
  }

  /// Polls `job` until it finishes, updating its card in place.
  async follow(job) {
    this.jobs.set(job.plugin, job);
    this.showJob(job);
    if (this.polling.has(job.id)) return;
    this.polling.add(job.id);
    try {
      while (!finished(job)) {
        await new Promise(resolve => setTimeout(resolve, POLL_MS));
        if (!this.active) return;
        try {
          job = await api("GET", `/admin/plugins/jobs/${encodeURIComponent(job.id)}`);
        } catch (error) {
          if (error instanceof Locked) return this.app.locked(error.message);
          job = { ...job, phase: "failed", message: errorText(error) };
        }
        this.jobs.set(job.plugin, job);
        this.showJob(job);
      }
    } finally {
      this.polling.delete(job.id);
    }
    const name = this.store?.plugins.find(plugin => plugin.id === job.plugin)?.name ?? job.plugin;
    if (job.phase === "done") {
      this.jobs.delete(job.plugin);
      toast(`${name} ${job.version} ${job.update ? "updated" : "installed"}.`, { kind: "success" });
      await this.load();
    } else {
      announce(`${name} could not be installed.`);
    }
  }

  showJob(job) {
    const slot = this.slots.get(job.plugin);
    if (!slot) return;
    const { progress, actions, plugin } = slot;
    const [label, fraction] = describe(job);
    const bar = h("div", { class: "meter", role: "progressbar", "aria-label": `Installing ${plugin.name}`,
      "aria-valuemin": "0", "aria-valuemax": "100", "aria-valuenow": String(Math.round(fraction * 100)) }, h("span"));
    bar.firstElementChild.style.width = `${fraction * 100}%`;
    if (job.phase === "failed") {
      progress.replaceChildren(
        h("p", { class: "form-error", role: "alert", text: job.message }),
        h("button", { type: "button", class: "btn secondary small", text: "Try again", onclick: () => {
          this.jobs.delete(job.plugin);
          progress.hidden = true;
          this.install(plugin);
        } }));
      actions.hidden = false;
    } else {
      progress.replaceChildren(bar, h("span", { class: "muted small", role: "status", text: label }));
      actions.hidden = !finished(job);
    }
    progress.hidden = false;
  }

  /// Edits a plugin's settings, one field per property of its schema.
  configure(plugin) {
    const properties = Object.entries(plugin.settings.properties);
    const required = new Set(plugin.settings.required ?? []);
    const current = plugin.config ?? {};
    const inputs = properties.map(([key, property]) => {
      const kind = property.type ?? "string";
      const value = current[key];
      const input = kind === "boolean"
        ? h("input", { type: "checkbox", checked: value === true })
        : h("input", { type: kind === "integer" || kind === "number" ? "number" : "text", value: value ?? "",
            step: kind === "integer" ? "1" : "any", required: required.has(key), autocomplete: "off", spellcheck: false });
      return { key, kind, input, field: field(property.title ?? key, input, property.description) };
    });
    return modal({
      title: `${plugin.name} settings`,
      description: "Saved settings reach the plugin with its next call.",
      submit: "Save",
      content: inputs.map(item => item.field),
      action: async () => {
        const config = {};
        for (const { key, kind, input } of inputs) {
          if (kind === "boolean") config[key] = input.checked;
          else if (input.value === "") continue;
          else config[key] = kind === "integer" || kind === "number" ? Number(input.value) : input.value;
        }
        await api("PUT", `/admin/plugins/${encodeURIComponent(plugin.id)}/config`, config);
        toast(`${plugin.name} settings saved.`, { kind: "success" });
        await this.load();
        return true;
      },
    });
  }

  async setEnabled(plugin, enabled) {
    if (plugin.enabled === enabled) return;
    try {
      await api("PUT", `/admin/plugins/${encodeURIComponent(plugin.id)}/enabled`, { enabled });
      toast(`${plugin.name} turned ${enabled ? "on" : "off"} for everyone.`, { kind: "success" });
      await this.load();
    } catch (error) {
      if (error instanceof Locked) return this.app.locked(error.message);
      toast(errorText(error), { kind: "error" });
    }
  }

  remove(plugin) {
    return confirmAction({
      title: `Remove ${plugin.name}?`,
      message: "Its files are deleted from the server and users can no longer open files with it. Their files are not affected.",
      submit: "Remove",
      action: async () => {
        await api("DELETE", `/admin/plugins/${encodeURIComponent(plugin.id)}`);
        toast(`${plugin.name} removed.`, { kind: "success" });
        await this.load();
        return true;
      },
    });
  }

  drawRepositories() {
    this.count.textContent = "";
    const rows = this.store.repositories.map(repository => h("tr", {},
      h("td", {}, h("div", { class: "cell-title" },
        h("strong", { class: "mono", text: repository.url }),
        repository.official ? h("span", { text: "Official: always present. Turn it off with plugins.official = false." }) : null)),
      h("td", {}, repository.error
        ? h("span", { class: "pill bad", title: repository.error, text: "Unreadable" })
        : pill(`${repository.plugins} plugin${repository.plugins === 1 ? "" : "s"}`, "ok"),
        repository.error ? h("p", { class: "muted small", text: repository.error }) : null),
      h("td", { class: "actions-cell" }, repository.official ? null
        : h("button", { type: "button", class: "btn secondary small", text: "Remove", "aria-label": `Remove repository ${repository.url}`,
          onclick: () => this.removeRepository(repository) }))));
    this.body.replaceChildren(
      h("div", { class: "table-wrap" }, h("table", { class: "data-table" },
        h("thead", {}, h("tr", {},
          h("th", { scope: "col", text: "Repository" }), h("th", { scope: "col", text: "Status" }),
          h("th", { scope: "col", class: "actions-cell" }, h("span", { class: "sr-only", text: "Actions" })))),
        h("tbody", {}, rows))),
      h("div", { class: "store-footer" },
        h("button", { type: "button", class: "btn secondary", onclick: () => this.addRepository() }, icon("plus", { size: 16 }), h("span", { text: "Add repository" }))));
  }

  addRepository() {
    const url = h("input", { type: "text", required: true, autocomplete: "off", spellcheck: false, placeholder: "https://example.com/plugins/" });
    const key = h("input", { type: "text", required: true, autocomplete: "off", spellcheck: false, class: "mono", placeholder: "Base64 Ed25519 public key" });
    return modal({
      title: "Add a repository",
      description: "Only add repositories you trust. Their maintainers decide what code your users' browsers run.",
      submit: "Add",
      content: [
        field("Address", url, "An https:// address, or an absolute path on the server."),
        field("Public key", key, "The maintainer publishes it; `psh plugin keygen` prints it."),
      ],
      action: async () => {
        const added = await api("POST", "/admin/plugins/repositories", { url: url.value.trim(), key: key.value.trim() });
        toast(`Repository added with ${added.plugins} plugin${added.plugins === 1 ? "" : "s"}.`, { kind: "success" });
        await this.load();
        return added;
      },
    });
  }

  removeRepository(repository) {
    return confirmAction({
      title: "Remove this repository?",
      message: "Its plugins stay installed but receive no more updates.",
      submit: "Remove",
      action: async () => {
        await api("DELETE", `/admin/plugins/repositories?url=${encodeURIComponent(repository.url)}`);
        toast("Repository removed.", { kind: "success" });
        await this.load();
        return true;
      },
    });
  }
}

const finished = job => job.phase === "done" || job.phase === "failed";

/// The label and fraction done of a job's phase.
function describe(job) {
  switch (job.phase) {
    case "downloading": return [`Downloading ${bytes(job.done)} of ${bytes(job.total)}`, job.total ? Math.min(job.done / job.total, 1) * 0.8 : 0];
    case "verifying": return ["Checking the package against the signed index", 0.85];
    case "unpacking": return ["Unpacking", 0.95];
    case "done": return [`Installed ${job.version}`, 1];
    default: return [job.message ?? "Failed", 1];
  }
}

function hostOf(url) {
  try { return new URL(url).host || url; } catch { return url; }
}
