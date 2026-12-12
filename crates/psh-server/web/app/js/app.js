// The Drive app: sign-in and sign-up, the workspace shell, routing,
// uploads and shortcuts. Views live in explorer.js and settings.js.

import { h, $, $$, announce } from "./dom.js";
import { icon } from "./icons.js";
import { bytes, dateTime, percentText, plural } from "./format.js";
import { startWorker, modulusKey } from "./worker-client.js";
import { toast, modal, promptName, openMenu, closeMenu, errorText } from "./ui.js";
import { Transfers } from "./transfers.js";
import { Explorer } from "./explorer.js";
import { renderShared } from "./shared.js";
import { Photos } from "./photos.js";
import { renderComputers } from "./computers.js";
import { applyPluginTheme, chosenTheme, pluginTemplates } from "./plugins.js";
import { renderSettings, initial, THEMES, currentTheme, setTheme } from "./settings.js";

class App {
  constructor() {
    this.client = null;
    this.ready = false;
    this.profile = null;
    this.rootId = null;
    this.route = { name: "files" };
    this.instanceName = "Axion";
    this.trashRetentionDays = null;
    // New-file templates from plugins, for the New menu.
    this.templates = [];
    this.call = (...args) => this.client.call(...args);
    this.explorer = new Explorer(this);
    this.photos = new Photos(this);
    this.transfers = new Transfers({ onSettled: () => this.afterTransfers() });
    // A sign-up link is /signup#{token}; the token never reaches the server's logs.
    this.inviteToken = location.pathname === "/signup" ? decodeURIComponent(location.hash.slice(1)) : "";
    this.newAccount = false;
    this.refreshTimer = null;
  }

  // ---- Worker ----------------------------------------------------------

  async launchWorker() {
    this.client?.terminate();
    this.ready = false;
    this.client = startWorker({
      onChange: () => this.remoteChange(),
      onSession: sealed => {
        // Only a signed-in worker sends one; sign-out removes it.
        if (sealed) sessionStorage.setItem(SESSION_KEY, sealed);
      },
      onFatal: message => {
        this.ready = false;
        $("#login-button").disabled = true;
        $("#signup-button").disabled = true;
        this.authError(message);
      },
    });
    await this.client.ready;
    this.ready = true;
  }

  /// Name, announcement and trash retention the operator set. Failures
  /// keep the defaults: the page works without them.
  async loadInstance() {
    try {
      const response = await fetch("/axion/v1/instance", { credentials: "omit", cache: "no-store" });
      if (!response.ok) return;
      const info = await response.json();
      if (typeof info.Name === "string" && info.Name) this.instanceName = info.Name;
      this.trashRetentionDays = info.TrashRetentionDays ?? null;
      const banner = $("#announcement");
      banner.textContent = info.Announcement ?? "";
      banner.hidden = !info.Announcement;
      for (const mark of $$(".brand-wordmark")) {
        mark.alt = this.instanceName;
        // A custom name replaces the Axion wordmark with plain text.
        if (this.instanceName !== "Axion") mark.replaceWith(h("span", { class: "brand-name", text: this.instanceName }));
      }
      if (!$("#auth").hidden) {
        document.title = this.instanceName;
        if (!$("#login").hidden) $("#auth-description").textContent = `to continue to ${this.instanceName}`;
      }
    } catch { /* Offline or blocked: keep the defaults. */ }
  }

  // ---- Sign-in ---------------------------------------------------------

  authError(message = "") {
    $("#auth-error").textContent = message;
    $("#auth-error").hidden = !message;
  }

  authStep(step) {
    $("#login").hidden = step !== "login";
    $("#totp").hidden = step !== "totp";
    $("#signup").hidden = step !== "signup";
    const copy = {
      login: ["Sign in", `to continue to ${this.instanceName}`],
      totp: ["Two-factor authentication", "Enter the code from your authenticator app."],
      signup: ["Create your account", "Checking your invite…"],
    }[step];
    $("#auth-title").textContent = copy[0];
    $("#auth-description").textContent = copy[1];
  }

