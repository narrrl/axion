// The file explorer: My files, Trash, Recent and search results, in a list
// or a grid, with selection, menus, keyboard control, drag and drop and a
// details panel.

import { h, $, announce } from "./dom.js";
import { icon } from "./icons.js";
import { bytes, collator, date, dateTime, when, plural, kindOf, KIND_LABELS } from "./format.js";
import { toast, modal, promptName, confirmAction, openMenu, errorText } from "./ui.js";
import { fileIcon, openPreview } from "./preview.js";
import { chooseDestination, save } from "./worker-client.js";
import { linkDialog, accessDialog, versionsDialog } from "./dialogs.js";

/// Two clicks on the same item within this many milliseconds open it.
const DOUBLE_CLICK_MS = 500;

const stored = (key, fallback) => {
  try { return JSON.parse(localStorage.getItem(`psh.${key}`)) ?? fallback; } catch { return fallback; }
};
const store = (key, value) => {
  try { localStorage.setItem(`psh.${key}`, JSON.stringify(value)); } catch { /* private mode */ }
};

export class Explorer {
  constructor(app) {
    this.app = app;
    // "mine" is My files; "shared" is a share opened from the Shared view,
    // which the worker keeps apart.
    this.space = "mine";
    this.share = null;
    this.shareRole = null;
    // Which sidebar section a share was opened from: "shared" or "computers".
    this.section = "shared";
    this.call = (command, payload = {}, options) =>
      app.call(command, this.space === "shared" ? { ...payload, space: "shared" } : payload, options);
    this.mode = "files";
    this.listing = null;
    this.selected = new Set();
    this.focusId = null;
    this.anchorId = null;
    this.sort = stored("sort", { key: "name", dir: 1 });
    this.layout = stored("layout", "list");
    this.detailsOpen = stored("details", false);
    this.filter = "";
    this.pendingMove = null;
    this.thumbs = new Map();
    this.thumbQueue = new Set();
    this.loading = false;
    this.error = null;
    this.highlightId = null;
  }

  // ---- Loading ---------------------------------------------------------

  async load(mode, { id, query, share, section = "shared" } = {}) {
    const space = mode === "files" && share ? "shared" : "mine";
    const reopen = space === "shared" && share !== this.share;
    const changedPlace = mode !== this.mode || space !== this.space || reopen
      || (mode === "files" && id !== this.listing?.id) || query !== this.query;
    this.mode = mode;
    this.space = space;
    this.section = section;
    if (space === "mine") { this.share = null; this.shareRole = null; }
    this.query = query;
    if (changedPlace) {
      this.selected.clear();
      this.focusId = this.anchorId = null;
      this.filter = "";
    }
    this.loading = true;
    this.error = null;
    if (changedPlace) this.listing = null;
    this.render();
    // A newer load (navigation, a live refresh) wins over this one.
    const ticket = this.ticket = (this.ticket ?? 0) + 1;
    let listing = null;
    let failure = null;
    try {
      if (mode === "trash") listing = await this.call("trash");
      else if (mode === "search") listing = { title: `Results for “${query}”`, crumbs: [], ...await this.call("search", { query }) };
      else if (mode === "recent") listing = { title: "Recent", crumbs: [], ...await this.call("recent") };
      else if (reopen) {
        listing = await this.call("openShare", { share });
        this.share = share;
        this.shareRole = this.app.shareRoles?.get(share) ?? null;
        if (id && id !== listing.id) listing = await this.call("browse", { id });
      } else listing = await this.call("browse", { id });
    } catch (error) {
      failure = errorText(error);
    }
    if (ticket !== this.ticket) return this.listing;
    this.loading = false;
    this.listing = listing;
    this.error = failure;
    // Keep only selections that still exist.
    const ids = new Set(this.listing?.items.map(item => item.id));
    for (const id of this.selected) if (!ids.has(id)) this.selected.delete(id);
    this.render();
    return this.listing;
  }

  refresh() {
    return this.load(this.mode, { id: this.listing?.id, query: this.query, share: this.space === "shared" ? this.share : undefined, section: this.section });
  }

  /// The address of folder `id` in the current space.
  folderHash(id) {
    return this.space === "shared"
      ? `#/${this.section}/${encodeURIComponent(this.share)}/${encodeURIComponent(id)}`
      : `#/files/${encodeURIComponent(id)}`;
  }

  /// Whether the current place accepts changes: My files, or a share the
  /// user may edit.
  get writable() {
    return this.space === "mine" || this.shareRole !== "viewer";
  }

  /// Shows `item` from a search or recent result in its folder.
  async reveal(item) {
    try {
      this.listing = await this.call("reveal", { id: item.id });
    } catch (error) {
      toast(errorText(error), { kind: "error" });
      return;
    }
    this.mode = "files";
    this.query = undefined;
    this.selected = new Set(item.folder ? [] : [item.id]);
    this.focusId = item.folder ? null : item.id;
    this.highlightId = item.folder ? null : item.id;
    this.app.setRoute(`#/files/${encodeURIComponent(this.listing.id)}`);
    this.render();
    this.focusRow();
  }

  // ---- Derived state ---------------------------------------------------

  get items() {
    if (!this.listing) return [];
    const filter = this.filter.trim().toLocaleLowerCase();
    let items = this.listing.items.filter(item => !filter || (item.name ?? "").toLocaleLowerCase().includes(filter));
    if (this.mode === "search" || this.mode === "recent") return items;
    const { key, dir } = this.sort;
    const value = item => key === "size" ? item.size ?? -1 : key === "modified" ? item.modified ?? 0 : 0;
    items = [...items].sort((a, b) => Number(b.folder) - Number(a.folder)
      || (key === "name" ? dir * collator.compare(a.name ?? "", b.name ?? "") : dir * (value(a) - value(b)) || collator.compare(a.name ?? "", b.name ?? "")));
    return items;
  }

