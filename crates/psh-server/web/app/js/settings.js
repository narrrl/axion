// Settings: profile, storage, security and appearance.

import { h, $ } from "./dom.js";
import { icon } from "./icons.js";
import { bytes, dateTime, percentText, when } from "./format.js";
import { modal, field, toast, confirmAction } from "./ui.js";
import { installedPlugins, pluginOn, setPluginOn, pluginThemes, chosenTheme, applyPluginTheme, pluginOptions, setPluginOption } from "./plugins.js";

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
    const button = h("button", { type: "button", "aria-pressed": String(value === current),
      onclick: () => {
        for (const other of group.children) other.setAttribute("aria-pressed", "false");
        button.setAttribute("aria-pressed", "true");
        onChange(value);
      }, dataset: { value } }, iconName ? icon(iconName, { size: 16 }) : null, text);
    group.append(button);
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
  const twoFactor = setting("Two-factor authentication", "Checking…", null);
  const sessions = h("div", { class: "session-list", "aria-busy": "true" }, h("p", { class: "muted", text: "Loading sessions…" }));
  const plugins = h("div", { hidden: true });

  main.replaceChildren(
    h("div", { class: "view-header settings-header" }, h("div", { class: "view-title" }, h("h1", { id: "page-title", tabIndex: -1, text: "Settings" }))),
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
            h("span", { class: "muted", text: percentText(percent) })),
          meter),
        h("div", { class: "setting" },
          h("div", { class: "setting-text" }, h("strong", { text: "Free up space" }), h("span", { text: "Empty Trash or delete old versions of large files." })),
          h("a", { class: "btn secondary", href: "#/trash", text: "Open Trash" }))),
      section("Security", "Your password unlocks your encryption keys in this browser.",
        setting("Password", "Changing it signs out your other devices. Files stay encrypted with the same keys.",
          h("button", { type: "button", class: "btn secondary", text: "Change password", onclick: () => changePassword(app) })),
        twoFactor),
      section("Sessions", "Browsers and apps signed in to your account. Sign out any you do not recognise.",
        sessions),
      section("Appearance", null,
        setting("Theme", null, segmented("Theme", THEMES, currentTheme(), value => { setTheme(value); app.updateThemeButton(); })),
        setting("Density", "Compact fits more rows on screen.", segmented("Density", [["comfortable", "Comfortable"], ["compact", "Compact"]], density, setDensity)),
        setting("Default view", "How folders open.", segmented("Default view", [["list", "List", "list"], ["grid", "Grid", "grid"]], layout, value => {
          try { localStorage.setItem("psh.layout", JSON.stringify(value)); } catch { /* private mode */ }
          app.explorer.layout = value;
        }))),
      plugins,
      section("About", null,
        setting("Encryption", "Names and contents are encrypted and decrypted in this browser. The server stores only ciphertext.", h("span", { class: "status-pill on", text: "Active" })),
        setting("Keyboard shortcuts", "/ search · U upload · Shift+N new folder · I details · F2 rename · Del trash",
          h("button", { type: "button", class: "btn secondary", text: "Show all", onclick: () => app.showShortcuts() }))))));
  loadTwoFactor(app, twoFactor);
  loadSessions(app, sessions);
  loadPlugins(plugins);
}

