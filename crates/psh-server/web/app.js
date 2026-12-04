import { fileIcon, previewFile, previewType, previewProgress, chooseDestination, download as save, modulusKey, startWorker } from "./client.js";

const $ = id => document.getElementById(id);
const show = (id, visible) => { $(id).hidden = !visible; };
const text = (id, value) => { $(id).textContent = value; };
const notice = (id, message = "") => {
  text(id, message);
  show(id, Boolean(message));
};

let client;
let working = false;
let view = "files";
let listing;
let pendingItem;
let query = "";
let profile;
let workerAvailable = false;
// A sign-up link is /signup#{token}; the token never reaches the server's logs.
const inviteToken = location.pathname === "/signup" ? decodeURIComponent(location.hash.slice(1)) : "";
let newAccount = false;
const sort = new Intl.Collator(undefined, { numeric: true, sensitivity: "base" });
const date = new Intl.DateTimeFormat(undefined, { dateStyle: "medium" });

async function launchWorker() {
  pendingItem = undefined;
  show("destination", false);
  client?.terminate();
  workerAvailable = false;
  client = startWorker({
    onProgress: value => { previewProgress(value); $("transfer-progress").value = value; },
    onFatal: () => {
      workerAvailable = false;
      $("login-button").disabled = true;
      $("signup-button").disabled = true;
    },
  });
  await client.ready;
  workerAvailable = true;
}

const call = (...args) => client.call(...args);

function setBusy(busy) {
  working = busy;
  document.querySelectorAll("button").forEach(button => { button.disabled = busy; });
  $("login-button").disabled = busy || !workerAvailable;
  $("signup-button").disabled = busy || !workerAvailable || !inviteToken;
  $("workspace").setAttribute("aria-busy", String(busy));
}

function resetLogin() {
  show("login", true);
  show("totp", false);
  text("signin-title", "Sign in to Drive");
  text("signin-description", "Use the account created for you on this instance.");
  $("code").value = "";
}

async function signIn(event, secondFactor) {
  event.preventDefault();
  if (working) return;
  setBusy(true);
  notice("login-error");
  const submit = secondFactor ? "totp-button" : "login-button";
  text(submit, secondFactor ? "Verifying…" : "Signing in…");
  try {
    const password = $("password").value;
    $("password").value = "";
    const result = secondFactor
      ? await call("totp", { code: $("code").value })
      : await call("login", { username: $("username").value, password, modulusKey: await modulusKey });
    if (result.totp && !result.username) {
      show("login", false);
      show("totp", true);
      text("signin-title", "Verify your sign-in");
      text("signin-description", "Enter the six-digit code from your authenticator app.");
      $("code").focus();
    } else {
      resetLogin();
      updateProfile(result);
      if (newAccount) {
        newAccount = false;
        // The photo apps need a photos volume and cannot make one.
        await call("photosVolume").catch(() => {});
      }
      show("signin", false);
      show("workspace", true);
      document.querySelector(".skip").href = "#drive-content";
      await changeView("files");
      $("page-title").focus();
    }
  } catch (error) {
    resetLogin();
    notice("login-error", String(error));
  } finally {
    text(submit, secondFactor ? "Verify and sign in" : "Sign in");
    setBusy(false);
  }
}

async function startSignup() {
  show("login", false);
  show("signup", true);
  text("signin-title", "Create your account");
  text("signin-description", "Checking your invite…");
  if (!inviteToken) {
    text("signin-description", "");
    notice("login-error", "This invite link is incomplete. Ask for the full link again.");
    return;
  }
  try {
    const offer = await call("signupCheck", { token: inviteToken });
    text("signup-domain", `@${offer.domain}`);
    text("signin-description",
      `You are invited to ${bytes(offer.maxSpace)} of end-to-end encrypted storage. The link works once, until ${date.format(offer.expires * 1000)}.`);
    $("signup-button").disabled = false;
    $("signup-username").focus();
  } catch (error) {
    text("signin-description", "");
    notice("login-error", String(error));
  }
}