  get selection() {
    return this.listing?.items.filter(item => this.selected.has(item.id)) ?? [];
  }

  // ---- Rendering -------------------------------------------------------

  render() {
    const main = $("#main");
    const hadFocus = main.contains(document.activeElement) && document.activeElement.closest("[data-id]");
    const scroll = main.querySelector(".explorer-scroll")?.scrollTop ?? 0;
    main.replaceChildren(this.renderHeader(), this.renderToolbar(), this.renderBody());
    main.querySelector(".explorer-scroll").scrollTop = scroll;
    document.title = `${this.listing?.title ?? this.title()} · ${this.app.instanceName}`;
    if (hadFocus) this.focusRow();
    this.loadThumbnails();
  }

  title() {
    return { files: "My files", trash: "Trash", recent: "Recent", search: `Results for “${this.query ?? ""}”` }[this.mode];
  }

  renderHeader() {
    const header = h("div", { class: "view-header" });
    const title = h("div", { class: "view-title" });
    if (this.mode === "files" && this.listing?.crumbs?.length) {
      const nav = h("nav", { class: "breadcrumbs", "aria-label": "Folder path" });
      const crumbs = this.listing.crumbs;
      // A shared folder or a computer opens at its own root; lead back to
      // the list it was opened from.
      if (this.space === "shared") {
        const [label, hash] = this.section === "computers" ? ["Computers", "#/computers"] : ["Shared", "#/shared"];
        nav.append(h("button", { type: "button", class: "crumb", text: label, onclick: () => this.app.navigate(hash) }),
          h("span", { class: "crumb-separator", "aria-hidden": "true" }, icon("chevron-right", { size: 16 })));
      }
      crumbs.forEach((crumb, index) => {
        const current = index === crumbs.length - 1;
        if (index) nav.append(h("span", { class: "crumb-separator", "aria-hidden": "true" }, icon("chevron-right", { size: 16 })));
        const node = current
          ? h("h1", { class: "crumb current", tabIndex: -1, id: "page-title", "aria-current": "page", text: crumb.name })
          : h("button", { type: "button", class: "crumb", text: crumb.name, onclick: () => this.app.navigate(this.folderHash(crumb.id)) });
        if (!current) this.dropTarget(node, crumb.id);
        nav.append(node);
      });
      title.append(nav);
    } else {
      title.append(h("h1", { id: "page-title", tabIndex: -1, text: this.title() }));
    }
    const tools = h("div", { class: "view-tools" });
    if (this.mode === "files" && this.listing) {
      tools.append(
        h("button", { type: "button", class: "btn secondary", onclick: () => this.app.createFolder() }, icon("folder-plus"), h("span", { class: "label-optional", text: "New folder" })),
        h("button", { type: "button", class: "btn primary", onclick: () => this.app.pickFiles() }, icon("upload"), h("span", { class: "label-optional", text: "Upload" })));
    }
    if (this.mode === "trash" && this.listing?.items.length) {
      tools.append(
        h("button", { type: "button", class: "btn secondary", onclick: () => this.restore(this.listing.items) }, icon("restore"), h("span", { text: "Restore all" })),
        h("button", { type: "button", class: "btn secondary danger-text", onclick: () => this.emptyTrash() }, icon("trash"), h("span", { text: "Empty trash" })));
    }
    header.append(title, tools);
    return header;
  }

  renderToolbar() {
    if (this.pendingMove) return this.renderDestinationBar();
    const selection = this.selection;
    if (selection.length) return this.renderSelectionBar(selection);
    const bar = h("div", { class: "toolbar" });
    const count = this.listing ? this.countText() : this.loading ? "Loading…" : "";
    bar.append(h("span", { class: "muted small", text: count, "aria-live": "polite" }));
    bar.append(h("span", { class: "spacer" }));
    if (this.listing && this.listing.items.length > 0 && this.mode !== "search" && this.mode !== "recent") {
      const filter = h("input", { type: "search", placeholder: "Filter this list", value: this.filter, "aria-label": "Filter this list by name" });
      filter.addEventListener("input", () => {
        this.filter = filter.value;
        const position = filter.selectionStart;
        this.render();
        const next = $(".toolbar .filter input");
        next?.focus();
        next?.setSelectionRange(position, position);
      });
      bar.append(h("div", { class: "filter" }, filter));
    }
    if (this.mode === "trash" && this.listing?.items.length && this.app.trashRetentionDays) {
      bar.append(h("span", { class: "muted small retention-note", text: `Deleted for good after ${this.app.trashRetentionDays} days` }));
    }
    if (this.mode === "files" || this.mode === "trash") {
      bar.append(h("button", { type: "button", class: "btn ghost", "aria-haspopup": "menu", onclick: event => this.sortMenu(event.currentTarget) },
        icon("sort"), h("span", { class: "label-optional", text: { name: "Name", modified: "Modified", size: "Size" }[this.sort.key] })));
    }
    if (this.mode === "search" || this.mode === "recent") {
      bar.append(h("button", { type: "button", class: "btn ghost", title: "Rebuild the search index", onclick: () => this.rebuildIndex() }, icon("refresh"), h("span", { class: "label-optional", text: "Rebuild index" })));
    }
    if (this.mode !== "search" && this.mode !== "recent") {
      bar.append(h("button", { type: "button", class: "btn icon-only ghost", "aria-label": this.layout === "grid" ? "Show as list" : "Show as grid", title: this.layout === "grid" ? "List view" : "Grid view",
        onclick: () => { this.layout = this.layout === "grid" ? "list" : "grid"; store("layout", this.layout); this.render(); } },
      icon(this.layout === "grid" ? "list" : "grid")));
    }
    bar.append(h("button", { type: "button", class: "btn icon-only ghost", "aria-label": "Details", title: "Details (I)", "aria-pressed": String(this.detailsOpen),
      onclick: () => this.toggleDetails() }, icon("info")));
    return bar;
  }

