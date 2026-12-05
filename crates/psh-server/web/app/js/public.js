// A public link: /urls/{token}#{password}. The password in the fragment
// never reaches the server; the worker uses it for the SRP handshake and
// to unlock the shared item's keys.

import { h, $ } from "./dom.js";
import { icon } from "./icons.js";
import { bytes, collator, when, dateTime, plural } from "./format.js";
import { startWorker, modulusKey, chooseDestination, save } from "./worker-client.js";
import { toast, errorText, promptName, openMenu } from "./ui.js";
import { fileIcon, openPreview } from "./preview.js";
import { Transfers } from "./transfers.js";

const token = decodeURIComponent(location.pathname.split("/")[2] ?? "");
const generated = decodeURIComponent(location.hash.slice(1));
const main = $("#main");
let client;
let listing;
const transfers = new Transfers();
const call = (...args) => client.call(...args);

function message(iconName, title, text, ...extra) {
  document.title = title;
  main.replaceChildren(h("div", { class: "empty-state" },
    h("div", { class: "empty-art" }, icon(iconName, { size: 40 })),
    h("h1", { text: title, id: "page-title", tabIndex: -1 }), text ? h("p", { text }) : null, ...extra));
}

function loading(text) {
  main.replaceChildren(h("div", { class: "loading-state" }, h("div", { class: "spinner" }), h("span", { text })));
}

function render() {
  document.title = `${listing.title} · Shared with you`;
  const items = [...listing.items].sort((a, b) => Number(b.folder) - Number(a.folder) || collator.compare(a.name ?? "", b.name ?? ""));
  const title = h("div", { class: "view-title" });
  if (listing.crumbs.length > 1) {
    const nav = h("nav", { class: "breadcrumbs", "aria-label": "Folder path" });
    listing.crumbs.forEach((crumb, index) => {
      const current = index === listing.crumbs.length - 1;
      if (index) nav.append(h("span", { class: "crumb-separator", "aria-hidden": "true" }, icon("chevron-right", { size: 16 })));
      nav.append(current
        ? h("h1", { class: "crumb current", id: "page-title", tabIndex: -1, text: crumb.name })
        : h("button", { type: "button", class: "crumb", text: crumb.name, onclick: () => browse(crumb.id) }));
    });
    title.append(nav);
  } else {
    title.append(h("h1", { id: "page-title", tabIndex: -1, text: listing.title }));
  }
  const files = items.filter(item => !item.folder && item.name);
  const single = items.length === 1 && !items[0].folder && listing.crumbs.length === 0;
  const tools = h("div", { class: "view-tools" });
  if (listing.editable) {
    tools.append(
      h("button", { type: "button", class: "btn secondary", onclick: createFolder }, icon("folder-plus"), h("span", { class: "label-optional", text: "New folder" })),
      h("button", { type: "button", class: "btn secondary", onclick: pickFiles }, icon("upload"), h("span", { class: "label-optional", text: "Upload" })));
  }
  if (items.length && !single) {
    tools.append(h("button", { type: "button", class: "btn primary", onclick: () => downloadAll(items) }, icon("download"),
      h("span", { text: "Download all" })));
  }
  const header = h("div", { class: "view-header" }, title, tools);
  const body = h("div", { class: "explorer" });
  const scroll = h("div", { class: "explorer-scroll" });
  body.append(scroll);
  if (single) {
    const item = items[0];
    scroll.append(h("div", { class: "empty-state" },
      fileIcon(item, 48),
      h("h2", { text: item.name }),
      h("p", { class: "muted", text: [item.size != null ? bytes(item.size) : null, item.modified ? `Modified ${dateTime(item.modified)}` : null].filter(Boolean).join(" · ") }),
      h("div", { class: "view-tools" },
        h("button", { type: "button", class: "btn secondary", onclick: () => open(item, files) }, icon("eye"), h("span", { text: "Preview" })),
        h("button", { type: "button", class: "btn primary", onclick: () => download(item) }, icon("download"), h("span", { text: "Download" })))));
  } else if (!items.length) {
    scroll.append(h("div", { class: "empty-state" }, h("div", { class: "empty-art" }, icon("folder", { size: 40 })), h("h2", { text: "This folder is empty" })));
  } else {
    const rows = h("tbody");
    for (const item of items) {
      const name = item.name ?? "Encrypted item";
      const row = h("tr", { class: "file-row", tabIndex: 0, dataset: { id: item.id },
        ondblclick: () => open(item, files),
        onkeydown: event => { if (event.key === "Enter") open(item, files); },
        onclick: event => { if (!event.target.closest("button") && (event.pointerType === "touch" || item.folder)) open(item, files); } },
      h("td", {}),
      h("td", {}, h("div", { class: "name-cell" }, fileIcon(item, 18),
        h("div", { class: "name-stack" }, h("span", { class: "name-text", text: name, title: name }),
          // Shown on phones, where the date and size columns are hidden.
          h("span", { class: "name-meta", "aria-hidden": "true", text: [when(item.modified), item.folder ? null : bytes(item.size)].filter(Boolean).join(" · ") })))),
      h("td", { class: "cell-modified", text: when(item.modified), title: dateTime(item.modified) }),
      h("td", { class: "cell-size", text: item.folder ? "—" : bytes(item.size) }),
      h("td", { class: "row-actions" }, listing.editable && item.name
        ? h("button", { type: "button", class: "btn icon-only ghost", "aria-label": `Actions for ${name}`, onclick: event => rowMenu(event.currentTarget, item, files) }, icon("more"))
        : !item.folder && item.name
          ? h("button", { type: "button", class: "btn icon-only ghost", "aria-label": `Download ${name}`, onclick: () => download(item) }, icon("download"))
          : null));
      rows.append(row);
    }
    scroll.append(h("table", { class: "file-table plain", "aria-label": listing.title },
      h("thead", {}, h("tr", {},
        h("th", { scope: "col" }), h("th", { scope: "col", class: "col-name", text: "Name" }),
        h("th", { scope: "col", class: "col-modified", text: "Modified" }), h("th", { scope: "col", class: "col-size", text: "Size" }),
        h("th", { scope: "col", class: "col-actions" }, h("span", { class: "sr-only", text: "Download" })))),
      rows));
  }
  main.replaceChildren(header, h("div", { class: "toolbar" }, h("span", { class: "muted small", text: plural(items.length, "item") })), body);
}

