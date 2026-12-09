// The operator dashboard: routing between views and the unlock gate.

import { h, $, $$ } from "./js/dom.js";
import { icon } from "./js/icons.js";
import { toast } from "./js/ui.js";
import { hasToken, setToken, unlockCard } from "./views/common.js";
import { Overview } from "./views/overview.js";
import { Accounts } from "./views/accounts.js";
import { Invites } from "./views/invites.js";
import { Audit, Config } from "./views/audit.js";
import { Settings } from "./views/settings.js";
import { Plugins } from "./views/plugins.js";

const THEMES = [["system", "System", "monitor"], ["light", "Light", "sun"], ["dark", "Dark", "moon"]];
const TITLES = { overview: "Overview", accounts: "Accounts", invites: "Invites", audit: "Audit log", plugins: "Plugins", settings: "Settings", config: "Configuration" };

class Dashboard {
  constructor() {
    this.health = null;
    this.views = {
      overview: new Overview(this),
      accounts: new Accounts(this),
      invites: new Invites(this),
      audit: new Audit(this),
      plugins: new Plugins(this),
      settings: new Settings(this),
      config: new Config(this),
    };
    this.current = null;
  }

  unlocked() {
    return hasToken();
  }

  route() {
    const name = location.hash.replace(/^#\/?/, "") || "overview";
    return TITLES[name] ? name : "overview";
  }

  async show() {
    const name = this.route();
    this.current?.leave?.();
    this.current = this.views[name];
    for (const link of $$(".admin-nav a")) {
      if (link.dataset.route === name) link.setAttribute("aria-current", "page");
      else link.removeAttribute("aria-current");
    }
    document.title = `${TITLES[name]} · Axion administration`;
    // Everything but traffic needs the token; ask before loading.
    if (name !== "overview" && !hasToken()) return this.locked();
    await this.current.render();
    requestAnimationFrame(() => $("#page-title")?.focus({ preventScroll: true }));
  }

  /// Replaces the view with the unlock card, then retries it.
  locked(message) {
    this.current?.leave?.();
    $("#main").replaceChildren(unlockCard(message, () => this.show()));
  }

  theme() {
    const current = document.documentElement.dataset.theme ?? "system";
    const [, label, name] = THEMES.find(([value]) => value === current);
    const button = $("#theme-button");
    button.replaceChildren(icon(name));
    button.setAttribute("aria-label", `Theme: ${label}. Change theme`);
    button.title = `Theme: ${label}`;
  }

  start() {
    $("#lock").hidden = !hasToken();
    this.theme();
    $("#theme-button").onclick = () => {
      const order = THEMES.map(([value]) => value);
      const current = document.documentElement.dataset.theme ?? "system";
      const next = order[(order.indexOf(current) + 1) % order.length];
      if (next === "system") delete document.documentElement.dataset.theme;
      else document.documentElement.dataset.theme = next;
      try {
        if (next === "system") localStorage.removeItem("psh.theme");
        else localStorage.setItem("psh.theme", next);
      } catch { /* Private mode. */ }
      this.theme();
      this.views.overview.draw();
    };
    $("#lock").onclick = () => {
      setToken(null);
      this.health = null;
      toast("Locked. The token was removed from this tab.");
      location.hash = "#/overview";
      this.show();
    };
    addEventListener("hashchange", () => this.show());
    matchMedia("(prefers-color-scheme: dark)").addEventListener("change", () => this.views.overview.draw());
    this.show();
  }
}

new Dashboard().start();