  async signIn(event, secondFactor) {
    event?.preventDefault();
    const submit = secondFactor ? $("#totp-button") : $("#login-button");
    if (submit.classList.contains("loading")) return;
    submit.classList.add("loading");
    submit.disabled = true;
    this.authError();
    try {
      const password = $("#password").value;
      $("#password").value = "";
      const result = secondFactor
        ? await this.call("totp", { code: $("#code").value.trim() })
        : await this.call("login", { username: $("#username").value, password, modulusKey: await modulusKey });
      if (result.totp && !result.username) {
        this.authStep("totp");
        $("#code").focus();
        return;
      }
      $("#code").value = "";
      this.setProfile(result);
      const keep = $("#keep-signed-in").checked;
      try { localStorage.setItem(KEEP_CHOICE, keep ? "1" : "0"); } catch { /* private mode */ }
      if (keep) this.keepSignedIn();
      if (this.newAccount) {
        this.newAccount = false;
        // The photo apps need a photos volume and cannot make one.
        await this.call("photosVolume").catch(() => {});
      }
      this.enterWorkspace();
    } catch (error) {
      this.authStep("login");
      this.authError(errorText(error));
      $("#password").focus();
    } finally {
      submit.classList.remove("loading");
      submit.disabled = !this.ready;
    }
  }

  /// Saves a kept session for new tabs (see worker.js), replacing and
  /// ending an older one. Failing leaves this tab signed in as it is.
  async keepSignedIn() {
    try {
      const sealed = await this.call("keep");
      const old = keptSession();
      localStorage.setItem(KEPT_KEY, sealed);
      if (old) this.call("forget", { sealed: old }).catch(() => {});
    } catch (error) {
      toast(`Could not keep you signed in: ${errorText(error)}`, { kind: "error" });
    }
  }

  /// After a password or 2FA change, or signing out other sessions, the
  /// kept session has ended or holds stale keys: keep a new one.
  renewKept() {
    if (keptSession()) return this.keepSignedIn();
  }

  /// Resumes the session this tab saved before a reload, or with `kept`,
  /// forks a session from the one this browser keeps. Returns whether it
  /// worked; if not, the saved copy is dropped and sign-in shows.
  async resume(sealed, kept = false) {
    try {
      this.setProfile(await this.call(kept ? "resumeKept" : "resume", { sealed }));
      this.enterWorkspace();
      return true;
    } catch {
      if (kept) localStorage.removeItem(KEPT_KEY);
      else sessionStorage.removeItem(SESSION_KEY);
      this.watchKey = null;
      this.watchedPhotos = false;
      this.profile = null;
      this.authStep("login");
      return false;
    }
  }

  async startSignup() {
    this.authStep("signup");
    if (!this.inviteToken) {
      $("#auth-description").textContent = "";
      this.authError("This invite link is incomplete. Ask for the full link again.");
      return;
    }
    try {
      const offer = await this.call("signupCheck", { token: this.inviteToken });
      $("#signup-domain").textContent = `@${offer.domain}`;
      $("#auth-description").textContent =
        `You’re invited to ${bytes(offer.maxSpace)} of end-to-end encrypted storage. This link works once, until ${dateTime(offer.expires)}.`;
      $("#signup-button").disabled = false;
      focusIfIdle($("#signup-username"));
    } catch (error) {
      $("#auth-description").textContent = "";
      this.authError(errorText(error));
    }
  }

  async signUp(event) {
    event.preventDefault();
    if ($("#signup-password").value !== $("#signup-confirm").value) {
      this.authError("The passwords do not match.");
      $("#signup-confirm").focus();
      return;
    }
    const submit = $("#signup-button");
    submit.classList.add("loading");
    submit.disabled = true;
    this.authError();
    let created;
    try {
      created = await this.call("signup", {
        token: this.inviteToken,
        username: $("#signup-username").value,
        displayName: $("#signup-name").value,
        password: $("#signup-password").value,
        modulusKey: await modulusKey,
      });
    } catch (error) {
      this.authError(errorText(error));
    } finally {
      submit.classList.remove("loading");
      submit.disabled = false;
    }
    if (!created) return;
    history.replaceState(null, "", "/web/");
    $("#username").value = $("#signup-username").value.trim().toLowerCase();
    $("#password").value = $("#signup-password").value;
    $("#signup").reset();
    this.newAccount = true;
    this.authStep("login");
    await this.signIn(null, false);
  }