async function signUp(event) {
  event.preventDefault();
  if (working) return;
  if ($("signup-password").value !== $("signup-confirm").value) {
    notice("login-error", "The passwords do not match.");
    $("signup-confirm").focus();
    return;
  }
  setBusy(true);
  notice("login-error");
  text("signup-button", "Creating keys…");
  let created;
  try {
    created = await call("signup", {
      token: inviteToken,
      username: $("signup-username").value,
      displayName: $("signup-name").value,
      password: $("signup-password").value,
      modulusKey: await modulusKey,
    });
  } catch (error) {
    notice("login-error", String(error));
  } finally {
    text("signup-button", "Create account");
    setBusy(false);
  }
  if (!created) return;
  history.replaceState(null, "", "/web/");
  $("username").value = $("signup-username").value.trim().toLowerCase();
  $("password").value = $("signup-password").value;
  $("signup").reset();
  show("signup", false);
  newAccount = true;
  await signIn(new Event("submit"));
}

function bytes(value) {
  const units = ["B", "KiB", "MiB", "GiB", "TiB"];
  let unit = 0;
  while (value >= 1024 && unit < units.length - 1) {
    value /= 1024;
    unit++;
  }
  return `${new Intl.NumberFormat(undefined, { maximumFractionDigits: unit ? 1 : 0 }).format(value)} ${units[unit]}`;
}