/// Plugins the operator enabled: each user can turn them off here, and
/// pick a colour theme one of them offers.
async function loadPlugins(slot) {
  const list = await installedPlugins();
  if (!list.length || !slot.isConnected) return;
  const rows = list.flatMap(plugin => [setting(plugin.name, plugin.description || null,
    segmented(`${plugin.name}`, [["on", "On"], ["off", "Off"]], pluginOn(plugin.id) ? "on" : "off", value => {
      setPluginOn(plugin.id, value === "on");
      if (value === "off" && chosenTheme()?.startsWith(`${plugin.id}/`)) applyPluginTheme(null);
      loadPlugins(slot);
    })), ...(pluginOn(plugin.id) ? optionRows(plugin) : [])]);
  const themes = await pluginThemes();
  if (themes.length) {
    const select = h("select", { class: "select", "aria-label": "Colours" },
      h("option", { value: "", text: "Axion" }),
      ...themes.map(theme => h("option", { value: theme.id, text: `${theme.name} (${theme.plugin})` })));
    select.value = themes.some(theme => theme.id === chosenTheme()) ? chosenTheme() : "";
    select.onchange = () => applyPluginTheme(select.value || null);
    rows.unshift(setting("Colours", "Themes from plugins. Light or dark still follows the theme above.", select));
  }
  slot.replaceChildren(section("Plugins", "Added by your server's operator. They run apart from your account and see a file only when you open it with them.", ...rows));
  slot.hidden = false;
}

/// The options a plugin offers, shown under it while it is on.
function optionRows(plugin) {
  const values = pluginOptions(plugin);
  return (plugin.options ?? []).map(option => {
    const label = `${plugin.name}: ${option.label}`;
    const choices = option.choices ?? [];
    let control;
    if (!choices.length) {
      control = segmented(label, [["on", "On"], ["off", "Off"]], values[option.key] ? "on" : "off",
        value => setPluginOption(plugin, option.key, value === "on"));
    } else if (choices.length <= 3) {
      control = segmented(label, choices.map(choice => [choice, choice]), values[option.key],
        value => setPluginOption(plugin, option.key, value));
    } else {
      control = h("select", { class: "select", "aria-label": label }, ...choices.map(choice => h("option", { value: choice, text: choice })));
      control.value = values[option.key];
      control.onchange = () => setPluginOption(plugin, option.key, control.value);
    }
    const row = setting(option.label, option.help || null, control);
    row.classList.add("setting-option");
    return row;
  });
}

async function loadTwoFactor(app, row) {
  let state;
  try {
    state = await app.call("security");
  } catch (failure) {
    row.replaceWith(setting("Two-factor authentication", `Could not load: ${failure?.message ?? failure}`, null));
    return;
  }
  app.setProfile({ ...app.profile, totp: state.totp });
  const replacement = state.totp
    ? setting("Two-factor authentication",
      `An authenticator app is required at sign-in. ${state.recoveryCodesLeft} of 10 recovery codes left.`,
      h("div", { class: "setting-actions" },
        h("span", { class: "status-pill on", text: "On" }),
        h("button", { type: "button", class: "btn secondary", text: "Turn off", onclick: () => disableTwoFactor(app) })))
    : setting("Two-factor authentication", "Ask for a code from an authenticator app at sign-in, besides your password.",
      h("div", { class: "setting-actions" },
        h("span", { class: "status-pill", text: "Off" }),
        h("button", { type: "button", class: "btn primary", text: "Set up", onclick: () => setUpTwoFactor(app) })));
  row.replaceWith(replacement);
}

function rerender(app) {
  if (app.route.name === "settings") renderSettings(app);
}

async function setUpTwoFactor(app) {
  const password = h("input", { type: "password", autocomplete: "current-password", required: true });
  const username = h("input", { type: "text", value: app.profile.username, autocomplete: "username", hidden: true, readOnly: true });
  const begun = await modal({
    title: "Set up two-factor authentication",
    description: "Enter your password to continue. Nothing changes until you confirm a code from your app.",
    submit: "Continue",
    content: [username, field("Password", password)],
    action: async form => {
      if (!form.reportValidity()) throw "Enter your password.";
      return app.call("totpBegin", { password: password.value, issuer: app.instanceName });
    },
  });
  if (!begun) return;
  const code = h("input", { type: "text", inputmode: "numeric", autocomplete: "one-time-code", pattern: "[0-9]{6}", maxLength: 6, required: true });
  const enabled = await modal({
    title: "Scan with your authenticator app",
    description: "Scan the code with an app such as Aegis, 2FAS or Google Authenticator, then enter the six-digit code it shows.",
    submit: "Turn on",
    content: [
      h("div", { class: "totp-qr" }, qrSvg(begun.size, begun.modules)),
      h("details", { class: "totp-secret" },
        h("summary", { text: "Can't scan? Enter the key by hand" }),
        h("code", { text: begun.secret.replace(/(.{4})/g, "$1 ").trim() })),
      field("Code from the app", code),
    ],
    action: async form => {
      if (!form.reportValidity()) throw "Enter the six-digit code.";
      const result = await app.call("totpEnable", { secret: begun.secret, code: code.value });
      await app.renewKept();
      return result;
    },
  });
  if (!enabled) return;
  app.setProfile({ ...app.profile, totp: true });
  await showRecoveryCodes(app, enabled.codes);
  toast("Two-factor authentication is on.", { kind: "success" });
  rerender(app);
}