  passwordStrength() {
    const value = $("#signup-password").value;
    let score = 0;
    if (value.length >= 8) score++;
    if (value.length >= 12) score++;
    if (/[a-z]/.test(value) && /[A-Z]/.test(value)) score++;
    if (/\d/.test(value) && /[^A-Za-z0-9]/.test(value) || value.length >= 16) score++;
    $(".strength").dataset.score = value ? String(Math.max(1, score)) : "0";
    $("#strength-hint").textContent = !value ? "At least 8 characters. A long passphrase is best."
      : ["Too short.", "Weak. Add length.", "Fair. Longer is better.", "Good.", "Strong."][value.length < 8 ? 0 : score];
  }

  async signOut() {
    if (this.transfers.active) {
      const ok = await modal({ title: "Sign out?", description: "Transfers in progress will stop.", submit: "Sign out", danger: true, action: () => true });
      if (!ok) return;
      this.transfers.cancelAll();
    }
    sessionStorage.removeItem(SESSION_KEY);
    const kept = keptSession();
    localStorage.removeItem(KEPT_KEY);
    if (kept) await this.call("forget", { sealed: kept }).catch(() => {});
    let failed = false;
    try { await this.call("logout"); } catch { failed = true; }
    this.explorer.reset();
    this.photos.reset();
    this.transfers.jobs = [];
    this.transfers.render();
    this.profile = null;
    this.rootId = null;
    $("#workspace").hidden = true;
    $("#auth").hidden = false;
    $("#main").replaceChildren();
    history.replaceState(null, "", "/web/");
    document.title = this.instanceName;
    this.authStep("login");
    this.authError(failed ? "Signed out here. The server could not confirm that the session ended." : "");
    await this.launchWorker();
    $("#login-button").disabled = false;
    focusIfIdle($("#username"));
  }

  // ---- Workspace -------------------------------------------------------

  enterWorkspace() {
    $("#auth").hidden = true;
    $("#workspace").hidden = false;
    if (!location.hash.startsWith("#/")) history.replaceState(null, "", "#/files");
    this.routeChanged();
    $("#main").focus();
  }

  setProfile(profile) {
    this.profile = profile;
    $("#avatar").textContent = initial(profile.displayName);
    const percent = profile.quota ? Math.min(100, (100 * profile.used) / profile.quota) : 0;
    $("#storage-meter").style.width = `${percent}%`;
    $("#storage-meter").parentElement.className = `meter${percent > 95 ? " full" : percent > 80 ? " warn" : ""}`;
    $("#storage-text").textContent = `${bytes(profile.used)} of ${bytes(profile.quota)} used`;
    $("#storage-percent").textContent = percentText(percent);
  }

  async refreshAccount() {
    try { this.setProfile(await this.call("account")); } catch { /* the next change refreshes it */ }
  }

  buildShell() {
    const navIcons = { files: ["drive", "My files"], shared: ["users", "Shared"], photos: ["image", "Photos"], computers: ["monitor", "Computers"], recent: ["clock", "Recent"], trash: ["trash", "Trash"], settings: ["settings", "Settings"] };
    for (const link of $$(".nav-item")) {
      const [name, label] = navIcons[link.dataset.route];
      link.replaceChildren(icon(name), h("span", { text: label }));
    }
    $("#new-button").replaceChildren(icon("plus"), h("span", { text: "New" }));
    $("#new-button").onclick = event => openMenu(event.currentTarget, this.newMenuItems(), { label: "New", align: "start", matchWidth: true });
    $("#menu-button").replaceChildren(icon("menu"));
    $("#sidebar-close").replaceChildren(icon("x"));
    $(".search-icon").replaceChildren(icon("search"));
    $("#drop-icon").replaceChildren(icon("upload", { size: 32 }));
    this.updateThemeButton();
    $("#theme-button").onclick = () => {
      const order = THEMES.map(([value]) => value);
      setTheme(order[(order.indexOf(currentTheme()) + 1) % order.length]);
      this.updateThemeButton();
      if (this.route.name === "settings") renderSettings(this);
    };
    $("#account-button").onclick = event => openMenu(event.currentTarget, [
      { heading: this.profile?.displayName || this.profile?.username || "", detail: this.profile?.email },
      "-",
      { label: "Settings", icon: "settings", run: () => this.navigate("#/settings") },
      { label: "Sign out", icon: "logout", run: () => this.signOut() },
    ], { label: "Account" });
    $("#menu-button").onclick = () => this.toggleSidebar(true);
    $("#sidebar-close").onclick = () => this.toggleSidebar(false);
    $("#scrim").onclick = () => this.toggleSidebar(false);
    for (const link of $$(".nav-item")) link.addEventListener("click", () => this.toggleSidebar(false));
    $("#search").onsubmit = event => {
      event.preventDefault();
      const query = $("#search-input").value.trim();
      if (query) this.navigate(`#/search/${encodeURIComponent(query)}`);
    };
    $("#file-input").onchange = () => {
      const files = [...$("#file-input").files].map(file => ({ file, path: file.name }));
      $("#file-input").value = "";
      this.upload(files, {});
    };
    $("#folder-input").onchange = () => {
      const files = [...$("#folder-input").files].map(file => ({ file, path: file.webkitRelativePath || file.name }));
      $("#folder-input").value = "";
      this.upload(files, {});
    };
    addEventListener("hashchange", () => this.routeChanged());
    addEventListener("keydown", event => this.keydown(event));
    this.windowDrop();
  }