function updateProfile(next) {
  profile = next;
  const initial = Array.from(profile.displayName)[0]?.toLocaleUpperCase() ?? "D";
  text("avatar", initial);
  text("account-avatar", initial);
  text("identity-name", profile.displayName);
  text("display-name", profile.displayName);
  text("profile-email", profile.email);
  text("profile-user", profile.username);
  text("profile-totp", profile.totp ? "Enabled" : "Off");
  const quota = `${bytes(profile.used)} of ${bytes(profile.quota)}`;
  text("quota-label", quota);
  text("profile-quota", quota);
  $("quota-meter").value = profile.quota ? Math.min(1, profile.used / profile.quota) : 0;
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

function icon(kind) {
  const element = document.createElement("span");
  element.className = `icon ${kind}`;
  element.setAttribute("aria-hidden", "true");
  return element;
}

function chooseDestinationFolder(action, item) {
  pendingItem = { action, id: item.id, originalName: item.name, parents: listing.crumbs.map(folder => folder.id) };
  text("destination-label", `Choose a folder for “${item.name}”`);
  text("paste-item", action === "move" ? "Move here" : "Copy here");
  show("destination", true);
  $("paste-item").focus();
}

$("cancel-destination").onclick = () => { pendingItem = undefined; show("destination", false); };
$("paste-item").onclick = () => {
  const item = pendingItem;
  const sameFolder = item.parents.at(-1) === listing.id;
  if (item.action === "move" && sameFolder) return notice("drive-error", "Choose another folder to move this item.");
  openDialog({
    title: item.action === "move" ? "Move item" : "Copy item",
    description: `Destination: ${listing.crumbs.map(folder => folder.name).join(" / ")}`,
    name: sameFolder ? "Copy of " + item.originalName : item.originalName,
    submit: item.action === "move" ? "Move" : "Copy",
    action: async () => {
      await call(item.action, { ...item, name: $("dialog-name").value });
      pendingItem = undefined;
      show("destination", false);
      await changed(item.action === "move" ? "Item moved." : "Item copied.");
    },
  });
};

function render() {
  if (!listing) return;
  text("page-title", listing.title);
  const trail = $("breadcrumbs");
  trail.replaceChildren();
  listing.crumbs.forEach((crumb, index) => {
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

  const filter = $("filter").value.trim().toLocaleLowerCase();
  const items = listing.items.filter(item => !filter || item.name?.toLocaleLowerCase().includes(filter));
  const searching = view === "search";
  if (!searching) items.sort((a, b) => Number(b.folder) - Number(a.folder) || sort.compare(a.name ?? "", b.name ?? ""));
  const count = searching ? listing.total : listing.items.length;
  const noun = searching ? (count === 1 ? "result" : "results") : (count === 1 ? "item" : "items");
  text("item-count", filter ? `${items.length} of ${listing.items.length} ${noun}`
    : searching && listing.total > items.length ? `Showing ${items.length} of ${count} ${noun}`
      : `${items.length} ${noun}`);
  show("empty", !items.length);
  show("listing", Boolean(items.length));
  if (!items.length) {
    text("empty-title", filter || searching ? "No matching items" : view === "trash" ? "Trash is empty" : "This folder is empty");
    text("empty-text", filter || searching ? "Try a different name." : view === "trash"
      ? "Items you move to trash appear here." : "Upload files or create a folder to get started.");
  }

  const rows = document.createDocumentFragment();
  for (const item of items) {
    const row = rows.appendChild(document.createElement("tr"));
    row.dataset.id = item.id;
    const name = item.name ?? "Encrypted item";
    const label = document.createElement("span");
    label.className = "name";
    label.textContent = name;
    let opener;
    if (searching) {
      opener = button("", () => reveal(item), "row-name");
      opener.setAttribute("aria-label", `Show ${name} in ${["My files", ...item.path].join(" / ")}`);
    } else if (view === "files" && item.name) {
      opener = button("", () => item.folder ? browse(item.id) : openFile(item), "row-name");
      if (!item.folder) opener.setAttribute("aria-label", `${previewType(name) ? "Preview" : "Download"} ${name}`);
    } else {
      opener = document.createElement("span");
      opener.className = "row-plain";
    }
    opener.append(item.folder ? icon("folder") : fileIcon(name), label);
    if (item.link) {
      const badge = document.createElement("span");
      badge.className = "badge";
      badge.textContent = "Link";
      badge.title = "Anyone with the public link can open this item.";
      opener.append(badge);
    }
    const cell = row.insertCell();
    cell.append(opener);
    if (searching) {
      const where = cell.appendChild(document.createElement("span"));
      where.className = "row-path";
      where.textContent = ["My files", ...item.path].join(" / ");
    }
    row.insertCell().textContent = item.modified ? date.format(item.modified * 1000) : "—";

    const menu = document.createElement("details");
    menu.className = "row-menu";
    const summary = document.createElement("summary");
    summary.textContent = "···";
    summary.setAttribute("aria-label", `Actions for ${name}`);
    const options = document.createElement("div");
    const option = (title, action, style) => options.append(button(title, () => {
      menu.open = false;
      action();
    }, style));
    if (searching) {
      option(item.folder ? "Open folder" : "Show in folder", () => reveal(item));
    } else if (view === "trash") {
      option("Restore", () => changeItem("restore", item));
      option("Delete permanently", () => confirmItem("delete", item), "danger");
    } else {
      if (!item.folder && item.name) option("Download", () => download(item));
      if (item.name) option(item.link ? "Public link" : "Create public link", () => linkDialog(item));
      if (item.name) {
        option("Move to…", () => chooseDestinationFolder("move", item));
        option("Copy to…", () => chooseDestinationFolder("copy", item));
      }
      option("Rename", () => nameDialog(item));
      option("Move to trash", () => confirmItem("remove", item), "danger");
    }
    menu.append(summary, options);
    row.insertCell().append(menu);
  }
  $("rows").replaceChildren(rows);
}

async function refreshListing(id) {
  if (view === "search") {
    const result = await call("search", { query });
    listing = { title: `Results for “${query}”`, crumbs: [], ...result };
  } else {
    listing = await call(view === "trash" ? "trash" : "browse", { id });
  }
  render();
}

function markView(next) {
  view = next;
  show("destination", next === "files" && Boolean(pendingItem));
  document.querySelectorAll("[data-view]").forEach(button => {
    if (button.dataset.view === next) button.setAttribute("aria-current", "page");
    else button.removeAttribute("aria-current");
  });
  show("explorer", next !== "account");
  show("account", next === "account");
  show("new-folder", next === "files");
  show("upload", next === "files");
  $("filter").value = "";
}

function search(input) {
  query = input.trim();
  if (!query) return;
  run(async () => {
    markView("search");
    $("breadcrumbs").replaceChildren();
    listing = undefined;
    show("listing", false);
    show("empty", false);
    $("page-title").textContent = `Results for “${query}”`;
    $("item-count").textContent = "Searching… The first search reads every folder once.";
    await refreshListing();
    $("page-title").focus();
  });
}

function reveal(item) {
  run(async () => {
    listing = await call("reveal", { id: item.id });
    markView("files");
    render();
    const row = [...document.querySelectorAll("#rows tr")].find(row => row.dataset.id === item.id);
    (row?.querySelector(".row-name") ?? $("page-title")).focus();
    if (row && !item.folder) row.classList.add("found");
  });
}

async function changeView(next) {
  const files = next === "files";
  markView(next);
  $("breadcrumbs").replaceChildren();
  $("search-input").value = "";
  notice("drive-error");
  notice("account-error");
  if (next === "account") {
    try { updateProfile(await call("account")); } catch (error) { notice("account-error", String(error)); }
    return;
  }
  listing = undefined;
  show("listing", false);
  show("empty", false);
  text("page-title", files ? "My files" : "Trash");
  text("item-count", "Loading…");
  try { await refreshListing(); } catch (error) {
    text("item-count", "");
    notice("drive-error", String(error));
  }
}

async function run(action, errorId = "drive-error") {
  if (working) return;
  setBusy(true);
  notice(errorId);
  try { await action(); } catch (error) { notice(errorId, String(error)); }
  finally { setBusy(false); }
}

function browse(id) {
  run(async () => {
    $("filter").value = "";
    await refreshListing(id);
    $("page-title").focus();
  });
}

function transfer(label) {
  text("transfer-label", label);
  $("transfer-progress").removeAttribute("value");
  show("transfer", true);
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
    transfer(`Downloading ${item.name}`);
    try {
      const name = await save(call, item, destination);
      if (name) text("feedback", `Saved ${name}.`);
    } finally { show("transfer", false); }
  });
}

async function changed(message) {
  text("feedback", message);
  try {
    await refreshListing();
  } catch (error) {
    notice("drive-error", `${message} Refresh the list to see the change. ${error}`);
  }
  try {
    updateProfile(await call("account"));
  } catch {
    // The operation already succeeded. The Account view fetches fresh quota.
  }
}

function changeItem(action, item) {
  return run(async () => {
    await call(action, { id: item.id });
    await changed("Item restored.");
  });
}

let dialogAction;
function openDialog({ title, description, name, optional = false, max = 255, submit, action }) {
  const named = name !== undefined;
  text("dialog-title", title);
  text("dialog-description", description ?? "");
  text("dialog-submit", submit);
  show("dialog-description", Boolean(description));
  show("dialog-name", named);
  show("dialog-name-label", named);
  $("dialog-name").required = named && !optional;
  $("dialog-name").maxLength = max;
  $("dialog-name").value = name ?? "";
  notice("dialog-error");
  dialogAction = action;
  $("dialog").showModal();
  if (named) $("dialog-name").select();
  else $("dialog-cancel").focus();
}

let linkItem;
let linkUrl;
function showLink(link) {
  linkUrl = link?.url;
  text("link-title", link ? "Public link" : "Create a public link?");
  text("link-description", link
    ? `Anyone with this link can view and download “${linkItem.name}” without an account. The part after # is the password; it never reaches the server.`
    : `Anyone with the link will be able to view and download “${linkItem.name}”${linkItem.folder ? " and everything in it" : ""} without an account.`);
  show("link-row", Boolean(link));
  $("link-url").value = link?.url ?? "";
  show("link-remove", Boolean(link));
  show("link-create", !link);
  notice("link-error");
}

function linkDialog(item) {
  run(async () => {
    linkItem = item;
    showLink(await call("link", { id: item.id }));
    $("link-dialog").showModal();
    $(linkUrl ? "link-copy" : "link-create").focus();
  });
}

function nameDialog(item) {
  openDialog({
    title: item ? "Rename item" : "New folder",
    name: item?.name ?? "",
    submit: item ? "Save name" : "Create folder",
    action: async () => {
      await call(item ? "rename" : "mkdir", { id: item?.id, name: $("dialog-name").value });
      await changed(item ? "Name saved." : "Folder created.");
    },
  });
}

function confirmItem(action, item) {
  const permanent = action === "delete";
  openDialog({
    title: permanent ? "Delete permanently?" : "Move to trash?",
    description: permanent ? `“${item.name ?? "Encrypted item"}” will be deleted permanently.`
      : `You can restore “${item.name ?? "Encrypted item"}” from Trash.`,
    submit: permanent ? "Delete permanently" : "Move to trash",
    action: async () => {
      await call(action, { id: item.id });
      await changed(permanent ? "Item deleted." : "Item moved to trash.");
    },
  });
}

$("login").addEventListener("submit", event => signIn(event, false));
$("totp").addEventListener("submit", event => signIn(event, true));
$("cancel-login").onclick = () => run(async () => {
  await call("logout");
  resetLogin();
  $("username").focus();
}, "login-error");

$("logout").onclick = () => run(async () => {
  let error;
  try { await call("logout"); } catch (failure) { error = failure; }
  show("workspace", false);
  show("signin", true);
  document.querySelector(".skip").href = "#content";
  listing = profile = undefined;
  query = "";
  $("search-input").value = "";
  $("rows").replaceChildren();
  $("breadcrumbs").replaceChildren();
  for (const id of ["identity-name", "display-name", "profile-email", "profile-user"]) text(id, "");
  resetLogin();
  notice("login-error", error ? "Signed out here. The server could not confirm session revocation." : "");
  await launchWorker();
}, "login-error");

document.querySelectorAll("[data-view]").forEach(button => {
  button.onclick = () => run(async () => {
    await changeView(button.dataset.view);
    $(view === "account" ? "account-title" : "page-title").focus();
  });
});
document.addEventListener("click", event => {
  document.querySelectorAll(".row-menu[open]").forEach(menu => {
    if (!menu.contains(event.target)) menu.open = false;
  });
});
document.addEventListener("keydown", event => {
  if (event.key === "Escape" && !working) document.querySelectorAll(".row-menu[open]").forEach(menu => {
    menu.open = false;
    menu.querySelector("summary").focus();
  });
});
$("edit-profile").onclick = () => openDialog({
  title: "Edit display name", name: profile.displayName, optional: true, max: 160,
  submit: "Save display name",
  action: async () => {
    updateProfile(await call("profile", { name: $("dialog-name").value }));
    text("feedback", "Display name saved.");
  },
});
$("change-password").onclick = () => {
  $("password-form").reset();
  $("password-username").value = profile.username;
  show("password-code", profile.totp);
  show("password-code-label", profile.totp);
  $("password-code").required = profile.totp;
  notice("password-error");
  $("password-dialog").showModal();
  $("password-current").focus();
};
$("password-cancel").onclick = () => $("password-dialog").close();
$("password-dialog").addEventListener("cancel", event => { if (working) event.preventDefault(); });
$("password-form").onsubmit = event => {
  event.preventDefault();
  if ($("password-new").value !== $("password-confirm").value) {
    notice("password-error", "The new passwords do not match.");
    $("password-confirm").focus();
    return;
  }
  run(async () => {
    await call("password", {
      current: $("password-current").value,
      new: $("password-new").value,
      code: profile.totp ? $("password-code").value : undefined,
    });
    $("password-form").reset();
    $("password-dialog").close();
    text("feedback", "Password changed. Other sessions were signed out.");
    notice("account-error");
  }, "password-error");
};
$("refresh").onclick = () => run(() => refreshListing());
$("filter").oninput = render;
$("search").onsubmit = event => {
  event.preventDefault();
  search($("search-input").value);
};
$("new-folder").onclick = () => nameDialog();
$("upload").onclick = () => $("files").click();
$("files").onchange = () => {
  const files = Array.from($("files").files);
  $("files").value = "";
  if (!files.length) return;
  run(async () => {
    const errors = [];
    try {
      for (const file of files) {
        transfer(`Uploading ${file.name}`);
        try { await call("upload", file); } catch (error) { errors.push(`${file.name}: ${error}`); }
      }
      await changed("Upload finished.");
      if (errors.length) notice("drive-error", errors.join(" "));
    } finally { show("transfer", false); }
  });
};
$("dialog-cancel").onclick = () => $("dialog").close();
$("link-close").onclick = () => $("link-dialog").close();
$("link-dialog").addEventListener("cancel", event => { if (working) event.preventDefault(); });
$("link-create").onclick = () => run(async () => {
  showLink(await call("linkCreate", { id: linkItem.id }));
  text("feedback", "Public link created.");
  await refreshListing().catch(() => {});
  $("link-copy").focus();
}, "link-error");
$("link-remove").onclick = () => run(async () => {
  await call("linkDelete", { id: linkItem.id });
  $("link-dialog").close();
  await changed("Public link removed.");
}, "link-error");
$("link-copy").onclick = () => {
  navigator.clipboard?.writeText(linkUrl)
    .then(() => text("feedback", "Link copied."))
    .catch(() => $("link-url").select()) ?? $("link-url").select();
};
$("dialog").addEventListener("cancel", event => { if (working) event.preventDefault(); });
$("dialog-form").onsubmit = event => {
  event.preventDefault();
  run(async () => {
    await dialogAction();
    $("dialog").close();
  }, "dialog-error");
};

$("signup").onsubmit = signUp;
if (window.isSecureContext) {
  launchWorker().then(() => {
    $("login-button").disabled = false;
    if (inviteToken || location.pathname === "/signup") return startSignup();
  }).catch(error => notice("login-error", String(error)));
} else {
  notice("login-error", "Open Drive over HTTPS or on localhost to sign in securely.");
}
