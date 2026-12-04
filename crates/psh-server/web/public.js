// A public link: /urls/{token}#{password}. The password in the fragment
// never reaches the server; the worker uses it for the SRP handshake and
// to unlock the shared item's keys.
import { fileIcon, previewFile, previewType, previewProgress, chooseDestination, download as save, modulusKey, startWorker } from "./client.js";

const $ = id => document.getElementById(id);
const show = (id, visible) => { $(id).hidden = !visible; };
const text = (id, value) => { $(id).textContent = value; };
const notice = (message = "") => {
  text("error", message);
  show("error", Boolean(message));
};
const sort = new Intl.Collator(undefined, { numeric: true, sensitivity: "base" });
const date = new Intl.DateTimeFormat(undefined, { dateStyle: "medium" });

let client;
let listing;
let working = false;

function setBusy(busy) {
  working = busy;
  document.querySelectorAll("button").forEach(button => { button.disabled = busy; });
  document.body.setAttribute("aria-busy", String(busy));
}

async function run(action) {
  if (working) return;
  setBusy(true);
  notice();
  try { await action(); } catch (error) { notice(String(error)); }
  finally { setBusy(false); }
}

function button(label, action, className = "") {
  const element = document.createElement("button");
  element.type = "button";
  element.className = className;
  element.textContent = label;
  element.disabled = working;
  element.addEventListener("click", action);
  return element;
}

function render() {
  document.title = `${listing.title} · Drive`;
  text("page-title", listing.title);
  const trail = $("breadcrumbs");
  trail.replaceChildren();
  if (listing.crumbs.length > 1) listing.crumbs.forEach((crumb, index) => {
    const current = index === listing.crumbs.length - 1;
    const element = current ? document.createElement("span") : button(crumb.name, () => browse(crumb.id));
    if (current) {
      element.textContent = crumb.name;
      element.setAttribute("aria-current", "page");
    }
    if (index) {
      const divider = document.createElement("span");
      divider.textContent = "›";
      divider.setAttribute("aria-hidden", "true");
      trail.append(divider);
    }
    trail.append(element);
  });

  const items = [...listing.items];
  items.sort((a, b) => Number(b.folder) - Number(a.folder) || sort.compare(a.name ?? "", b.name ?? ""));
  text("item-count", `${items.length} ${items.length === 1 ? "item" : "items"}`);
  show("empty", !items.length);
  show("listing", Boolean(items.length));
  const rows = document.createDocumentFragment();
  for (const item of items) {
    const row = rows.appendChild(document.createElement("tr"));
    const name = item.name ?? "Encrypted item";
    const label = document.createElement("span");
    label.className = "name";
    label.textContent = name;
    const icon = document.createElement("span");
    icon.className = `icon ${item.folder ? "folder" : "file"}`;
    icon.setAttribute("aria-hidden", "true");
    let opener;
    if (item.name) {
      opener = button("", () => item.folder ? browse(item.id) : openFile(item), "row-name");
      if (!item.folder) opener.setAttribute("aria-label", `${previewType(name) ? "Preview" : "Download"} ${name}`);
    } else {
      opener = document.createElement("span");
      opener.className = "row-plain";
    }
    opener.append(item.folder ? icon : fileIcon(name), label);
    row.insertCell().append(opener);
    row.insertCell().textContent = item.modified ? date.format(item.modified * 1000) : "—";
    const action = row.insertCell();
    if (!item.folder && item.name) action.append(button("Download", () => download(item), "outline"));
  }
  $("rows").replaceChildren(rows);
}

function browse(id) {
  run(async () => {
    listing = await client.call("browse", { id });
    render();
    $("page-title").focus();
  });
}

function openFile(item) {
  const type = previewType(item.name);
  if (!type) return download(item);
  const opener = document.activeElement;
  run(() => previewFile(client.call, item, type, opener));
}

function download(item) {
  const destination = chooseDestination(item.name);
  run(async () => {
    text("transfer-label", `Downloading ${item.name}`);
    $("transfer-progress").removeAttribute("value");
    show("transfer", true);
    try {
      const name = await save(client.call, item, destination);
      if (name) text("feedback", `Saved ${name}.`);
    } finally { show("transfer", false); }
  });
}

const token = decodeURIComponent(location.pathname.split("/")[2] ?? "");
const password = decodeURIComponent(location.hash.slice(1));
if (!window.isSecureContext) {
  text("page-title", "Link unavailable");
  notice("Open this link over HTTPS to view it securely.");
} else if (!token || !password) {
  text("page-title", "Link incomplete");
  notice("This link is missing its password, the part after #. Ask for the full link again.");
} else {
  client = startWorker({ onProgress: value => { previewProgress(value); $("transfer-progress").value = value; } });
  run(async () => {
    try {
      listing = await client.call("publicOpen", { token, password, modulusKey: await modulusKey });
    } catch (error) {
      text("page-title", "Link unavailable");
      throw error;
    }
    render();
  });
}