// ---- Editor links ----------------------------------------------------

function rowMenu(anchor, item, files) {
  openMenu(anchor, [
    { label: item.folder ? "Open" : "Preview", icon: item.folder ? "folder" : "eye", run: () => open(item, files) },
    item.folder ? null : { label: "Download", icon: "download", run: () => download(item) },
    { label: "Rename", icon: "pencil", run: () => rename(item) },
  ].filter(Boolean), { label: `Actions for ${item.name}` });
}

async function refresh() {
  listing = await call("browse", { id: listing.id });
  render();
}

async function createFolder() {
  const done = await promptName({
    title: "New folder", submit: "Create",
    action: async name => { await call("mkdir", { name }); return true; },
  });
  if (!done) return;
  toast("Folder created.", { kind: "success" });
  await refresh();
}

async function rename(item) {
  const done = await promptName({
    title: `Rename “${item.name}”`, value: item.name, submit: "Rename",
    action: async name => { await call("rename", { id: item.id, name }); return true; },
  });
  if (!done) return;
  toast("Renamed.", { kind: "success" });
  await refresh();
}

function pickFiles() {
  const input = h("input", { type: "file", multiple: true, hidden: true });
  input.addEventListener("change", () => {
    upload([...input.files]);
    input.remove();
  });
  document.body.append(input);
  input.click();
}

