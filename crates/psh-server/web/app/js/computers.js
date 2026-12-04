// Computers: folders the desktop apps sync, one per device. Each opens in
// the file explorer like a share.

import { h, $ } from "./dom.js";
import { icon } from "./icons.js";
import { when, dateTime } from "./format.js";
import { errorText } from "./ui.js";

const KINDS = { 1: "Windows", 2: "macOS", 3: "Linux" };

export async function renderComputers(app) {
  const main = $("#main");
  document.title = `Computers · ${app.instanceName}`;
  const body = h("div", { class: "explorer-scroll" },
    h("div", { class: "loading-state" }, h("div", { class: "spinner" }), h("span", { text: "Loading computers…" })));
  main.replaceChildren(
    h("div", { class: "view-header" },
      h("div", { class: "view-title" }, h("h1", { id: "page-title", tabIndex: -1, text: "Computers" })),
      h("div", { class: "view-tools" },
        h("button", { type: "button", class: "btn icon-only ghost", "aria-label": "Refresh", title: "Refresh", onclick: () => renderComputers(app) }, icon("refresh")))),
    body);
  let items;
  try {
    ({ items } = await app.call("devices"));
  } catch (error) {
    body.replaceChildren(h("div", { class: "empty-state" },
      h("div", { class: "empty-art", "aria-hidden": "true" }, icon("alert", { size: 32 })),
      h("h2", { text: "Could not load computers" }), h("p", { text: errorText(error) })));
    return;
  }
  if (!items.length) {
    body.replaceChildren(h("div", { class: "empty-state" },
      h("div", { class: "empty-art", "aria-hidden": "true" }, icon("monitor", { size: 32 })),
      h("h2", { text: "No computers yet" }),
      h("p", { text: "Folders you sync from a desktop app show up here, one entry per computer." })));
    return;
  }
  const open = item => app.navigate(`#/computers/${encodeURIComponent(item.share)}`);
  body.replaceChildren(h("ul", { class: "device-list" }, items.map(item => {
    const name = item.name ?? "Computer";
    return h("li", {}, h("button", { type: "button", class: "device-card", onclick: () => open(item) },
      h("span", { class: "device-icon", "aria-hidden": "true" }, icon("monitor", { size: 24 })),
      h("span", { class: "device-text" },
        h("strong", { text: name }),
        h("span", { text: [KINDS[item.type], item.synced ? `Synced ${when(item.synced)}` : `Added ${dateTime(item.created)}`].filter(Boolean).join(" · ") })),
      icon("chevron-right", { size: 18 })));
  })));
}