  updateThemeButton() {
    const [, label, name] = THEMES.find(([value]) => value === currentTheme());
    $("#theme-button").replaceChildren(icon(name));
    $("#theme-button").setAttribute("aria-label", `Theme: ${label}. Change theme`);
    $("#theme-button").title = `Theme: ${label}`;
  }

  toggleSidebar(open) {
    $("#sidebar").classList.toggle("open", open);
    $("#scrim").hidden = !open;
    $("#menu-button").setAttribute("aria-expanded", String(open));
    if (open) $(".nav-item").focus();
  }

  newMenuItems() {
    const inFiles = this.route.name === "files" || this.inFolder();
    return [
      { label: "New folder", icon: "folder-plus", hint: "⇧N", run: () => this.createFolder(), disabled: !inFiles },
      ...this.templates.map(template => ({ label: `New ${template.name}`, icon: "file", run: () => this.createFromTemplate(template), disabled: !inFiles })),
      "-",
      { label: "Upload files", icon: "upload", hint: "U", run: () => this.pickFiles() },
      { label: "Upload folder", icon: "folder-up", run: () => this.pickFolder() },
    ];
  }

  // ---- Routing ---------------------------------------------------------

  /// Goes to `hash`, adding a history entry.
  navigate(hash) {
    if (location.hash === hash) this.routeChanged();
    else location.hash = hash;
  }

  /// Records `hash` as the current place without loading it.
  setRoute(hash) {
    history.pushState(null, "", hash);
    this.markNav();
  }

  parseRoute() {
    const [, name = "files", ...rest] = location.hash.split("/");
    const value = rest.length ? decodeURIComponent(rest.join("/")) : undefined;
    return { name, value };
  }

  markNav() {
    const { name } = this.parseRoute();
    const section = name === "search" ? null : name;
    for (const link of $$(".nav-item")) {
      if (link.dataset.route === section) link.setAttribute("aria-current", "page");
      else link.removeAttribute("aria-current");
    }
  }

  async routeChanged() {
    if (!this.profile) return;
    closeMenu();
    // Dialogs and previews belong to the view they opened on; Back or a
    // link elsewhere dismisses them.
    for (const dialog of document.querySelectorAll("dialog[open]")) dialog.close();
    if ($("#sidebar").classList.contains("open")) this.toggleSidebar(false);
    const route = this.parseRoute();
    this.route = route;
    this.markNav();
    if (route.name !== "search") $("#search-input").value = "";
    else $("#search-input").value = route.value ?? "";
    const explorer = this.explorer;
    switch (route.name) {
      case "settings":
        await this.refreshAccount();
        renderSettings(this);
        break;
      case "trash":
        await explorer.load("trash");
        break;
      case "shared": {
        // `#/shared`, `#/shared/by-me`, or `#/shared/{share}[/{folder}]`.
        const [share, folder] = location.hash.split("/").slice(2).map(decodeURIComponent);
        if (!share || share === "by-me") await renderShared(this, share === "by-me" ? "by-me" : "with-me");
        else await explorer.load("files", { share, id: folder, section: "shared" });
        break;
      }
      case "photos":
        await this.photos.render(location.hash.split("/").slice(2).map(decodeURIComponent));
        break;
      case "computers": {
        // `#/computers` or `#/computers/{share}[/{folder}]`.
        const [share, folder] = location.hash.split("/").slice(2).map(decodeURIComponent);
        if (!share) await renderComputers(this);
        else await explorer.load("files", { share, id: folder, section: "computers" });
        break;
      }
      case "recent":
        await explorer.load("recent");
        break;
      case "search":
        if (route.value) await explorer.load("search", { query: route.value });
        break;
      default: {
        const listing = await explorer.load("files", { id: route.value ?? this.rootId ?? undefined });
        if (listing && !this.rootId) this.rootId = listing.crumbs?.[0]?.id ?? listing.id;
      }
    }
    requestAnimationFrame(() => $("#page-title")?.focus({ preventScroll: true }));
    this.watchVolumes();
  }

