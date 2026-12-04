// Settings: profile, storage, security and appearance.

import { h, $ } from "./dom.js";
import { icon } from "./icons.js";
import { bytes } from "./format.js";
import { modal, field, toast } from "./ui.js";

export const THEMES = [["system", "System", "monitor"], ["light", "Light", "sun"], ["dark", "Dark", "moon"]];

export function currentTheme() {
  return document.documentElement.dataset.theme ?? "system";
}

export function setTheme(theme) {
  if (theme === "system") delete document.documentElement.dataset.theme;
  else document.documentElement.dataset.theme = theme;
  try {
    if (theme === "system") localStorage.removeItem("psh.theme");
    else localStorage.setItem("psh.theme", theme);
  } catch { /* private mode */ }
}

function setDensity(density) {
  if (density === "compact") document.documentElement.dataset.density = "compact";
  else delete document.documentElement.dataset.density;
  try { localStorage.setItem("psh.density", density); } catch { /* private mode */ }
}

function segmented(label, options, current, onChange) {
  const group = h("div", { class: "segmented", role: "group", "aria-label": label });
  for (const [value, text, iconName] of options) {
    group.append(h("button", { type: "button", "aria-pressed": String(value === current),
      onclick: () => {
        for (const button of group.children) button.setAttribute("aria-pressed", "false");
        group.querySelector(`[data-value="${value}"]`).setAttribute("aria-pressed", "true");
        onChange(value);
      }, dataset: { value } }, iconName ? icon(iconName, { size: 16 }) : null, text));
  }
  return group;
}

function setting(title, description, control) {
  return h("div", { class: "setting" },
    h("div", { class: "setting-text" }, h("strong", { text: title }), description ? h("span", { text: description }) : null),
    control);
}

function section(title, description, ...children) {
  return h("section", { class: "settings-section" },
    h("header", {}, h("h2", { text: title }), description ? h("p", { text: description }) : null),
    ...children);
}

export function renderSettings(app) {
  const profile = app.profile;
  const main = $("#main");
  document.title = `Settings · ${app.instanceName}`;
  const percent = profile.quota ? Math.min(100, (100 * profile.used) / profile.quota) : 0;
  const meter = h("div", { class: `meter${percent > 95 ? " full" : percent > 80 ? " warn" : ""}` }, h("span"));
  meter.firstElementChild.style.width = `${percent}%`;
  let layout = "list";
  try { layout = JSON.parse(localStorage.getItem("psh.layout")) ?? "list"; } catch { /* default */ }
  const density = document.documentElement.dataset.density ?? "comfortable";

  main.replaceChildren(
    h("div", { class: "view-header" }, h("div", { class: "view-title" }, h("h1", { id: "page-title", tabIndex: -1, text: "Settings" }))),
    h("div", { class: "settings" }, h("div", { class: "settings-inner" },
      section("Account", null,
        h("div", { class: "profile-card" },
          h("span", { class: "avatar large", "aria-hidden": "true", text: initial(profile.displayName) }),
          h("div", {}, h("strong", { text: profile.displayName }), h("span", { class: "muted", text: profile.email }))),
        setting("Display name", "Shown to people you share with.",
          h("button", { type: "button", class: "btn secondary", text: "Edit", onclick: () => editName(app) })),
        setting("Username", profile.username, null)),
      section("Storage", "Everything you store counts toward your quota, including Trash and earlier versions.",
        h("div", { class: "usage-bar" },
          h("div", { class: "usage-numbers" },
            h("span", {}, h("strong", { text: bytes(profile.used) }), ` of ${bytes(profile.quota)} used`),
            h("span", { class: "muted", text: `${Math.round(percent)}%` })),
          meter),
        h("div", { class: "setting" },
          h("div", { class: "setting-text" }, h("strong", { text: "Free up space" }), h("span", { text: "Empty Trash or delete old versions of large files." })),
          h("a", { class: "btn secondary", href: "#/trash", text: "Open Trash" }))),
      section("Security", "Your password unlocks your encryption keys in this browser.",
        setting("Password", "Changing it signs out your other devices. Files stay encrypted with the same keys.",
          h("button", { type: "button", class: "btn secondary", text: "Change password", onclick: () => changePassword(app) })),
        setting("Two-factor authentication",
          profile.totp ? "An authenticator app is required at sign-in." : "Ask your instance operator to set up an authenticator app for this account.",
          h("span", { class: `status-pill${profile.totp ? " on" : ""}`, text: profile.totp ? "On" : "Off" }))),
      section("Appearance", null,
        setting("Theme", null, segmented("Theme", THEMES, currentTheme(), value => { setTheme(value); app.updateThemeButton(); })),
        setting("Density", "Compact fits more rows on screen.", segmented("Density", [["comfortable", "Comfortable"], ["compact", "Compact"]], density, setDensity)),
        setting("Default view", "How folders open.", segmented("Default view", [["list", "List", "list"], ["grid", "Grid", "grid"]], layout, value => {
          try { localStorage.setItem("psh.layout", JSON.stringify(value)); } catch { /* private mode */ }
          app.explorer.layout = value;
        }))),
      section("About", null,
        setting("Encryption", "Names and contents are encrypted and decrypted in this browser. The server stores only ciphertext.", h("span", { class: "status-pill on", text: "Active" })),
        setting("Keyboard shortcuts", "/ search · U upload · Shift+N new folder · I details · F2 rename · Del trash", null)))));
}

export function initial(name) {
  return Array.from(name ?? "")[0]?.toLocaleUpperCase() ?? "D";
}

function editName(app) {
  const input = h("input", { type: "text", value: app.profile.displayName, maxLength: 80, autocomplete: "name" });
  return modal({
    title: "Edit display name", submit: "Save",
    content: [field("Display name", input)],
    action: async () => {
      app.setProfile(await app.call("profile", { name: input.value }));
      toast("Display name saved.", { kind: "success" });
      if (app.route.name === "settings") renderSettings(app);
    },
  });
}

function changePassword(app) {
  const username = h("input", { type: "text", value: app.profile.username, autocomplete: "username", hidden: true, readOnly: true });
  const current = h("input", { type: "password", autocomplete: "current-password", required: true });
  const next = h("input", { type: "password", autocomplete: "new-password", minLength: 8, required: true });
  const confirm = h("input", { type: "password", autocomplete: "new-password", minLength: 8, required: true });
  const code = h("input", { type: "text", inputmode: "numeric", autocomplete: "one-time-code", pattern: "[0-9]{6}", maxLength: 6, required: app.profile.totp });
  return modal({
    title: "Change password",
    description: "Your files stay encrypted with the same keys. Your other devices and browsers are signed out.",
    submit: "Change password",
    content: [username, field("Current password", current), field("New password", next, "At least 8 characters."), field("Repeat new password", confirm),
      app.profile.totp ? field("Authenticator code", code) : null],
    action: async form => {
      if (!form.reportValidity()) throw "Check the highlighted fields.";
      if (next.value !== confirm.value) throw "The new passwords do not match.";
      await app.call("password", { current: current.value, new: next.value, code: app.profile.totp ? code.value : undefined });
      toast("Password changed. Other sessions were signed out.", { kind: "success" });
    },
  });
}