  countText() {
    const total = this.listing.items.length;
    const shown = this.items.length;
    if (this.mode === "search") {
      const all = this.listing.total ?? total;
      return all > total ? `Showing ${total} of ${plural(all, "result")}` : plural(all, "result");
    }
    if (this.filter) return `${shown} of ${plural(total, "item")}`;
    return plural(total, "item");
  }

  renderSelectionBar(selection) {
    const bar = h("div", { class: "toolbar selection-bar", role: "toolbar", "aria-label": "Selection" });
    bar.append(
      h("button", { type: "button", class: "btn icon-only ghost", "aria-label": "Clear selection", onclick: () => this.clearSelection() }, icon("x")),
      h("span", { class: "selection-count" },
        h("span", { text: String(selection.length) }), h("span", { class: "label-optional", text: " selected" })));
    for (const action of this.actionsFor(selection, { toolbar: true })) {
      if (action === "-") continue;
      bar.append(h("button", { type: "button", class: `btn ghost${action.danger ? " danger-text" : ""}`, onclick: action.run, title: action.label },
        icon(action.icon), h("span", { class: "label-optional", text: action.label })));
    }
    bar.append(h("span", { class: "spacer" }));
    bar.append(h("button", { type: "button", class: "btn icon-only ghost", "aria-label": "More actions", "aria-haspopup": "menu",
      onclick: event => openMenu(event.currentTarget, this.actionsFor(selection), { label: "Selection actions" }) }, icon("more")));
    return bar;
  }

  renderDestinationBar() {
    const move = this.pendingMove;
    const label = move.items.length === 1 ? `“${move.items[0].name}”` : plural(move.items.length, "item");
    const here = this.mode === "files" && this.listing;
    // Moving into the folder the items are already in, or into one of the
    // folders being moved, does nothing useful.
    const same = here && move.action === "move" && this.listing.id === move.source;
    const inside = here && this.listing.crumbs.some(crumb => move.items.some(item => item.id === crumb.id));
    const ready = here && !same && !inside;
    const hint = !here ? "Open the destination folder."
      : same ? "Already in this folder. Open another one."
        : inside ? "A folder cannot go inside itself. Open another one." : "";
    return h("div", { class: "toolbar destination-bar", role: "region", "aria-label": "Choose destination" },
      h("span", { class: "destination-text" }, icon(move.action === "move" ? "move" : "copy"),
        h("span", {}, `${move.action === "move" ? "Moving" : "Copying"} `, h("strong", { text: label, title: label }),
          ready ? ` to “${this.listing.title}”` : null,
          hint ? h("span", { class: "muted", text: ` · ${hint}` }) : null)),
      h("span", { class: "destination-actions" },
        h("button", { type: "button", class: "btn secondary", text: "Cancel", onclick: () => { this.pendingMove = null; this.render(); } }),
        h("button", { type: "button", class: "btn primary", disabled: !here || same || inside, text: move.action === "move" ? "Move here" : "Copy here", onclick: () => this.completeMove() })));
  }

  renderBody() {
    const explorer = h("div", { class: "explorer" });
    const scroll = h("div", { class: `explorer-scroll${this.selected.size ? " has-selection" : ""}` });
    explorer.append(scroll);
    if (this.error) {
      const atHome = this.mode === "files" && this.space === "mine" && location.hash.replace(/\/$/, "") === "#/files";
      scroll.append(this.emptyState("alert", "Could not open this place", this.error,
        h("div", { class: "view-tools" },
          h("button", { type: "button", class: "btn primary", text: "Try again", onclick: () => this.app.routeChanged() }),
          atHome ? null : h("button", { type: "button", class: "btn secondary", text: "Go to My files", onclick: () => this.app.navigate("#/files") }))));
    } else if (!this.listing) {
      scroll.append(h("div", { class: "loading-state" }, h("div", { class: "spinner" }),
        h("span", { text: this.mode === "search" || this.mode === "recent" ? "Reading your files… The first search reads every folder once." : "Loading…" })));
    } else {
      const items = this.items;
      if (!items.length) scroll.append(this.emptyFor());
      else scroll.append(this.layout === "grid" && this.mode !== "search" && this.mode !== "recent" ? this.renderGrid(items) : this.renderTable(items));
      if (this.mode === "files") this.dropZone(scroll);
      scroll.addEventListener("click", event => {
        if (event.target === scroll || event.target.classList.contains("file-grid")) this.clearSelection();
      });
      scroll.addEventListener("contextmenu", event => {
        if (event.target.closest("[data-id]") || this.mode !== "files") return;
        event.preventDefault();
        this.clearSelection();
        openMenu({ x: event.clientX, y: event.clientY }, this.app.newMenuItems(), { label: "New" });
      });
    }
    if (this.detailsOpen) explorer.append(this.renderDetails());
    return explorer;
  }

  emptyState(iconName, title, text, action) {
    return h("div", { class: "empty-state" },
      h("div", { class: "empty-art" }, icon(iconName, { size: 40 })),
      h("h2", { text: title }), text ? h("p", { text }) : null, action);
  }