  // ---- Keyboard --------------------------------------------------------

  showShortcuts() {
    showShortcuts();
  }

  keydown(event) {
    if (event.key === "Escape" && $("#sidebar").classList.contains("open")) {
      this.toggleSidebar(false);
      $("#menu-button").focus();
      return;
    }
    if ($("#workspace").hidden || document.querySelector("dialog[open]") || document.querySelector(".menu")) return;
    const typing = event.target.closest("input, textarea, select, [contenteditable]");
    if (typing) {
      if (event.key === "Escape" && event.target.id === "search-input") event.target.blur();
      return;
    }
    const key = event.key;
    if (key === "/" && !event.ctrlKey && !event.metaKey) {
      $("#search-input").focus();
      event.preventDefault();
      return;
    }
    if (event.ctrlKey || event.metaKey || event.altKey) {
      if (this.isExplorer() && this.explorer.shortcut(event)) event.preventDefault();
      return;
    }
    if (key === "?") { showShortcuts(); event.preventDefault(); return; }
    if (key.toLowerCase() === "u" && !event.shiftKey) { this.pickFiles(); event.preventDefault(); return; }
    if (key === "N" && event.shiftKey && this.inFolder()) { this.createFolder(); event.preventDefault(); return; }
    if (this.isExplorer() && this.explorer.shortcut(event)) event.preventDefault();
  }

  isExplorer() {
    if (this.route.name === "shared" || this.route.name === "computers") return Boolean(this.explorer.share) && location.hash.split("/").length > 2 && !location.hash.endsWith("/by-me");
    return ["files", "trash", "recent", "search"].includes(this.route.name);
  }

  // ---- Creating and uploading -------------------------------------------

  /// Whether the explorer shows a folder that accepts new items.
  inFolder() {
    return ["files", "shared"].includes(this.route.name) && this.explorer.mode === "files"
      && Boolean(this.explorer.listing) && this.explorer.writable;
  }

  async createFolder() {
    if (!this.inFolder()) await this.navigate("#/files");
    await promptName({
      title: "New folder", value: "", submit: "Create",
      action: async name => {
        await this.explorer.call("mkdir", { name });
        toast(`Folder “${name}” created.`, { kind: "success" });
        await this.explorer.refresh();
      },
    });
  }

  /// Copies a plugin's template into the folder on screen under a name
  /// the user picks, then opens it.
  async createFromTemplate(template) {
    if (!this.inFolder()) await this.navigate("#/files");
    await promptName({
      title: `New ${template.name}`, value: `Untitled.${template.extension}`, submit: "Create",
      action: async input => {
        const name = input.toLowerCase().endsWith(`.${template.extension}`) ? input : `${input}.${template.extension}`;
        if (this.explorer.listing?.items.some(item => item.name === name)) throw new Error(`“${name}” already exists here.`);
        const response = await fetch(template.file, { credentials: "omit" });
        if (!response.ok) throw new Error(`${template.plugin} could not provide its template.`);
        const file = new File([await response.blob()], name, { type: response.headers.get("content-type") ?? "" });
        await this.explorer.call("upload", { file, folder: this.explorer.listing.id, name });
        await this.explorer.refresh();
        const item = this.explorer.listing?.items.find(candidate => candidate.name === name);
        if (item) this.explorer.open(item);
      },
    });
  }

  pickFiles() {
    $("#file-input").click();
  }

  pickFolder() {
    $("#folder-input").click();
  }

  dropHint(name) {
    $("#drop-overlay").hidden = name === undefined;
    $("#drop-target").textContent = name ? `into “${name}”` : this.explorer.listing ? `into “${this.explorer.listing.title}”` : "";
  }