function showRecoveryCodes(app, codes) {
  const text = `${app.instanceName} recovery codes for ${app.profile.email}\n\n${codes.join("\n")}\n\nEach code works once, in place of a code from your app.\n`;
  const download = () => {
    const url = URL.createObjectURL(new Blob([text], { type: "text/plain" }));
    const link = h("a", { href: url, download: "recovery-codes.txt", hidden: true });
    document.body.append(link);
    link.click();
    link.remove();
    setTimeout(() => URL.revokeObjectURL(url), 1000);
  };
  const copy = async () => {
    try {
      await navigator.clipboard.writeText(codes.join("\n"));
      toast("Recovery codes copied.", { kind: "success" });
    } catch {
      toast("Could not copy. Download the codes instead.", { kind: "error" });
    }
  };
  return modal({
    title: "Save your recovery codes",
    description: "If you lose your phone, each of these codes signs you in once instead of the app. They are shown only now.",
    submit: "I saved them",
    cancel: null,
    content: [
      h("ol", { class: "recovery-codes" }, codes.map(c => h("li", {}, h("code", { text: c })))),
      h("div", { class: "recovery-actions" },
        h("button", { type: "button", class: "btn secondary", onclick: copy }, icon("copy", { size: 16 }), h("span", { text: "Copy" })),
        h("button", { type: "button", class: "btn secondary", onclick: download }, icon("download", { size: 16 }), h("span", { text: "Download" }))),
    ],
    action: async () => true,
  });
}

async function disableTwoFactor(app) {
  const username = h("input", { type: "text", value: app.profile.username, autocomplete: "username", hidden: true, readOnly: true });
  const password = h("input", { type: "password", autocomplete: "current-password", required: true });
  const code = h("input", { type: "text", autocomplete: "one-time-code", maxLength: 12, required: true });
  const done = await modal({
    title: "Turn off two-factor authentication",
    description: "Sign-in will ask only for your password. Your recovery codes stop working.",
    submit: "Turn off",
    danger: true,
    content: [username, field("Password", password), field("Code from your app", code, "Or one of your recovery codes.")],
    action: async form => {
      if (!form.reportValidity()) throw "Check the highlighted fields.";
      await app.call("totpDisable", { password: password.value, code: code.value });
      await app.renewKept();
      return true;
    },
  });
  if (!done) return;
  app.setProfile({ ...app.profile, totp: false });
  toast("Two-factor authentication is off.", { kind: "success" });
  rerender(app);
}