  emptyFor() {
    if (this.filter) return this.emptyState("search", "No matching items", "Try a different name.");
    switch (this.mode) {
      case "trash": return this.emptyState("trash", "Trash is empty", this.app.trashRetentionDays
        ? `Items you delete go here for ${this.app.trashRetentionDays} days, then they are deleted for good.`
        : "Items you delete go here. Restore them or delete them permanently.");
      case "search": return this.emptyState("search", "No results", "Try another name. Search matches every word in file and folder names.");
      case "recent": return this.emptyState("clock", "No recent files", "Files you upload or change show up here.");
      default: return this.emptyState("cloud", "Drop files here",
        "Or use the Upload button. Files are encrypted in this browser before they upload.",
        h("button", { type: "button", class: "btn primary", onclick: () => this.app.pickFiles() }, icon("upload"), h("span", { text: "Upload files" })));
    }
  }

  renderTable(items) {
    const located = this.mode === "search" || this.mode === "recent";
    const header = (key, label, className) => {
      const active = this.sort.key === key;
      const sortable = !located;
      const th = h("th", { scope: "col", class: className, "aria-sort": sortable && active ? (this.sort.dir > 0 ? "ascending" : "descending") : null });
      if (sortable) {
        th.append(h("button", { type: "button", class: "sort-button", "aria-sort-active": active || null, onclick: () => this.setSort(key) },
          label, active ? icon(this.sort.dir > 0 ? "chevron-up" : "chevron-down", { size: 14 }) : null));
      } else th.textContent = label;
      return th;
    };
    const allSelected = items.length > 0 && items.every(item => this.selected.has(item.id));
    const selectAll = h("input", { type: "checkbox", "aria-label": "Select all", checked: allSelected,
      indeterminate: !allSelected && this.selected.size > 0, onchange: () => allSelected ? this.clearSelection() : this.selectAll() });
    const table = h("table", { class: "file-table", role: "grid", "aria-multiselectable": "true", "aria-label": this.listing.title ?? this.title() },
      h("thead", {}, h("tr", {},
        h("th", { scope: "col" }, selectAll),
        header("name", "Name", "col-name"),
        located ? h("th", { scope: "col", class: "col-location", text: "Location" }) : null,
        header("modified", this.mode === "trash" ? "Deleted" : "Modified", "col-modified"),
        located ? null : header("size", "Size", "col-size"),
        h("th", { scope: "col", class: "col-actions" }, h("span", { class: "sr-only", text: "Actions" })))));
    const body = h("tbody");
    for (const item of items) body.append(this.renderRow(item, located));
    table.append(body);
    return table;
  }

  renderRow(item, located) {
    const selected = this.selected.has(item.id);
    const name = item.name ?? "Encrypted item";
    const row = h("tr", {
      class: `file-row${item.id === this.highlightId ? " highlight" : ""}`, dataset: { id: item.id },
      tabIndex: item.id === (this.focusId ?? this.items[0]?.id) ? 0 : -1, "aria-selected": String(selected),
    });
    const check = h("input", { type: "checkbox", class: "row-check", checked: selected, tabIndex: -1, "aria-label": `Select ${name}`,
      onclick: event => { event.stopPropagation(); this.toggle(item); } });
    const nameCell = h("div", { class: "name-cell" }, fileIcon(item, 18),
      h("div", { class: "name-stack" }, h("span", { class: "name-text", text: name, title: name }),
        // On phones the date and size columns hide; this line stands in.
        h("span", { class: "name-meta", "aria-hidden": "true", text: [when(item.modified), item.folder ? null : bytes(item.size)].filter(Boolean).join(" · ") })),
      item.link ? h("span", { class: "badge", title: "Anyone with the link can open this" }, icon("link", { size: 12 }), "Link") : null,
      item.shared && !item.link && this.space === "mine" ? h("span", { class: "badge", title: "Shared with people" }, icon("users", { size: 12 }), "Shared") : null);
    const more = h("button", { type: "button", class: "btn icon-only ghost", "aria-label": `Actions for ${name}`, "aria-haspopup": "menu", tabIndex: -1,
      onclick: event => { event.stopPropagation(); this.menuFor(item, event.currentTarget); } }, icon("more"));
    row.append(...[
      h("td", {}, check),
      h("td", {}, nameCell),
      located ? h("td", { class: "cell-location", text: ["My files", ...(item.path ?? [])].join(" / "), title: ["My files", ...(item.path ?? [])].join(" / ") }) : null,
      h("td", { class: "cell-modified", text: when(item.modified), title: dateTime(item.modified) }),
      located ? null : h("td", { class: "cell-size", text: item.folder ? "—" : bytes(item.size) }),
      h("td", { class: "row-actions" }, more)].filter(Boolean));
    this.wireItem(row, item);
    return row;
  }

  renderGrid(items) {
    const grid = h("ul", { class: "file-grid", role: "listbox", "aria-multiselectable": "true", "aria-label": this.listing.title ?? this.title() });
    for (const item of items) {
      const selected = this.selected.has(item.id);
      const name = item.name ?? "Encrypted item";
      const thumb = h("div", { class: "card-thumb" });
      const url = this.thumbs.get(item.id);
      if (url) thumb.append(h("img", { src: url, alt: "", loading: "lazy" }));
      else thumb.append(fileIcon(item, 32));
      const card = h("li", {
        class: "file-card", role: "option", dataset: { id: item.id }, "aria-selected": String(selected),
        tabIndex: item.id === (this.focusId ?? items[0]?.id) ? 0 : -1, "aria-label": name,
      },
      thumb,
      h("label", { class: "card-check", onclick: event => event.stopPropagation() },
        h("input", { type: "checkbox", checked: selected, tabIndex: -1, "aria-label": `Select ${name}`, onchange: () => this.toggle(item) })),
      item.link ? h("span", { class: "badge card-badge" }, icon("link", { size: 12 })) : null,
      h("div", { class: "card-body" },
        fileIcon(item, 14),
        h("span", { class: "card-name", text: name, title: name }),
        h("button", { type: "button", class: "btn icon-only ghost", "aria-label": `Actions for ${name}`, tabIndex: -1,
          onclick: event => { event.stopPropagation(); this.menuFor(item, event.currentTarget); } }, icon("more"))));
      this.wireItem(card, item);
      grid.append(card);
    }
    return grid;
  }

