// Dialogs for one item: its public link and its version history.

import { h } from "./dom.js";
import { icon } from "./icons.js";
import { bytes, dateTime } from "./format.js";
import { modal, toast, errorText, confirmAction } from "./ui.js";
import { chooseDestination, save } from "./worker-client.js";

async function copy(text, input) {
  try {
    await navigator.clipboard.writeText(text);
    toast("Link copied.", { kind: "success" });
  } catch {
    input.select();
    toast("Press Ctrl+C or ⌘C to copy the selected link.");
  }
}

/// Shows, creates or removes the public link of `item`.
export async function linkDialog(explorer, item) {
  const call = explorer.call;
  let link;
  try {
    link = await call("link", { id: item.id });
  } catch (error) {
    toast(errorText(error), { kind: "error" });
    return;
  }
  if (!link) {
    link = await modal({
      title: `Share “${item.name}”`,
      description: `Anyone with the link can view and download ${item.folder ? "this folder and everything in it" : "this file"} without an account. The link carries its own password after the #, which never reaches the server.`,
      submit: "Create link",
      content: [h("div", { class: "banner info" }, icon("lock"), h("span", { text: "Contents are decrypted in the visitor’s browser." }))],
      action: () => call("linkCreate", { id: item.id }),
    });
    if (!link) return;
    await explorer.refresh();
  }
  const input = h("input", { type: "text", readOnly: true, value: link.url, "aria-label": "Public link" });
  const facts = [
    link.created ? `Created ${dateTime(link.created)}` : null,
    link.expires ? `expires ${dateTime(link.expires)}` : "never expires",
    link.customPassword ? "protected by an extra password" : null,
  ].filter(Boolean).join(" · ");
  let removed = false;
  await modal({
    title: `Share “${item.name}”`,
    description: "Anyone with this link can view and download without an account.",
    cancel: null,
    submit: "Done",
    content: [
      h("div", { class: "link-box" }, input,
        h("button", { type: "button", class: "btn primary", onclick: () => copy(link.url, input) }, icon("copy"), h("span", { text: "Copy" }))),
      h("p", { class: "muted small", text: facts.charAt(0).toUpperCase() + facts.slice(1) }),
      h("div", { class: "option-row" },
        h("div", {}, h("strong", { text: "Stop sharing" }), h("small", { text: "The link stops working for everyone." })),
        h("button", {
          type: "button", class: "btn danger-text", text: "Remove link",
          onclick: async event => {
            const dialog = event.currentTarget.closest("dialog");
            try {
              await call("linkDelete", { id: item.id });
              removed = true;
              dialog.close();
            } catch (error) {
              toast(errorText(error), { kind: "error" });
            }
          },
        })),
    ],
    initialFocus: form => form.querySelector(".link-box .btn"),
  });
  if (removed) {
    toast("Link removed.", { kind: "success" });
    await explorer.refresh();
  }
}

/// Lists the file's versions with download, restore and delete.
export async function versionsDialog(explorer, item) {
  const call = explorer.call;
  const list = h("ul", { class: "version-list" });
  const status = h("p", { class: "muted small", text: "Loading versions…" });
  let changed = false;
  async function load() {
    try {
      const { revisions } = await call("revisions", { id: item.id });
      status.textContent = revisions.length === 1 ? "This file has one version." : `${revisions.length} versions. Uploading a file with the same name adds a version.`;
      list.replaceChildren(...revisions.map(revision => h("li", { class: "version" },
        icon(revision.active ? "check" : "history"),
        h("div", { class: "version-main" },
          h("span", {}, dateTime(revision.created), revision.active ? h("span", { class: "badge", text: "Current" }) : null),
          h("span", { text: [bytes(revision.size), revision.author].filter(Boolean).join(" · ") })),
        h("button", { type: "button", class: "btn icon-only ghost", "aria-label": `Download version from ${dateTime(revision.created)}`,
          onclick: () => {
            const destination = chooseDestination(item.name);
            explorer.app.transfers.add({
              name: item.name, size: revision.size, kind: "download", item,
              run: (signal, onProgress) => save(call, "download", { id: item.id, revision: revision.id }, destination, { signal, onProgress }),
            });
          } }, icon("download")),
        revision.active ? null : h("button", { type: "button", class: "btn small secondary", text: "Restore",
          onclick: async () => {
            try {
              await call("revisionRestore", { id: item.id, revision: revision.id });
              changed = true;
              toast("Version restored.", { kind: "success" });
              await explorer.refresh();
              await load();
            } catch (error) { toast(errorText(error), { kind: "error" }); }
          } }),
        revision.active ? null : h("button", { type: "button", class: "btn icon-only ghost", "aria-label": `Delete version from ${dateTime(revision.created)}`,
          onclick: async () => {
            const ok = await confirmAction({ title: "Delete this version?", message: `The version from ${dateTime(revision.created)} will be deleted permanently.`, submit: "Delete version" });
            if (!ok) return;
            try {
              await call("revisionDelete", { id: item.id, revision: revision.id });
              changed = true;
              await load();
            } catch (error) { toast(errorText(error), { kind: "error" }); }
          } }, icon("trash")))));
    } catch (error) {
      status.textContent = errorText(error);
    }
  }
  load();
  await modal({ title: "Version history", description: item.name, size: "wide", cancel: null, submit: "Close", content: [status, list] });
  if (changed) explorer.app.refreshAccount();
}
