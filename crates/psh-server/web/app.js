const $ = id => document.getElementById(id);
const show = (id, visible) => { $(id).hidden = !visible; };
const text = (id, value) => { $(id).textContent = value; };
const notice = (id, message = "") => {
  text(id, message);
  show(id, Boolean(message));
};

let worker;
let ready;
let pending;
let sequence = 0;
let working = false;
let view = "files";
let listing;
let profile;
let workerAvailable = false;
const sort = new Intl.Collator(undefined, { numeric: true, sensitivity: "base" });
const date = new Intl.DateTimeFormat(undefined, { dateStyle: "medium" });
const modulusKey = window.isSecureContext
  ? fetch("/web/modulus.asc").then(response => response.ok ? response.text() : null).catch(() => null)
  : Promise.resolve(null);

async function launchWorker() {
  worker?.terminate();
  workerAvailable = false;
  worker = new Worker("/web/worker.js", { type: "module" });
  ready = new Promise((resolve, reject) => {
    const fail = message => {
      workerAvailable = false;
      $("login-button").disabled = true;
      reject(message);
      pending?.reject(message);
      pending = undefined;
    };
    worker.onmessage = ({ data }) => {
      if (data.fatal) return fail(data.fatal);
      if (data.ready) {
        workerAvailable = true;
        return resolve();
      }
      if (typeof data.progress === "number") {
        $("transfer-progress").value = data.progress;
      } else if (pending?.id === data.id) {
        const { resolve, reject } = pending;
        pending = undefined;
        if (data.error) reject(data.error);
        else resolve(data.value);
      }
    };
    worker.onerror = () => fail("The browser client could not load. Reload this page and try again.");
  });
  return ready;
}

async function call(command, payload = {}, transferred = []) {
  await ready;
  return new Promise((resolve, reject) => {
    const id = ++sequence;
    pending = { id, resolve, reject };
    try {
      worker.postMessage({ id, command, payload }, transferred);
    } catch (error) {
      pending = undefined;
      reject(error);
    }
  });
}

function setBusy(busy) {
  working = busy;
  document.querySelectorAll("button").forEach(button => { button.disabled = busy; });
  $("login-button").disabled = busy || !workerAvailable;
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

  const query = $("filter").value.trim().toLocaleLowerCase();
  const items = listing.items.filter(item => !query || item.name?.toLocaleLowerCase().includes(query));
  items.sort((a, b) => Number(b.folder) - Number(a.folder) || sort.compare(a.name ?? "", b.name ?? ""));
  text("item-count", query ? `${items.length} of ${listing.items.length} items`
    : `${items.length} ${items.length === 1 ? "item" : "items"}`);
  show("empty", !items.length);
  show("listing", Boolean(items.length));
  if (!items.length) {
    text("empty-title", query ? "No matching items" : view === "trash" ? "Trash is empty" : "This folder is empty");
    text("empty-text", query ? "Try a different name." : view === "trash"
      ? "Items you move to trash appear here." : "Upload files or create a folder to get started.");
  }

  const rows = document.createDocumentFragment();
  for (const item of items) {
    const row = rows.appendChild(document.createElement("tr"));
    const name = item.name ?? "Encrypted item";
    const label = document.createElement("span");
    label.textContent = name;
    let opener;
    if (view === "files" && item.name) {
      opener = button("", () => item.folder ? browse(item.id) : download(item), "row-name");
      if (!item.folder) opener.setAttribute("aria-label", `Download ${name}`);
    } else {
      opener = document.createElement("span");
      opener.className = "row-plain";
    }
    opener.append(icon(item.folder ? "folder" : "file"), label);
    row.insertCell().append(opener);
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
    if (view === "trash") {
      option("Restore", () => changeItem("restore", item));
      option("Delete permanently", () => confirmItem("delete", item), "danger");
    } else {
      if (!item.folder && item.name) option("Download", () => download(item));
      option("Rename", () => nameDialog(item));
      option("Move to trash", () => confirmItem("remove", item), "danger");
    }
    menu.append(summary, options);
    row.insertCell().append(menu);
  }
  $("rows").replaceChildren(rows);
}

async function refreshListing(id) {
  listing = await call(view === "trash" ? "trash" : "browse", { id });
  render();
}

async function changeView(next) {
  view = next;
  const files = next === "files";
  document.querySelectorAll("[data-view]").forEach(button => {
    if (button.dataset.view === next) button.setAttribute("aria-current", "page");
    else button.removeAttribute("aria-current");
  });
  show("explorer", next !== "account");
  show("account", next === "account");
  show("new-folder", files);
  show("upload", files);
  $("breadcrumbs").replaceChildren();
  $("filter").value = "";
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

// Where the user wants the file, asked while the click still counts as a
// user gesture. Browsers without a save dialog get null and save through
// the worker's temporary file instead.
function chooseDestination(name) {
  if (!window.showSaveFilePicker || !window.isSecureContext) return Promise.resolve(null);
  return showSaveFilePicker({ suggestedName: name })
    .then(handle => handle.createWritable())
    .catch(error => error?.name === "AbortError" ? "cancelled" : null);
}

function download(item) {
  const destination = chooseDestination(item.name);
  run(async () => {
    const stream = await destination;
    if (stream === "cancelled") return;
    transfer(`Downloading ${item.name}`);
    try {
      let result;
      try {
        result = stream
          ? await call("download", { id: item.id, stream }, [stream])
          : await call("download", { id: item.id });
      } catch (error) {
        // This browser cannot hand the picked file to the worker.
        if (error?.name !== "DataCloneError") throw error;
        await stream.abort().catch(() => {});
        result = await call("download", { id: item.id });
      }
      if (result.saved) {
        text("feedback", `Saved ${result.name}.`);
        return;
      }
      const { name, blob } = result;
      const url = URL.createObjectURL(blob);
      const link = document.createElement("a");
      link.href = url;
      link.download = name;
      document.body.append(link);
      link.click();
      link.remove();
      setTimeout(() => URL.revokeObjectURL(url), 60_000);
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
$("refresh").onclick = () => run(() => refreshListing());
$("filter").oninput = render;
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
$("dialog").addEventListener("cancel", event => { if (working) event.preventDefault(); });
$("dialog-form").onsubmit = event => {
  event.preventDefault();
  run(async () => {
    await dialogAction();
    $("dialog").close();
  }, "dialog-error");
};

if (window.isSecureContext) {
  launchWorker().then(() => { $("login-button").disabled = false; })
    .catch(error => notice("login-error", String(error)));
} else {
  notice("login-error", "Open Drive over HTTPS or on localhost to sign in securely.");
}