  wireItem(node, item) {
    node.addEventListener("click", event => this.clickItem(event, item));
    node.addEventListener("keydown", event => this.keyItem(event, item));
    node.addEventListener("focus", () => { this.focusId = item.id; });
    node.addEventListener("contextmenu", event => {
      event.preventDefault();
      if (!this.selected.has(item.id)) this.selectOnly(item);
      openMenu({ x: event.clientX, y: event.clientY }, this.actionsFor(this.selection), { label: "Actions" });
    });
    if (this.mode === "files" && item.name) {
      node.draggable = true;
      node.addEventListener("dragstart", event => {
        if (!this.selected.has(item.id)) this.selectOnly(item);
        event.dataTransfer.setData("application/x-psh-items", JSON.stringify([...this.selected]));
        event.dataTransfer.effectAllowed = "move";
      });
      if (item.folder) this.dropTarget(node, item.id, item);
    }
  }

  // ---- Selection -------------------------------------------------------

  clickItem(event, item) {
    if (event.target.closest("button, input, label")) return;
    // Touch opens on tap, as phones have no double click.
    if (event.pointerType === "touch" && !this.selected.size) return this.open(item);
    // A double click is two clicks on the same item, counted here: the
    // first click re-renders the rows, and some browsers then fire no
    // dblclick because the second click lands on a new element.
    const now = performance.now();
    const plain = !event.shiftKey && !event.ctrlKey && !event.metaKey;
    const again = plain && this.lastClick?.id === item.id && now - this.lastClick.at < DOUBLE_CLICK_MS;
    this.lastClick = again || !plain ? null : { id: item.id, at: now };
    if (again) return this.open(item);
    if (event.shiftKey && this.anchorId) {
      const items = this.items;
      const from = items.findIndex(candidate => candidate.id === this.anchorId);
      const to = items.findIndex(candidate => candidate.id === item.id);
      if (!(event.ctrlKey || event.metaKey)) this.selected.clear();
      for (const candidate of items.slice(Math.min(from, to), Math.max(from, to) + 1)) this.selected.add(candidate.id);
    } else if (event.ctrlKey || event.metaKey) {
      this.toggle(item, false);
      this.anchorId = item.id;
    } else {
      this.selectOnly(item, false);
    }
    this.focusId = item.id;
    this.render();
    this.focusRow();
  }

  toggle(item, render = true) {
    if (this.selected.has(item.id)) this.selected.delete(item.id);
    else this.selected.add(item.id);
    this.anchorId = item.id;
    this.focusId = item.id;
    if (render) { this.render(); this.focusRow(); }
  }

  selectOnly(item, render = true) {
    this.selected = new Set([item.id]);
    this.anchorId = this.focusId = item.id;
    if (render) this.render();
  }

  selectAll() {
    this.selected = new Set(this.items.map(item => item.id));
    this.render();
    announce(`${this.selected.size} selected`);
  }

  clearSelection() {
    if (!this.selected.size) return;
    this.selected.clear();
    this.render();
  }

  focusRow() {
    const id = this.focusId ?? this.items[0]?.id;
    if (!id) return;
    const node = [...document.querySelectorAll("#main [data-id]")].find(candidate => candidate.dataset.id === id);
    if (!node) return;
    for (const other of document.querySelectorAll("#main [data-id][tabindex='0']")) other.tabIndex = -1;
    node.tabIndex = 0;
    node.focus({ preventScroll: false });
    node.scrollIntoView({ block: "nearest" });
  }

  keyItem(event, item) {
    const items = this.items;
    const index = items.findIndex(candidate => candidate.id === item.id);
    const columns = this.layout === "grid" && this.mode !== "search" && this.mode !== "recent"
      ? Math.max(1, Math.round(event.currentTarget.parentElement.clientWidth / event.currentTarget.offsetWidth)) : 1;
    const move = delta => {
      const next = items[Math.min(items.length - 1, Math.max(0, index + delta))];
      if (!next) return;
      if (event.shiftKey) {
        this.anchorId ??= item.id;
        const from = items.findIndex(candidate => candidate.id === this.anchorId);
        const to = items.indexOf(next);
        this.selected = new Set(items.slice(Math.min(from, to), Math.max(from, to) + 1).map(candidate => candidate.id));
      } else if (!(event.ctrlKey || event.metaKey)) {
        this.selected = new Set([next.id]);
        this.anchorId = next.id;
      }
      this.focusId = next.id;
      this.render();
      this.focusRow();
    };
    const key = event.key;
    if (key === "ArrowDown") move(columns);
    else if (key === "ArrowUp") move(-columns);
    else if (key === "ArrowRight" && columns > 1) move(1);
    else if (key === "ArrowLeft" && columns > 1) move(-1);
    else if (key === "Home") move(-index);
    else if (key === "End") move(items.length - 1 - index);
    else if (key === "Enter") this.open(item);
    else if (key === " ") this.toggle(item);
    else if (key === "ContextMenu" || (key === "F10" && event.shiftKey)) {
      if (!this.selected.has(item.id)) this.selectOnly(item);
      const rect = event.currentTarget.getBoundingClientRect();
      openMenu({ x: rect.left + 48, y: rect.bottom }, this.actionsFor(this.selection));
    } else return;
    event.preventDefault();
  }

