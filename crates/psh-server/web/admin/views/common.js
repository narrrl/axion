// Formatting, the operator API client and the unlock card.

import { h, $ } from "../js/dom.js";
import { icon } from "../js/icons.js";

export const number = new Intl.NumberFormat(undefined, { maximumFractionDigits: 1 });
const dateFormat = new Intl.DateTimeFormat(undefined, { dateStyle: "medium", timeStyle: "short" });
const clockFormat = new Intl.DateTimeFormat(undefined, { hour: "numeric", minute: "2-digit", second: "2-digit" });

export function bytes(value) {
  const units = ["B", "KiB", "MiB", "GiB", "TiB", "PiB", "EiB"];
  let unit = 0;
  value = Number(value) || 0;
  while (value >= 1024 && unit < units.length - 1) {
    value /= 1024;
    unit++;
  }
  return `${number.format(value)} ${units[unit]}`;
}

/// Parses `5GiB`, `500 MB`, `0` into bytes (1024-based); null when invalid.
export function parseSize(input) {
  const match = /^\s*(\d+(?:\.\d+)?)\s*([kmgtp]?)i?b?\s*$/i.exec(input);
  if (!match) return null;
  const power = " kmgtp".indexOf((match[2] || " ").toLowerCase());
  return Math.round(Number(match[1]) * 1024 ** power);
}

export const date = seconds => (seconds ? dateFormat.format(new Date(seconds * 1000)) : "—");
export const clock = value => clockFormat.format(value);

export function ago(seconds) {
  if (!seconds) return "never";
  const delta = Date.now() / 1000 - seconds;
  const future = delta < 0;
  const abs = Math.abs(delta);
  const [amount, unit] = abs < 60 ? [abs, "second"] : abs < 3600 ? [abs / 60, "minute"]
    : abs < 86400 ? [abs / 3600, "hour"] : [abs / 86400, "day"];
  return new Intl.RelativeTimeFormat(undefined, { numeric: "auto" }).format(Math.round(future ? amount : -amount), unit);
}

export function duration(seconds) {
  if (seconds < 1) return `${number.format(seconds * 1000)} ms`;
  return `${number.format(seconds)} s`;
}

export function uptime(seconds) {
  if (seconds < 60) return `${Math.floor(seconds)}s`;
  const minutes = Math.floor(seconds / 60);
  if (minutes < 60) return `${minutes}m`;
  const hours = Math.floor(minutes / 60);
  return hours < 24 ? `${hours}h ${minutes % 60}m` : `${Math.floor(hours / 24)}d ${hours % 24}h`;
}

export const pill = (text, kind = "") => h("span", { class: `pill ${kind}`, text });

export function meter(used, limit) {
  const fraction = limit ? Math.min(used / limit, 1) : used > 0 ? 1 : 0;
  const bar = h("div", { class: `meter${fraction > 0.95 ? " full" : fraction > 0.8 ? " warn" : ""}`, role: "presentation" }, h("span"));
  bar.firstElementChild.style.width = `${fraction * 100}%`;
  return bar;
}

// ---- Operator token and API -------------------------------------------

const TOKEN_KEY = "psh-operator-token";
let token;
try { token = sessionStorage.getItem(TOKEN_KEY); } catch { /* Storage may be disabled. */ }

export const hasToken = () => Boolean(token);

export function setToken(value) {
  token = value || null;
  try {
    if (token) sessionStorage.setItem(TOKEN_KEY, token);
    else sessionStorage.removeItem(TOKEN_KEY);
  } catch { /* The current page can still unlock. */ }
  $("#lock").hidden = !token;
}

/// The token is missing, wrong or switched off.
export class Locked extends Error {}

/// Calls an operator route. Rejects with `Locked` on 401 or 403.
export async function api(method, path, body, { raw = false } = {}) {
  const headers = {};
  if (token) headers.Authorization = `Bearer ${token}`;
  if (body !== undefined) headers["Content-Type"] = "application/json";
  const response = await fetch(path, {
    method, headers,
    body: body === undefined ? undefined : JSON.stringify(body),
    signal: AbortSignal.timeout(20_000),
  });
  if (response.status === 401 || response.status === 403) {
    const message = (await response.text()) || "The operator token is needed.";
    if (response.status === 401) setToken(null);
    throw new Locked(message);
  }
  if (!response.ok) throw new Error((await response.text()) || `HTTP ${response.status}`);
  if (raw) return response;
  return response.status === 204 ? null : response.json();
}

/// The card shown instead of a view that needs the token.
export function unlockCard(message, onUnlocked) {
  const input = h("input", { id: "token", type: "password", autocomplete: "off", spellcheck: false, required: true, "aria-describedby": "unlock-hint" });
  const status = h("p", { class: "form-error", role: "alert", hidden: !message || message === "The operator token is needed.", text: message ?? "" });
  const form = h("form", {},
    h("label", { htmlFor: "token", class: "sr-only", text: "Operator token" }),
    h("div", { class: "row" }, input,
      h("button", { type: "button", class: "btn secondary", text: "Paste token", onclick: async () => {
        try {
          const value = (await navigator.clipboard.readText()).trim();
          if (!value) throw new Error();
          input.value = value;
        } catch {
          status.hidden = false;
          status.textContent = "Paste into the field with Ctrl+V or Command+V.";
        }
        input.focus();
      } })),
    status,
    h("button", { type: "submit", class: "btn primary block", text: "Unlock" }));
  form.addEventListener("submit", event => {
    event.preventDefault();
    setToken(input.value.trim());
    onUnlocked();
  });
  requestAnimationFrame(() => input.focus());
  return h("div", { class: "unlock" },
    h("div", { class: "unlock-art" }, icon("key", { size: 30 })),
    h("h1", { id: "page-title", tabIndex: -1, text: "Unlock the dashboard" }),
    h("div", { class: "panel" },
      h("p", { id: "unlock-hint", class: "muted" }, "Run ", h("code", { text: "psh admin token" }),
        " on the server and paste the token. It is kept for this tab only, and running the command again replaces it."),
      form));
}

export function pageHeader(title, subtitle, ...actions) {
  return h("div", { class: "page-header" },
    h("div", {}, h("h1", { id: "page-title", tabIndex: -1, text: title }), subtitle ? h("p", { text: subtitle }) : null),
    actions.length ? h("div", { class: "actions" }, ...actions) : null);
}

/// Saves `blob` as `name` through a temporary link.
export function saveBlob(blob, name) {
  const url = URL.createObjectURL(blob);
  const link = h("a", { href: url, download: name, hidden: true });
  document.body.append(link);
  link.click();
  link.remove();
  setTimeout(() => URL.revokeObjectURL(url), 60_000);
}
