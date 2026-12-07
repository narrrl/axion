// Toasts, modal dialogs and popup menus.

import { h, $, announce, trapFocus } from "./dom.js";
import { icon } from "./icons.js";

// ---- Toasts ------------------------------------------------------------

/// Shows a short message. `action` adds a button such as Undo or Retry.
export function toast(message, { kind = "info", action, timeout } = {}) {
  const region = $("#toasts");
  const close = () => {
    element.classList.add("leaving");
    setTimeout(() => {
      element.remove();
      if (!region.children.length && region.matches?.(":popover-open")) region.hidePopover();
    }, 160);
  };
  const element = h("div", { class: `toast ${kind}`, role: kind === "error" ? "alert" : "status" },
    icon(kind === "error" ? "alert" : kind === "success" ? "check" : "info"),
    h("span", { class: "toast-text", text: message }),
    action ? h("button", { type: "button", class: "btn link", text: action.label, onclick: () => { close(); action.run(); } }) : null,
    h("button", { type: "button", class: "btn icon-only ghost", "aria-label": "Dismiss", onclick: close }, icon("x", { size: 16 })));
  region.append(element);
  while (region.children.length > 4) region.firstElementChild.remove();
  raiseToasts();
  setTimeout(close, timeout ?? (kind === "error" ? 9000 : action ? 7000 : 4000));
  return close;
}

/// Puts the toast region on top of the top layer, above any modal dialog
/// opened since it was last shown.
export function raiseToasts() {
  const region = $("#toasts");
  if (!region?.showPopover || !region.hasAttribute("popover") || !region.children.length) return;
  if (region.matches(":popover-open")) region.hidePopover();
  region.showPopover();
}

export const errorText = error => typeof error === "string" ? error : error?.message ?? String(error);

// ---- Modals ------------------------------------------------------------

/// Opens a dialog with `content` and runs `action` on submit. Resolves to
/// what `action` returned, or undefined when the dialog was dismissed.
/// Errors from `action` show inside the dialog, which stays open.
export function modal({ title, description, content = [], submit, danger = false, cancel = "Cancel",
  action, size = "", initialFocus, onOpen }) {
  return new Promise(resolve => {
    let busy = false;
    let result;
    const error = h("p", { class: "form-error", role: "alert", hidden: true });
    const submitButton = submit ? h("button", { type: "submit", class: `btn ${danger ? "danger" : "primary"}` }, h("span", { text: submit })) : null;
    const form = h("form", { class: "modal-form", novalidate: false },
      h("header", { class: "modal-header" },
        h("h2", { id: `modal-title-${modalCount}`, text: title }),
        h("button", { type: "button", class: "btn icon-only ghost", "aria-label": "Close", onclick: () => dialog.close() }, icon("x"))),
      description ? h("p", { class: "modal-description", text: description }) : null,
      h("div", { class: "modal-body" }, content),
      error,
      h("footer", { class: "modal-footer" },
        cancel ? h("button", { type: "button", class: "btn secondary", text: cancel, onclick: () => dialog.close() }) : null,
        submitButton));
    const dialog = h("dialog", { class: `modal ${size}`, "aria-labelledby": `modal-title-${modalCount++}` }, form);
    form.addEventListener("submit", async event => {
      event.preventDefault();
      if (busy) return;
      if (!action) return dialog.close();
      busy = true;
      error.hidden = true;
      submitButton?.classList.add("loading");
      for (const control of form.elements) control.dataset.wasDisabled ??= String(control.disabled);
      for (const control of form.elements) control.disabled = true;
      try {
        result = await action(form);
        busy = false;
        dialog.close();
      } catch (failure) {
        busy = false;
        error.textContent = errorText(failure);
        error.hidden = false;
      } finally {
        submitButton?.classList.remove("loading");
        for (const control of form.elements) {
          control.disabled = control.dataset.wasDisabled === "true";
          delete control.dataset.wasDisabled;
        }
      }
    });
    dialog.addEventListener("cancel", event => { if (busy) event.preventDefault(); });
    dialog.addEventListener("close", () => {
      dialog.remove();
      resolve(result);
    });
    const opener = document.activeElement;
    dialog.addEventListener("close", () => requestAnimationFrame(() => opener?.isConnected && opener.focus?.()));
    document.body.append(dialog);
    dialog.showModal();
    trapFocus(dialog);
    raiseToasts();
    onOpen?.(dialog);
    (initialFocus?.(form) ?? form.querySelector("input:not([type=hidden]):not([readonly]), select, textarea") ?? submitButton ?? form.querySelector("button"))?.focus();
  });
}
let modalCount = 0;

export function field(label, input, hint) {
  const id = input.id || `field-${fieldCount++}`;
  input.id = id;
  return h("div", { class: "field" },
    h("label", { htmlFor: id, text: label }),
    input,
    hint ? h("p", { class: "field-hint", text: hint }) : null);
}
let fieldCount = 0;