  /// Shortcuts that apply to the whole view, from the app's key handler.
  shortcut(event) {
    const key = event.key;
    const selection = this.selection;
    const mod = event.ctrlKey || event.metaKey;
    if (mod && key.toLowerCase() === "a") { this.selectAll(); return true; }
    if (key === "Escape" && (this.selected.size || this.pendingMove)) {
      if (this.pendingMove) this.pendingMove = null;
      else this.selected.clear();
      this.render();
      return true;
    }
    if (key === "i" && !mod) { this.toggleDetails(); return true; }
    if (this.mode === "files") {
      if ((key === "Delete" || (key === "Backspace" && mod)) && selection.length) { this.trash(selection); return true; }
      if (key === "F2" && selection.length === 1) { this.rename(selection[0]); return true; }
      if ((key === "Backspace" || (key === "ArrowUp" && event.altKey)) && this.listing?.crumbs?.length > 1) {
        this.app.navigate(this.folderHash(this.listing.crumbs.at(-2).id));
        return true;
      }
    }
    if (this.mode === "trash" && key === "Delete" && selection.length) { this.deleteForever(selection); return true; }
    return false;
  }

  setSort(key) {
    this.sort = { key, dir: this.sort.key === key ? -this.sort.dir : key === "name" ? 1 : -1 };
    store("sort", this.sort);
    this.render();
  }

  sortMenu(anchor) {
    const item = (key, label) => ({
      label: `${label}${this.sort.key === key ? (this.sort.dir > 0 ? " ↑" : " ↓") : ""}`, icon: this.sort.key === key ? "check" : null, run: () => this.setSort(key),
    });
    openMenu(anchor, [item("name", "Name"), item("modified", "Modified"), item("size", "Size")], { label: "Sort by" });
  }

  toggleDetails() {
    this.detailsOpen = !this.detailsOpen;
    store("details", this.detailsOpen);
    this.render();
  }

  // ---- Actions ---------------------------------------------------------

  open(item) {
    if (this.mode === "search" || this.mode === "recent") return this.reveal(item);
    if (this.mode === "trash" || !item.name) return;
    if (item.folder) return this.app.navigate(this.folderHash(item.id));
    const files = this.items.filter(candidate => !candidate.folder && candidate.name);
    openPreview(this.call, item, {
      items: files,
      actions: target => this.space === "mine"
        ? [h("button", { type: "button", class: "btn secondary", "aria-label": "Share", onclick: () => linkDialog(this, target) }, icon("link"), h("span", { text: "Share" }))]
        : [],
      // Plugin editors save through the same upload as a dropped file
      // with the same name: a new version of the file.
      saveFile: this.writable && this.mode === "files"
        ? async (target, file) => {
          await this.call("upload", { file, name: target.name, replace: target.id });
          // List again before reporting success: downloads read the
          // current version from the listing, and the user may reopen
          // the file right away.
          await this.refresh();
          this.app.refreshAccount();
        }
        : undefined,
    });
  }

  menuFor(item, anchor) {
    if (!this.selected.has(item.id)) this.selectOnly(item);
    openMenu(anchor, this.actionsFor(this.selection));
  }

  /// The actions for `items`. With `toolbar`, only the most common.
  actionsFor(items, { toolbar = false } = {}) {
    if (!items.length) return [];
    const one = items.length === 1 ? items[0] : null;
    const named = items.every(item => item.name);
    if (this.mode === "trash") {
      return [
        { label: "Restore", icon: "restore", run: () => this.restore(items) },
        { label: "Delete permanently", icon: "trash", danger: true, run: () => this.deleteForever(items) },
      ];
    }
    if (this.mode === "search" || this.mode === "recent") {
      return [{ label: one?.folder ? "Open folder" : "Show in folder", icon: "folder", run: () => this.reveal(items[0]), disabled: !one }];
    }
    const actions = [];
    if (one && !toolbar) actions.push({ label: one.folder ? "Open" : "Preview", icon: one.folder ? "folder" : "eye", run: () => this.open(one), disabled: !one.name });
    if (named) actions.push({ label: "Download", icon: "download", run: () => this.download(items) });
    const mine = this.space === "mine";
    if (one && named && mine) actions.push({ label: one.link ? "Manage link" : "Share link", icon: "link", run: () => linkDialog(this, one) });
    if (one && named && mine) actions.push({ label: "Share with people", icon: "users", run: () => accessDialog(this, one) });
    if (!this.writable) return actions;
    if (!toolbar) actions.push("-");
    if (named && mine) {
      actions.push({ label: "Move to…", icon: "move", run: () => this.startMove("move", items) });
      if (!toolbar) actions.push({ label: "Make a copy…", icon: "copy", run: () => this.startMove("copy", items) });
    }
    if (one && !toolbar) actions.push({ label: "Rename", icon: "pencil", hint: "F2", run: () => this.rename(one) });
    if (one && !one.folder && named && !toolbar) actions.push({ label: "Version history", icon: "history", run: () => versionsDialog(this, one) });
    if (!toolbar) actions.push({ label: "Details", icon: "info", hint: "I", run: () => { this.detailsOpen = true; store("details", true); this.render(); } });
    if (!toolbar) actions.push("-");
    actions.push({ label: "Move to trash", icon: "trash", danger: true, hint: toolbar ? null : "Del", run: () => this.trash(items) });
    return actions;
  }

  async rename(item) {
    await promptName({
      title: item.folder ? "Rename folder" : "Rename file", value: item.name ?? "", submit: "Rename",
      action: async name => {
        if (name === item.name) return;
        await this.call("rename", { id: item.id, name });
        toast("Renamed.", { kind: "success" });
        await this.refresh();
      },
    });
  }

  async trash(items) {
    const ids = items.map(item => item.id);
    try {
      const { failed } = await this.call("remove", { ids });
      this.reportBulk(ids.length - failed.length, failed, "moved to trash", {
        label: "Undo", run: () => this.call("restore", { ids }).then(() => this.refresh(), error => toast(errorText(error), { kind: "error" })),
      });
    } catch (error) {
      toast(errorText(error), { kind: "error" });
    }
    this.selected.clear();
    await this.refresh();
    this.app.refreshAccount();
  }