/// Uploads `files` into the open folder. A name already taken gets a
/// number, as a visitor cannot replace someone else's file.
function upload(files) {
  if (!files.length) return;
  const folder = listing.id;
  const taken = new Set(listing.items.map(item => item.name));
  for (const file of files) {
    let name = file.name;
    for (let n = 1; taken.has(name); n++) {
      const dot = file.name.lastIndexOf(".");
      name = dot > 0 ? `${file.name.slice(0, dot)} (${n})${file.name.slice(dot)}` : `${file.name} (${n})`;
    }
    taken.add(name);
    transfers.add({
      name, size: file.size, kind: "upload", item: { name, mime: file.type },
      run: (signal, onProgress) => call("upload", { file, folder, name }, { signal, onProgress }),
      onDone: () => { if (listing.id === folder) refresh().catch(() => {}); },
    });
  }
}

function dropUploads() {
  main.addEventListener("dragover", event => {
    if (!listing?.editable || !event.dataTransfer?.types.includes("Files")) return;
    event.preventDefault();
    event.dataTransfer.dropEffect = "copy";
  });
  main.addEventListener("drop", event => {
    if (!listing?.editable || !event.dataTransfer?.files.length) return;
    event.preventDefault();
    upload([...event.dataTransfer.files]);
  });
}

async function browse(id) {
  try {
    listing = await call("browse", { id });
    render();
    $("#page-title")?.focus();
  } catch (error) {
    toast(errorText(error), { kind: "error" });
  }
}

function open(item, files) {
  if (item.folder) return browse(item.id);
  openPreview(call, item, { items: files });
}

function download(item) {
  const destination = chooseDestination(item.name);
  transfers.add({
    name: item.name, size: item.size, kind: "download", item,
    run: (signal, onProgress) => save(call, "download", { id: item.id }, destination, { signal, onProgress }),
  });
}

/// Everything in the open folder, subfolders included, as one ZIP file.
function downloadAll(items) {
  const name = `${listing.title}.zip`;
  const destination = chooseDestination(name);
  transfers.add({
    name, kind: "archive", item: { name },
    run: (signal, onProgress) => save(call, "archive", { ids: items.map(item => item.id), name }, destination, { signal, onProgress }),
  });
}

async function unlock(custom) {
  loading("Opening the shared item…");
  try {
    listing = await call("publicOpen", { token, password: generated, custom, modulusKey: await modulusKey });
  } catch (error) {
    if (custom !== undefined && /password/i.test(errorText(error))) return askPassword(errorText(error));
    message("ban", "Link unavailable", errorText(error));
    return;
  }
  render();
  $("#page-title")?.focus();
}

function askPassword(error) {
  document.title = "Password required";
  const input = h("input", { type: "password", autocomplete: "off", required: true, id: "link-password" });
  const form = h("form", { class: "public-unlock" },
    h("div", { class: "empty-art" }, icon("lock", { size: 36 })),
    h("h1", { text: "This link is protected", id: "page-title", tabIndex: -1 }),
    h("p", { class: "muted", text: "Enter the password you were given with the link." }),
    h("div", { class: "field" }, h("label", { htmlFor: "link-password", text: "Password" }), input),
    error ? h("p", { class: "form-error", role: "alert", text: error }) : null,
    h("button", { type: "submit", class: "btn primary block large", text: "Open" }));
  form.addEventListener("submit", event => {
    event.preventDefault();
    unlock(input.value);
  });
  main.replaceChildren(form);
  input.focus();
}

if (!window.isSecureContext) {
  message("lock", "Link unavailable", "Open this link over HTTPS to view it securely.");
} else if (!token || !generated) {
  message("alert", "Link incomplete", "This link is missing its password, the part after #. Ask for the full link again.");
} else {
  loading("Opening the shared item…");
  dropUploads();
  client = startWorker({ onFatal: text => message("alert", "Could not start", text) });
  call("publicInfo", { token }).then(
    info => info.customPassword ? askPassword() : unlock(),
    error => message("ban", "Link unavailable", errorText(error)));
}