/// The QR code as SVG squares; `modules` is a row-major string of 0 and 1.
function qrSvg(size, modules) {
  const ns = "http://www.w3.org/2000/svg";
  const svg = document.createElementNS(ns, "svg");
  const quiet = 4;
  const full = size + 2 * quiet;
  svg.setAttribute("viewBox", `0 0 ${full} ${full}`);
  svg.setAttribute("role", "img");
  svg.setAttribute("aria-label", "QR code for your authenticator app");
  svg.setAttribute("shape-rendering", "crispEdges");
  const background = document.createElementNS(ns, "rect");
  background.setAttribute("width", full);
  background.setAttribute("height", full);
  background.setAttribute("fill", "#fff");
  const path = document.createElementNS(ns, "path");
  let d = "";
  for (let y = 0; y < size; y++) {
    for (let x = 0; x < size; x++) {
      if (modules[y * size + x] === "1") d += `M${x + quiet} ${y + quiet}h1v1h-1z`;
    }
  }
  path.setAttribute("d", d);
  path.setAttribute("fill", "#000");
  svg.append(background, path);
  return svg;
}

async function loadSessions(app, container) {
  let list;
  try {
    list = await app.call("sessions");
  } catch (failure) {
    container.replaceChildren(h("p", { class: "form-error", text: `Could not load sessions: ${failure?.message ?? failure}` }));
    container.removeAttribute("aria-busy");
    return;
  }
  list.sort((a, b) => b.Current - a.Current || b.LastActivityTime - a.LastActivityTime);
  const others = list.filter(s => !s.Current);
  container.replaceChildren(...[
    h("ul", { class: "sessions" }, list.map(session => h("li", { class: "session" },
      h("span", { class: "session-icon", "aria-hidden": "true" }, icon(session.ClientID?.startsWith("web") ? "monitor" : "phone", { size: 20 })),
      h("div", { class: "session-text" },
        h("strong", {}, session.LocalizedClientName, session.Current ? h("span", { class: "status-pill on", text: "This browser" }) : null),
        h("span", { text: describeAgent(session) }),
        h("span", { text: `Signed in ${dateTime(session.CreateTime)} · Active ${when(session.LastActivityTime)}` })),
      session.Current ? null : h("button", { type: "button", class: "btn secondary", text: "Sign out",
        "aria-label": `Sign out ${session.LocalizedClientName}, signed in ${dateTime(session.CreateTime)}`,
        onclick: async () => {
          try {
            await app.call("sessionRevoke", { uid: session.UID });
            toast("Session signed out.", { kind: "success" });
          } catch (failure) {
            toast(`Could not sign out the session: ${failure?.message ?? failure}`, { kind: "error" });
          }
          loadSessions(app, container);
        } })))),
    others.length ? h("div", { class: "setting" },
      h("div", { class: "setting-text" }, h("strong", { text: "Sign out everywhere else" }), h("span", { text: `Ends ${others.length === 1 ? "the other session" : `all ${others.length} other sessions`}. This browser stays signed in.` })),
      h("button", { type: "button", class: "btn danger", text: "Sign out others", onclick: () => confirmAction({
        title: "Sign out all other sessions?",
        message: "Every other browser and app signed in to your account is signed out. Apps ask for your password again.",
        submit: "Sign out others",
        action: async () => {
          await app.call("sessionRevokeOthers");
          await app.renewKept();
          toast("Other sessions signed out.", { kind: "success" });
          loadSessions(app, container);
        },
      }) })) : null].filter(Boolean));
  container.removeAttribute("aria-busy");
}

/// "Firefox on Linux" from a user agent, or the app version.
function describeAgent(session) {
  const agent = session.UserAgent ?? "";
  const browser = /Edg\//.test(agent) ? "Edge" : /Firefox\//.test(agent) ? "Firefox" : /Chrome\//.test(agent) ? "Chrome"
    : /Safari\//.test(agent) ? "Safari" : null;
  const system = /Windows/.test(agent) ? "Windows" : /Android/.test(agent) ? "Android" : /iPhone|iPad/.test(agent) ? "iOS"
    : /Mac OS X/.test(agent) ? "macOS" : /Linux/.test(agent) ? "Linux" : null;
  if (browser && system) return `${browser} on ${system}`;
  return browser ?? system ?? session.AppVersion;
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
      await app.renewKept();
      toast("Password changed. Other sessions were signed out.", { kind: "success" });
    },
  });
}