  async restore(items) {
    const ids = items.map(item => item.id);
    try {
      const { failed } = await this.call("restore", { ids });
      this.reportBulk(ids.length - failed.length, failed, "restored");
    } catch (error) {
      toast(errorText(error), { kind: "error" });
    }
    this.selected.clear();
    await this.refresh();
  }

  async deleteForever(items) {
    const ok = await confirmAction({
      title: items.length === 1 ? "Delete permanently?" : `Delete ${items.length} items permanently?`,
      message: items.length === 1 ? `“${items[0].name ?? "Encrypted item"}” will be deleted permanently. This cannot be undone.`
        : "These items will be deleted permanently. This cannot be undone.",
      submit: "Delete permanently",
      action: async () => {
        const ids = items.map(item => item.id);
        const { failed } = await this.call("delete", { ids });
        this.reportBulk(ids.length - failed.length, failed, "deleted");
        return true;
      },
    });
    if (!ok) return;
    this.selected.clear();
    await this.refresh();
    this.app.refreshAccount();
  }

  async emptyTrash() {
    const ok = await confirmAction({
      title: "Empty trash?", message: "Everything in Trash will be deleted permanently. This cannot be undone.",
      submit: "Empty trash", action: async () => { await this.call("emptyTrash"); return true; },
    });
    if (!ok) return;
    toast("Trash emptied.", { kind: "success" });
    await this.refresh();
    this.app.refreshAccount();
  }

  reportBulk(done, failed, verb, action) {
    if (failed.length) {
      toast(`${done ? `${plural(done, "item")} ${verb}. ` : ""}${plural(failed.length, "item")} failed: ${failed[0].error}`, { kind: "error" });
    } else {
      toast(`${done === 1 ? "Item" : plural(done, "item")} ${verb}.`, { kind: "success", action });
    }
  }

  startMove(action, items) {
    this.pendingMove = { action, items: items.map(item => ({ id: item.id, name: item.name })), parents: this.listing.crumbs.map(crumb => crumb.id), source: this.listing.id };
    this.selected.clear();
    this.render();
    announce(`${action === "move" ? "Moving" : "Copying"}. Open the destination folder, then choose ${action === "move" ? "Move here" : "Copy here"}.`);
  }

  async completeMove() {
    const move = this.pendingMove;
    const same = move.source === this.listing.id;
    if (move.action === "move" && same) {
      toast("Choose another folder to move to.", { kind: "error" });
      return;
    }
    if (move.action === "move" && move.items.some(item => this.listing.crumbs.some(crumb => crumb.id === item.id))) {
      toast("A folder cannot move into itself.", { kind: "error" });
      return;
    }
    this.pendingMove = null;
    this.render();
    const failed = [];
    for (const item of move.items) {
      const name = move.action === "copy" && same ? `Copy of ${item.name}` : item.name;
      try {
        await this.call(move.action, { id: item.id, originalName: item.name, parents: move.parents, name });
      } catch (error) {
        failed.push({ id: item.id, error: errorText(error) });
      }
    }
    this.reportBulk(move.items.length - failed.length, failed, move.action === "move" ? "moved" : "copied");
    await this.refresh();
    this.app.refreshAccount();
  }

  download(items) {
    const one = items.length === 1 ? items[0] : null;
    if (one && !one.folder) {
      const destination = chooseDestination(one.name);
      this.app.transfers.add({
        name: one.name, size: one.size, kind: "download", item: one,
        run: (signal, onProgress) => save(this.call, "download", { id: one.id }, destination, { signal, onProgress }),
      });
      return;
    }
    const name = `${one ? one.name : this.listing.crumbs?.length > 1 ? this.listing.title : "My files"}.zip`;
    const destination = chooseDestination(name);
    this.app.transfers.add({
      name, kind: "archive", item: { name },
      run: (signal, onProgress) => save(this.call, "archive", { ids: items.map(item => item.id), name }, destination, { signal, onProgress }),
    });
  }

  async rebuildIndex() {
    this.listing = null;
    this.render();
    try {
      await this.call("searchRefresh");
      toast("Search index rebuilt.", { kind: "success" });
    } catch (error) {
      toast(errorText(error), { kind: "error" });
    }
    await this.refresh();
  }

  // ---- Drag and drop ---------------------------------------------------

  /// Lets items dragged within the list, or files from the desktop, drop
  /// on `node`, which stands for the folder `id`.
  dropTarget(node, id, item) {
    node.addEventListener("dragover", event => {
      const internal = event.dataTransfer.types.includes("application/x-psh-items");
      if (internal && this.selected.has(id)) return;
      if (!internal && !event.dataTransfer.types.includes("Files")) return;
      event.preventDefault();
      event.stopPropagation();
      event.dataTransfer.dropEffect = internal ? "move" : "copy";
      node.classList.add("drop-target");
      // Moving within the list needs only the row highlight; the
      // overlay speaks of uploads.
      if (!internal) this.app.dropHint(item ? item.name : null);
    });
    node.addEventListener("dragleave", () => node.classList.remove("drop-target"));
    node.addEventListener("drop", async event => {
      node.classList.remove("drop-target");
      event.preventDefault();
      event.stopPropagation();
      this.app.dropHint(undefined);
      const internal = event.dataTransfer.getData("application/x-psh-items");
      if (internal) return this.dropMove(JSON.parse(internal), id, item);
      this.app.uploadDrop(event.dataTransfer, item ? { parentName: item.name } : { folderId: id });
    });
  }