  /// Uploads files dragged in from outside the browser, anywhere on the page.
  windowDrop() {
    let depth = 0;
    const external = event => event.dataTransfer?.types.includes("Files") && !event.dataTransfer.types.includes("application/x-psh-items");
    addEventListener("dragenter", event => {
      if (!external(event) || !this.profile) return;
      depth++;
      if (this.inFolder()) this.dropHint(null);
    });
    addEventListener("dragleave", event => {
      if (!external(event)) return;
      depth = Math.max(0, depth - 1);
      if (!depth) this.dropHint(undefined);
    });
    addEventListener("dragover", event => {
      if (!external(event) || !this.profile) return;
      event.preventDefault();
      event.dataTransfer.dropEffect = this.inFolder() ? "copy" : "none";
    });
    addEventListener("drop", event => {
      depth = 0;
      this.dropHint(undefined);
      if (!external(event)) return;
      event.preventDefault();
      if (this.inFolder() && this.profile) this.uploadDrop(event.dataTransfer, {});
      else if (this.profile) toast("Open My files to upload there.");
    });
  }

  /// Reads dropped files and folders, keeping their relative paths.
  async uploadDrop(dataTransfer, target) {
    const entries = [...dataTransfer.items].map(item => item.webkitGetAsEntry?.()).filter(Boolean);
    const files = [];
    if (!entries.length) {
      for (const file of dataTransfer.files) files.push({ file, path: file.name });
    } else {
      const readAll = reader => new Promise((resolve, reject) => {
        const all = [];
        const step = () => reader.readEntries(batch => batch.length ? (all.push(...batch), step()) : resolve(all), reject);
        step();
      });
      const walk = async (entry, prefix) => {
        if (entry.isFile) {
          const file = await new Promise((resolve, reject) => entry.file(resolve, reject));
          files.push({ file, path: prefix + entry.name });
        } else if (entry.isDirectory) {
          const children = await readAll(entry.createReader());
          if (!children.length) files.push({ folder: true, path: `${prefix}${entry.name}` });
          for (const child of children) await walk(child, `${prefix}${entry.name}/`);
        }
      };
      try {
        for (const entry of entries) await walk(entry, "");
      } catch (error) {
        toast(`Could not read the dropped items: ${errorText(error)}`, { kind: "error" });
        return;
      }
    }
    this.upload(files, target);
  }

  /// Queues uploads. `files` are `{ file, path }` with `/`-separated paths
  /// relative to the target; `{ folder: true, path }` marks an empty folder.
  async upload(files, { folderId, parentName }) {
    if (!files.length) return;
    const listing = this.explorer.mode === "files" ? this.explorer.listing : null;
    let base = folderId ?? listing?.id;
    if (!base || !this.explorer.writable) {
      toast(this.explorer.writable ? "Open a folder in My files to upload." : "You can only view this shared item.", { kind: "error" });
      return;
    }
    // Uploads go to the space on screen when they start.
    const call = this.explorer.call;
    if (parentName) {
      try {
        base = (await call("ensureFolder", { parent: listing.id, name: parentName })).id;
      } catch (error) {
        toast(errorText(error), { kind: "error" });
        return;
      }
    }
    // Name clashes are only known for the folder on screen.
    const existing = new Map(base === listing?.id ? listing.items.map(item => [item.name, item]) : []);
    const clashes = files.filter(entry => !entry.folder && !entry.path.includes("/") && existing.has(entry.path) && !existing.get(entry.path).folder);
    let resolution = "replace";
    if (clashes.length) {
      resolution = await this.askClash(clashes);
      if (!resolution) return;
    }
    const taken = new Set(existing.keys());
    const folders = new Map([["", Promise.resolve(base)]]);
    const ensure = path => {
      if (folders.has(path)) return folders.get(path);
      const slash = path.lastIndexOf("/");
      const parent = slash < 0 ? "" : path.slice(0, slash);
      const name = path.slice(slash + 1);
      const promise = ensure(parent).then(parentId => call("ensureFolder", { parent: parentId, name }).then(result => result.id));
      promise.catch(() => folders.delete(path));
      folders.set(path, promise);
      return promise;
    };
    let queued = 0;
    for (const entry of files) {
      const slash = entry.path.lastIndexOf("/");
      const dir = slash < 0 ? "" : entry.path.slice(0, slash);
      if (entry.folder) {
        ensure(entry.path).catch(error => toast(errorText(error), { kind: "error" }));
        continue;
      }
      let name = entry.path.slice(slash + 1);
      let replace;
      if (!dir && existing.has(name) && !existing.get(name).folder) {
        if (resolution === "skip") continue;
        if (resolution === "replace") replace = existing.get(name).id;
        else name = freeName(name, taken);
      }
      taken.add(name);
      const file = entry.file;
      this.transfers.add({
        name, size: file.size, kind: "upload", item: { name, mime: file.type },
        run: async (signal, onProgress) => {
          const folder = await ensure(dir);
          return call("upload", { file, folder, name, replace }, { signal, onProgress });
        },
        onDone: () => this.scheduleRefresh(),
      });
      queued++;
    }
    if (queued) announce(`Uploading ${plural(queued, "file")}.`);
    else this.scheduleRefresh();
  }

