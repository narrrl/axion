// Small DOM helpers. Text always goes in as text, never as markup.

export const $ = (selector, root = document) => root.querySelector(selector);
export const $$ = (selector, root = document) => [...root.querySelectorAll(selector)];

/// Builds an element. `props` keys: `class`, `text`, `dataset`, `style`,
/// `on<Event>` listeners, boolean or string attributes, and DOM properties
/// such as `value` or `checked`.
const PROPERTIES = new Set([
  "value", "checked", "disabled", "hidden", "id", "title", "placeholder", "htmlFor", "tabIndex",
  "required", "multiple", "maxLength", "minLength", "readOnly", "indeterminate", "selected",
]);

export function h(tag, props = {}, ...children) {
  const element = document.createElement(tag);
  for (const [key, value] of Object.entries(props ?? {})) {
    if (value == null || value === false) continue;
    if (key === "class") element.className = value;
    else if (key === "text") element.textContent = value;
    else if (key === "dataset") Object.assign(element.dataset, value);
    else if (key.startsWith("on") && typeof value === "function") element.addEventListener(key.slice(2).toLowerCase(), value);
    else if (PROPERTIES.has(key)) element[key] = value;
    else element.setAttribute(key, value === true ? "" : String(value));
  }
  append(element, children);
  return element;
}

function append(element, children) {
  for (const child of children.flat(Infinity)) {
    if (child == null || child === false) continue;
    element.append(child instanceof Node ? child : String(child));
  }
}

export function button(label, onClick, { kind = "", icon: iconNode, title, ...rest } = {}) {
  return h("button", { type: "button", class: `btn ${kind}`.trim(), onclick: onClick, title, "aria-label": rest["aria-label"], ...rest },
    iconNode, label ? h("span", { text: label }) : null);
}

export function show(element, visible) {
  element.hidden = !visible;
}

/// Announces `message` to screen readers without moving focus.
export function announce(message) {
  const region = $("#announcer");
  if (!region) return;
  region.textContent = "";
  requestAnimationFrame(() => { region.textContent = message; });
}

/// Keeps Tab and Shift+Tab inside the modal `dialog`, wrapping at either
/// end instead of leaving for the browser's own controls.
export function trapFocus(dialog) {
  dialog.addEventListener("keydown", event => {
    if (event.key !== "Tab") return;
    const stops = [...dialog.querySelectorAll("button, [href], input, select, textarea, [tabindex]:not([tabindex='-1'])")]
      .filter(element => !element.disabled && element.getClientRects().length);
    if (!stops.length) return;
    const first = stops[0];
    const last = stops[stops.length - 1];
    if (event.shiftKey && (document.activeElement === first || !dialog.contains(document.activeElement))) {
      last.focus();
      event.preventDefault();
    } else if (!event.shiftKey && (document.activeElement === last || !dialog.contains(document.activeElement))) {
      first.focus();
      event.preventDefault();
    }
  });
}