  dropZone(scroll) {
    scroll.addEventListener("dragover", event => {
      if (!event.dataTransfer.types.includes("Files")) return;
      event.preventDefault();
      scroll.classList.add("dragging");
      this.app.dropHint(null);
    });
    scroll.addEventListener("dragleave", event => {
      if (!scroll.contains(event.relatedTarget)) scroll.classList.remove("dragging");
    });
    scroll.addEventListener("drop", event => {
      scroll.classList.remove("dragging");
      this.app.dropHint(undefined);
      if (!event.dataTransfer.types.includes("Files")) return;
      event.preventDefault();
      this.app.uploadDrop(event.dataTransfer, {});
    });
  }

  /// Moves listed items onto a folder: a child folder row, or a crumb.
  async dropMove(ids, folderId, folderItem) {
    const items = this.listing.items.filter(item => ids.includes(item.id) && item.id !== folderId);
    if (!items.length) return;
    const parents = this.listing.crumbs.map(crumb => crumb.id);
    const here = this.listing.id;
    // The worker moves into the folder it has open, so open the target.
    try {
      await this.call("browse", { id: folderId });
    } catch (error) {
      toast(errorText(error), { kind: "error" });
      return;
    }
    const failed = [];
    for (const item of items) {
      try {
        await this.call("move", { id: item.id, originalName: item.name, parents, name: item.name });
      } catch (error) {
        failed.push({ id: item.id, error: errorText(error) });
      }
    }
    this.reportBulk(items.length - failed.length, failed, `moved to “${folderItem?.name ?? this.listing.crumbs.find(crumb => crumb.id === folderId)?.name}”`);
    // Return to the folder the user was in.
    this.selected.clear();
    await this.load("files", { id: here });
  }

  // ---- Details ---------------------------------------------------------

  renderDetails() {
    const selection = this.selection;
    const item = selection.length === 1 ? selection[0] : null;
    const panel = h("aside", { class: "details", "aria-label": "Details" },
      h("header", { class: "details-header" },
        h("h2", { text: item ? "Details" : selection.length ? `${selection.length} items` : "Details" }),
        h("button", { type: "button", class: "btn icon-only ghost", "aria-label": "Close details", onclick: () => this.toggleDetails() }, icon("x"))));
    if (!item) {
      if (selection.length) {
        const size = selection.reduce((sum, entry) => sum + (entry.size ?? 0), 0);
        panel.append(h("dl", { class: "details-list" },
          detail("Selected", plural(selection.length, "item")),
          detail("Files", String(selection.filter(entry => !entry.folder).length)),
          detail("Size of files", bytes(size))));
      } else {
        panel.append(h("p", { class: "details-empty", text: "Select an item to see its details." }));
      }
      return panel;
    }
    const preview = h("div", { class: "details-preview" });
    const url = this.thumbs.get(item.id);
    preview.append(url ? h("img", { src: url, alt: "" }) : fileIcon(item, 36));
    const kind = kindOf(item);
    panel.append(preview,
      h("p", { class: "details-name", text: item.name ?? "Encrypted item" }),
      h("dl", { class: "details-list" },
        detail("Type", item.mime && !item.folder ? `${KIND_LABELS[kind]} (${item.mime})` : KIND_LABELS[kind]),
        item.folder ? null : detail("Size", item.size != null ? `${bytes(item.size)} encrypted` : "—"),
        detail(this.mode === "trash" ? "Deleted" : "Modified", dateTime(item.modified)),
        item.created ? detail("Created", dateTime(item.created)) : null,
        item.path ? detail("Location", ["My files", ...item.path].join(" / "))
          : this.mode === "files" ? detail("Location", this.listing.crumbs.map(crumb => crumb.name).join(" / ")) : null,
        this.mode === "files" && this.space === "mine" ? detail("Sharing", item.link ? "Public link active" : item.shared ? "Shared with people" : "Private") : null,
        detail("Encryption", "End-to-end encrypted")));
    if (this.mode === "files" && item.name) {
      const actions = h("div", { class: "details-actions" });
      for (const action of this.actionsFor([item]).filter(action => action !== "-" && action.label !== "Details")) {
        actions.append(h("button", { type: "button", class: `btn ghost${action.danger ? " danger-text" : ""}`, onclick: action.run }, icon(action.icon), h("span", { text: action.label })));
      }
      panel.append(actions);
    }
    return panel;
  }

  // ---- Thumbnails ------------------------------------------------------

  async loadThumbnails() {
    if (this.mode !== "files" || !this.listing) return;
    if (this.layout !== "grid" && !this.detailsOpen) return;
    const wanted = this.listing.items.filter(item => item.thumbnail && !this.thumbs.has(item.id) && !this.thumbQueue.has(item.id));
    if (!wanted.length) return;
    for (const item of wanted) this.thumbQueue.add(item.id);
    let changed = false;
    for (let start = 0; start < wanted.length; start += 30) {
      const batch = wanted.slice(start, start + 30).map(item => item.id);
      try {
        for (const [id, bytes] of await this.call("thumbnails", { ids: batch })) {
          this.thumbs.set(id, URL.createObjectURL(new Blob([bytes], { type: "image/jpeg" })));
          changed = true;
        }
      } catch {
        // Tiles keep their icons.
      }
    }
    if (this.thumbs.size > 2000) {
      for (const [id, url] of [...this.thumbs].slice(0, 1000)) { URL.revokeObjectURL(url); this.thumbs.delete(id); }
    }
    if (changed) this.render();
  }

  /// Clears everything at sign-out.
  reset() {
    for (const url of this.thumbs.values()) URL.revokeObjectURL(url);
    this.thumbs.clear();
    this.thumbQueue.clear();
    this.listing = null;
    this.selected.clear();
    this.pendingMove = null;
  }
}

function detail(label, value) {
  return h("div", {}, h("dt", { text: label }), h("dd", { text: value }));
}

export { date };