  askClash(clashes) {
    let choice;
    const pick = value => event => { choice = value; event.currentTarget.closest("form").requestSubmit(); };
    return modal({
      title: clashes.length === 1 ? "File already exists" : `${clashes.length} files already exist`,
      description: clashes.length === 1
        ? `“${clashes[0].path}” is already in this folder.`
        : "Some files have the same names as files in this folder.",
      cancel: null,
      content: [h("div", { class: "stack" },
        h("button", { type: "button", class: "btn secondary block", onclick: pick("replace") }, icon("history"), h("span", { text: "Replace (keeps the old one as a version)" })),
        h("button", { type: "button", class: "btn secondary block", onclick: pick("keep") }, icon("copy"), h("span", { text: "Keep both" })),
        h("button", { type: "button", class: "btn ghost block", onclick: pick("skip") }, h("span", { text: clashes.length === 1 ? "Skip this file" : "Skip these files" })))],
      action: () => choice,
    });
  }

  scheduleRefresh() {
    // While a batch uploads, list at most every few seconds rather than
    // after each file; each listing decrypts every name in the folder.
    const busy = this.transfers.active;
    if (busy && this.refreshTimer) return;
    clearTimeout(this.refreshTimer);
    this.refreshTimer = setTimeout(() => {
      this.refreshTimer = 0;
      if (this.route.name === "files" || (this.route.name === "shared" && this.isExplorer())) this.explorer.refresh();
      this.refreshAccount();
    }, busy ? 3000 : 600);
  }

  /// Something changed on a watched volume, here or elsewhere: list again
  /// what is on screen once the user is not in the middle of something.
  remoteChange() {
    clearTimeout(this.remoteTimer);
    this.remoteTimer = setTimeout(() => {
      if (!this.profile) return;
      const busy = document.querySelector("dialog[open], .menu") || this.explorer.pendingMove || this.explorer.loading
        || this.explorer.selected.size || this.photos.selected.size;
      if (busy) { this.remoteChange(); return; }
      const name = this.route?.name;
      if (this.isExplorer() && ["files", "shared", "computers", "trash", "recent"].includes(name)) this.explorer.refresh();
      else if (name === "shared") renderShared(this, location.hash.endsWith("/by-me") ? "by-me" : "with-me");
      else if (name === "photos") this.photos.refreshQuietly();
      this.refreshAccount();
    }, 1_500);
  }

  /// Watches the volumes of the drives the worker has open. Opening a
  /// shared item or Photos adds one, so the watch restarts then.
  watchVolumes() {
    const key = [this.explorer.space === "shared" ? this.explorer.share : "", this.route?.name === "photos" || this.watchedPhotos].join("|");
    if (this.route?.name === "photos") this.watchedPhotos = true;
    if (key === this.watchKey) return;
    this.watchKey = key;
    this.call("watch").catch(() => {});
  }

  afterTransfers() {
    this.scheduleRefresh();
  }

  // ---- Start -----------------------------------------------------------