/// Asks for a name. The part before the extension starts selected.
export function promptName({ title, label = "Name", value = "", submit, action, description }) {
  const input = h("input", { type: "text", value, required: true, maxLength: 255, autocomplete: "off", spellcheck: false });
  return modal({
    title, description, submit, content: [field(label, input)],
    action: () => action(input.value.trim()),
    initialFocus: () => {
      requestAnimationFrame(() => {
        const dot = value.lastIndexOf(".");
        input.setSelectionRange(0, dot > 0 ? dot : value.length);
      });
      return input;
    },
  });
}

export function confirmAction({ title, message, submit, danger = true, action }) {
  return modal({ title, description: message, submit, danger, action: action ?? (() => true) });
}

// ---- Menus -------------------------------------------------------------

let openMenuState;

/// Opens a menu of `items` at `anchor` (an element) or at `{x, y}`.
/// Items: `{ label, icon, run, danger, disabled, hint }`, `"-"`, or
/// `{ heading, detail }` for a line of text that is not an action.
/// `matchWidth` makes the menu at least as wide as an element anchor.
export function openMenu(anchor, items, { label = "Actions", align = "end", matchWidth = false } = {}) {
  closeMenu();
  const opener = anchor instanceof Element ? anchor : document.activeElement;
  const buttons = [];
  const menu = h("div", { class: "menu", role: "menu", "aria-label": label },
    items.filter(Boolean).map(item => {
      if (item === "-") return h("div", { class: "menu-separator", role: "separator" });
      if (item.heading != null) return h("div", { class: "menu-heading", role: "presentation" },
        h("strong", { text: item.heading }), item.detail ? h("span", { text: item.detail }) : null);
      const entry = h("button", {
        type: "button", class: `menu-item${item.danger ? " danger" : ""}`, role: "menuitem",
        tabIndex: -1, disabled: item.disabled,
        // Focus goes back to the opener first, so a dialog the item opens
        // returns focus there when it closes.
        onclick: () => { closeMenu(); if (opener?.isConnected) opener.focus?.({ preventScroll: true }); item.run(); },
      }, item.icon ? icon(item.icon) : h("span", { class: "icon-space" }),
      h("span", { class: "menu-label", text: item.label }),
      item.hint ? h("kbd", { text: item.hint }) : null);
      buttons.push(entry);
      return entry;
    }));
  const rect = anchor instanceof Element ? anchor.getBoundingClientRect()
    : { left: anchor.x, right: anchor.x, top: anchor.y, bottom: anchor.y };
  if (matchWidth && anchor instanceof Element) menu.style.minWidth = `${rect.width}px`;
  document.body.append(menu);
  const width = menu.offsetWidth;
  const height = menu.offsetHeight;
  let left = align === "end" && anchor instanceof Element ? rect.right - width : rect.left;
  let top = rect.bottom + 4;
  if (top + height > innerHeight - 8) top = Math.max(8, rect.top - height - 4);
  left = Math.min(Math.max(8, left), innerWidth - width - 8);
  menu.style.left = `${left}px`;
  menu.style.top = `${top}px`;
  if (anchor instanceof Element) anchor.setAttribute("aria-expanded", "true");
  const enabled = () => buttons.filter(button => !button.disabled);
  const focusAt = index => {
    const list = enabled();
    list[(index + list.length) % list.length]?.focus();
  };
  menu.addEventListener("keydown", event => {
    const list = enabled();
    const at = list.indexOf(document.activeElement);
    if (event.key === "ArrowDown") focusAt(at + 1);
    else if (event.key === "ArrowUp") focusAt(at - 1);
    else if (event.key === "Home") focusAt(0);
    else if (event.key === "End") focusAt(-1);
    else if (event.key === "Escape" || event.key === "Tab") { closeMenu(); opener?.focus?.(); }
    else return;
    event.preventDefault();
    event.stopPropagation();
  });
  const outside = event => { if (!menu.contains(event.target)) closeMenu(); };
  const dismiss = () => closeMenu();
  setTimeout(() => {
    document.addEventListener("pointerdown", outside, true);
    window.addEventListener("resize", dismiss);
    document.addEventListener("scroll", dismiss, true);
  });
  openMenuState = {
    menu,
    cleanup() {
      document.removeEventListener("pointerdown", outside, true);
      window.removeEventListener("resize", dismiss);
      document.removeEventListener("scroll", dismiss, true);
      if (anchor instanceof Element) anchor.setAttribute("aria-expanded", "false");
    },
  };
  focusAt(0);
}

export function closeMenu() {
  if (!openMenuState) return;
  openMenuState.cleanup();
  openMenuState.menu.remove();
  openMenuState = undefined;
}

export { announce };