  start() {
    this.buildShell();
    $("#login").addEventListener("submit", event => this.signIn(event, false));
    $("#totp").addEventListener("submit", event => this.signIn(event, true));
    $("#use-recovery").addEventListener("click", () => {
      const code = $("#code");
      const recovery = code.inputMode !== "text";
      code.value = "";
      code.inputMode = recovery ? "text" : "numeric";
      if (recovery) code.removeAttribute("pattern");
      else code.pattern = "[0-9]{6}";
      code.maxLength = recovery ? 12 : 6;
      $("#code-hint").textContent = recovery ? "Enter one of the recovery codes you saved. Each works once." : "Enter the 6-digit code from your authenticator app.";
      $("#use-recovery").textContent = recovery ? "Use the authenticator app instead" : "Use a recovery code instead";
      code.focus();
    });
    $("#signup").addEventListener("submit", event => this.signUp(event));
    $("#signup-password").addEventListener("input", () => this.passwordStrength());
    $("#cancel-login").onclick = async () => {
      await this.call("logout").catch(() => {});
      this.authStep("login");
      $("#username").focus();
    };
    for (const toggle of $$("[data-reveal]")) {
      toggle.onclick = () => {
        const input = $(`#${toggle.dataset.reveal}`);
        const shown = input.type === "text";
        input.type = shown ? "password" : "text";
        toggle.textContent = shown ? "Show" : "Hide";
        toggle.setAttribute("aria-pressed", String(!shown));
        toggle.setAttribute("aria-label", shown ? "Show password" : "Hide password");
      };
    }
    if (!window.isSecureContext) {
      this.authError("Open this page over HTTPS or on localhost to sign in securely.");
      return;
    }
    this.loadInstance();
    applyPluginTheme(chosenTheme());
    pluginTemplates().then(templates => { this.templates = templates; });
    const signingUp = Boolean(this.inviteToken) || location.pathname === "/signup";
    const sealed = !signingUp && sessionStorage.getItem(SESSION_KEY);
    const kept = !signingUp && keptSession();
    $("#keep-signed-in").checked = Boolean(kept) || keepChoice();
    if (sealed || kept) $("#auth-description").textContent = "Restoring your session…";
    this.launchWorker().then(async () => {
      const resumed = (sealed && await this.resume(sealed)) || (kept && await this.resume(kept, true));
      delete document.documentElement.dataset.resuming;
      if (resumed) return;
      $("#login-button").disabled = false;
      if (this.inviteToken || location.pathname === "/signup") return this.startSignup();
      focusIfIdle($("#username"));
    }).catch(error => {
      delete document.documentElement.dataset.resuming;
      this.authError(errorText(error));
    });
  }
}

/// Focuses `element` unless the user already moved focus, so a field
/// focused after a slow start does not take over half-typed input.
function focusIfIdle(element) {
  const active = document.activeElement;
  if (!active || active === document.body || active === element) element.focus();
}

/// Where this tab keeps its sealed session (see worker.js).
const SESSION_KEY = "psh.session";
/// Where this browser keeps the sealed session new tabs fork from, when
/// the user chose "Keep me signed in".
const KEPT_KEY = "psh.kept";
/// The last "Keep me signed in" choice, for the next sign-in form.
const KEEP_CHOICE = "psh.keepSignedIn";

function keptSession() {
  try { return localStorage.getItem(KEPT_KEY); } catch { return null; }
}

function keepChoice() {
  try { return localStorage.getItem(KEEP_CHOICE) === "1"; } catch { return false; }
}

function freeName(name, taken) {
  const dot = name.lastIndexOf(".");
  const stem = dot > 0 ? name.slice(0, dot) : name;
  const extension = dot > 0 ? name.slice(dot) : "";
  for (let n = 1; ; n++) {
    const candidate = `${stem} (${n})${extension}`;
    if (!taken.has(candidate)) return candidate;
  }
}

new App().start();

const SHORTCUTS = [
  ["/", "Search"], ["U", "Upload files"], ["Shift N", "New folder"],
  ["Enter", "Open"], ["Backspace", "Go to the parent folder"], ["F2", "Rename"],
  ["Delete", "Move to trash"], ["I", "Show details"], ["Ctrl A", "Select all"],
  ["Escape", "Clear the selection"], ["?", "Show these shortcuts"],
];

/// Lists the keyboard shortcuts; `?` opens it.
export function showShortcuts() {
  modal({
    title: "Keyboard shortcuts", cancel: null, submit: "Close",
    content: [h("dl", { class: "shortcut-list" }, SHORTCUTS.map(([keys, label]) => h("div", {},
      h("dt", {}, keys.split(" ").map(key => h("kbd", { text: key }))),
      h("dd", { text: label }))))],
  });
}
