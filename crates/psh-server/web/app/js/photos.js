// Photos: the Photos library as a timeline grouped by month, favourites,
// and albums. Photos come from the phone apps and Proton-compatible
// clients; this view reads them through the worker's Photos drive.
//
// Routes: `#/photos`, `#/photos/favorites`, `#/photos/albums`,
// `#/photos/albums/{id}`, `#/photos/hidden`, `#/photos/hidden/{id}` and
// `#/photos/hidden-trash`.
//
// Hidden albums (Axion's `hidden-albums`) and their photos show up nowhere
// else, on the server too. Here they stay behind a deliberate "Show" that
// lasts until the user leaves them or the tab goes to the background. That
// is a privacy screen, not encryption: anyone signed in can open them.

import { h, $, announce } from "./dom.js";
import { icon } from "./icons.js";
import { toast, errorText, promptName, confirmAction, openMenu, modal, field } from "./ui.js";
import { openPreview, fileIcon } from "./preview.js";
import { dateTime } from "./format.js";

const month = new Intl.DateTimeFormat(undefined, { month: "long", year: "numeric" });

export class Photos {
  constructor(app) {
    this.app = app;
    this.call = (command, payload = {}, options) => app.call(command, { ...payload, space: "photos" }, options);
    this.reset();
  }

  reset() {
    for (const url of this.thumbs?.values() ?? []) URL.revokeObjectURL(url);
    this.thumbs = new Map();
    this.timeline = null;
    this.albums = null;
    this.hiddenAlbums = null;
    this.selected = new Set();
    this.lock();
  }

  /// Hides hidden albums again until the user asks to see them.
  lock() {
    this.unlocked = false;
    this.hiddenAlbums = null;
    if (!this.watchingVisibility) {
      this.watchingVisibility = true;
      document.addEventListener("visibilitychange", () => {
        if (document.visibilityState !== "hidden" || !this.unlocked) return;
        this.lock();
        if (this.app.route?.name === "photos" && this.tab === "hidden") this.render(["hidden"]);
      });
    }
  }

  get inHidden() {
    return this.tab === "hidden";
  }

  /// The hidden section: its albums, one of them, or its trash.
  static isHidden(tab) {
    return tab === "hidden" || tab === "hidden-trash";
  }

  /// Renders the route `parts` (what follows `#/photos/`).
  async render(parts = []) {
    // A newer render (a route change, a live refresh) wins over this one.
    const ticket = this.ticket = (this.ticket ?? 0) + 1;
    const [tab = "all", album] = parts;
    const place = (tab === "albums" || tab === "hidden") && album ? `album:${album}` : tab;
    if (place !== this.place) this.selected.clear();
    this.place = place;
    // Leaving hidden albums locks them again.
    if (!Photos.isHidden(tab)) this.lock();
    const main = $("#main");
    const body = h("div", { class: "explorer-scroll photos-body" },
      h("div", { class: "loading-state" }, h("div", { class: "spinner" }), h("span", { text: "Loading photos…" })));
    this.body = body;
    const refresh = () => { this.timeline = null; this.albums = null; this.hiddenAlbums = null; this.render(parts); };
    const tools = h("div", { class: "view-tools" },
      h("button", { type: "button", class: "btn icon-only ghost", "aria-label": "Refresh", title: "Refresh", onclick: refresh }, icon("refresh")));
    let title = "Photos";
    let heading = h("h1", { id: "page-title", tabIndex: -1, text: title });
    const section = tab === "hidden" ? ["Hidden albums", "#/photos/hidden"] : ["Albums", "#/photos/albums"];
    if (album) {
      heading = h("nav", { class: "breadcrumbs", "aria-label": "Album path" },
        h("button", { type: "button", class: "crumb", text: section[0], onclick: () => this.app.navigate(section[1]) }),
        h("span", { class: "crumb-separator", "aria-hidden": "true" }, icon("chevron-right", { size: 16 })),
        this.albumTitle = h("h1", { class: "crumb current", id: "page-title", tabIndex: -1, "aria-current": "page", text: "Album" }));
    } else if (tab === "albums") {
      tools.prepend(
        h("button", { type: "button", class: "btn secondary", onclick: () => { this.unlocked = true; this.app.navigate("#/photos/hidden"); } }, icon("lock"), h("span", { class: "label-optional", text: "Hidden" })),
        h("button", { type: "button", class: "btn primary", onclick: () => this.createAndOpenAlbum() }, icon("plus"), h("span", { text: "New album" })));
    } else if (Photos.isHidden(tab)) {
      const separator = () => h("span", { class: "crumb-separator", "aria-hidden": "true" }, icon("chevron-right", { size: 16 }));
      heading = h("nav", { class: "breadcrumbs", "aria-label": "Album path" },
        h("button", { type: "button", class: "crumb", text: "Albums", onclick: () => this.app.navigate("#/photos/albums") }),
        separator(),
        ...(tab === "hidden"
          ? [h("h1", { class: "crumb current", id: "page-title", tabIndex: -1, "aria-current": "page", text: "Hidden albums" })]
          : [h("button", { type: "button", class: "crumb", text: "Hidden albums", onclick: () => this.app.navigate("#/photos/hidden") }),
            separator(),
            h("h1", { class: "crumb current", id: "page-title", tabIndex: -1, "aria-current": "page", text: "Trash" })]));
      if (this.unlocked) {
        tools.prepend(h("button", { type: "button", class: "btn secondary", onclick: () => { this.lock(); this.render([tab]); } }, icon("lock"), h("span", { class: "label-optional", text: "Lock" })));
        if (tab === "hidden") {
          tools.prepend(h("button", { type: "button", class: "btn secondary", onclick: () => this.app.navigate("#/photos/hidden-trash") }, icon("trash"), h("span", { class: "label-optional", text: "Trash" })));
        }
      }
    } else {
      tools.prepend(h("button", { type: "button", class: "btn primary", onclick: () => this.pickUploads() }, icon("upload"), h("span", { class: "label-optional", text: "Upload" })));
    }
    this.toolbar = h("div", { class: "toolbar" });
    main.replaceChildren(
      h("div", { class: "view-header" }, h("div", { class: "view-title" }, heading), tools),
      this.toolbar,
      body);
    document.title = `${title} · ${this.app.instanceName}`;
    this.tab = tab;
    try {
      if (Photos.isHidden(tab) && !this.unlocked) {
        this.drawLocked(parts);
      } else if (tab === "hidden-trash") {
        const { items } = await this.call("hiddenTrash");
        if (ticket !== this.ticket) return;
        this.drawHiddenTrash(items);
      } else if (album) {
        const current = await this.call("album", { id: album });
        if (ticket !== this.ticket) return;
        this.current = current;
        this.albumTitle.textContent = this.current.title;
        document.title = `${this.current.title} · ${this.app.instanceName}`;
        this.drawPhotos();
      } else if (tab === "albums") {
        const albums = this.albums ?? (await this.call("albums")).items;
        if (ticket !== this.ticket) return;
        this.albums = albums;
        this.drawAlbums();
      } else if (tab === "hidden") {
        const albums = this.hiddenAlbums ?? (await this.call("albums", { hidden: true })).items;
        if (ticket !== this.ticket) return;
        this.hiddenAlbums = albums;
        this.drawAlbums();
      } else {
        const timeline = this.timeline ?? await this.call("timeline");
        if (ticket !== this.ticket) return;
        this.current = this.timeline = timeline;
        this.drawPhotos();
      }
    } catch (error) {
      if (ticket !== this.ticket) return;
      this.toolbar.replaceChildren(this.tabs());
      body.replaceChildren(emptyState("alert", "Could not load photos", errorText(error),
        h("button", { type: "button", class: "btn secondary", text: "Try again", onclick: refresh })));
    }
  }

  /// Lists again after a change elsewhere, and redraws only if something
  /// on screen differs, keeping the scroll position.
  async refreshQuietly() {
    const hash = location.hash;
    const ticket = this.ticket;
    const shape = list => JSON.stringify((list ?? []).map(item => [item.id, item.name, item.favorite, item.count, item.cover]));
    try {
      if (this.place.startsWith("album:")) {
        const album = await this.call("album", { id: this.current.id });
        if (shape(album.items) === shape(this.current.items)) return;
      } else if (this.tab === "albums") {
        const { items } = await this.call("albums");
        if (shape(items) === shape(this.albums)) return;
      } else if (this.tab === "hidden-trash") {
        return;
      } else if (this.tab === "hidden") {
        if (!this.unlocked) return;
        const { items } = await this.call("albums", { hidden: true });
        if (shape(items) === shape(this.hiddenAlbums)) return;
      } else {
        const timeline = await this.call("timeline");
        if (shape(timeline.items) === shape(this.timeline?.items)) return;
      }
    } catch {
      return;
    }
    // The user moved on meanwhile; that render shows fresh data anyway.
    if (location.hash !== hash || ticket !== this.ticket) return;
    const scroll = this.body?.scrollTop ?? 0;
    this.timeline = null;
    this.albums = null;
    this.hiddenAlbums = null;
    await this.render(hash.split("/").slice(2).map(decodeURIComponent));
    if (this.body) this.body.scrollTop = scroll;
  }

  get inAlbum() {
    return this.place.startsWith("album:");
  }

  tabs() {
    const tab = (label, route, name) => h("button", { type: "button", "aria-pressed": String((this.tab === name || (name === "albums" && Photos.isHidden(this.tab))) && !this.inAlbum), text: label,
      onclick: () => this.app.navigate(route) });
    return h("div", { class: "segmented", role: "group", "aria-label": "Show" },
      tab("All photos", "#/photos", "all"), tab("Favorites", "#/photos/favorites", "favorites"), tab("Albums", "#/photos/albums", "albums"));
  }

  get items() {
    const items = this.current?.items ?? [];
    return this.tab === "favorites" ? items.filter(item => item.favorite) : items;
  }

  // ---- Photos grid -----------------------------------------------------

  drawToolbar() {
    const items = this.items;
    const selection = items.filter(item => this.selected.has(item.id));
    if (selection.length) {
      const actions = [
        h("button", { type: "button", class: "btn ghost small", "aria-label": "Clear selection", onclick: () => { this.selected.clear(); this.drawPhotos(); } }, icon("x")),
        h("strong", { class: "selection-count", text: `${selection.length} selected` }),
        h("span", { class: "spacer" }),
        h("button", { type: "button", class: "btn secondary small", onclick: event => this.addToAlbumMenu(event.currentTarget, selection) }, icon("plus"), h("span", { text: "Add to album" })),
      ];
      if (!this.inHidden) {
        actions.push(h("button", { type: "button", class: "btn secondary small", onclick: event => this.hideMenu(event.currentTarget, selection) }, icon("lock"), h("span", { text: "Hide" })));
      }
      if (this.inAlbum) {
        actions.push(h("button", { type: "button", class: "btn secondary small", onclick: () => this.removeFromAlbum(selection) }, icon("x"), h("span", { text: "Remove from album" })));
      }
      this.toolbar.className = "toolbar selection-bar";
      this.toolbar.replaceChildren(...actions);
      return;
    }
    this.toolbar.className = "toolbar";
    const count = h("span", { class: "muted small", "aria-live": "polite", text: items.length === 1 ? "1 photo" : `${items.length} photos` });
    if (this.inAlbum) {
      this.toolbar.replaceChildren(
        h("button", { type: "button", class: "btn secondary small", onclick: () => this.pickPhotos() }, icon("plus"), h("span", { text: "Add photos" })),
        h("button", { type: "button", class: "btn ghost small", "aria-label": "Album actions", onclick: event => this.albumMenu(event.currentTarget, { id: this.current.id, name: this.current.title, hidden: this.inHidden }) }, icon("more")),
        h("span", { class: "spacer" }), count);
    } else {
      this.toolbar.replaceChildren(this.tabs(), h("span", { class: "spacer" }), count);
    }
  }

  drawPhotos() {
    this.drawToolbar();
    const items = this.items;
    if (!items.length) {
      this.body.replaceChildren(this.inAlbum
        ? emptyState("image", "This album is empty", this.inHidden
          ? "Photos you add here leave the timeline and every other album."
          : "Add photos from your library to this album.")
        : this.tab === "favorites"
          ? emptyState("star", "No favorites yet", "Open a photo and mark it as a favorite to find it here.")
          : emptyState("image", "No photos yet", "Upload photos here, or back them up from a compatible app such as Proton Gallery for Axion. The newest show first.",
            h("button", { type: "button", class: "btn primary", onclick: () => this.pickUploads() }, icon("upload"), h("span", { text: "Upload photos" }))));
      return;
    }
    this.body.replaceChildren(...groups(items).map(([label, photos]) => h("section", { class: "photo-group", "aria-label": label },
      h("h2", { class: "section-label", text: label }),
      h("ul", { class: "photo-grid" }, photos.map(item => this.tile(item, items))))));
    this.loadThumbnails(items);
  }

  tile(item, items) {
    const name = item.name ?? "Encrypted photo";
    const image = this.thumbs.get(item.id);
    const selected = this.selected.has(item.id);
    return h("li", { class: `photo-tile${selected ? " selected" : ""}`, dataset: { id: item.id } },
      h("button", { type: "button", class: "photo-open", "aria-label": `Open ${name}`, title: name,
        onclick: event => (this.selected.size || event.ctrlKey || event.metaKey) ? this.toggleSelected(item) : this.open(item, items) },
        image ? h("img", { src: image, alt: "", decoding: "async" }) : h("span", { class: "photo-placeholder" }, fileIcon(item, 28))),
      h("button", { type: "button", class: "photo-select", role: "checkbox", "aria-checked": String(selected), "aria-label": `Select ${name}`,
        onclick: () => this.toggleSelected(item) }, icon("check", { size: 14 })),
      h("button", { type: "button", class: `photo-favorite${item.favorite ? " on" : ""}`, "aria-pressed": String(Boolean(item.favorite)),
        "aria-label": item.favorite ? `Remove ${name} from favorites` : `Add ${name} to favorites`,
        onclick: () => this.toggleFavorite(item) }, icon("star", { size: 16 })));
  }

  toggleSelected(item) {
    if (this.selected.has(item.id)) this.selected.delete(item.id);
    else this.selected.add(item.id);
    const scroll = this.body.scrollTop;
    this.drawPhotos();
    this.body.scrollTop = scroll;
    this.body.querySelector(`.photo-tile[data-id="${CSS.escape(item.id)}"] .photo-select`)?.focus();
  }

  async loadThumbnails(items) {
    const wanted = items.filter(item => item.thumbnail && !this.thumbs.has(item.id));
    for (let start = 0; start < wanted.length; start += 30) {
      const batch = wanted.slice(start, start + 30).map(item => item.id);
      try {
        for (const [id, bytes] of await this.call("thumbnails", { ids: batch })) {
          const url = URL.createObjectURL(new Blob([bytes], { type: "image/jpeg" }));
          this.thumbs.set(id, url);
          for (const slot of document.querySelectorAll(`[data-id="${CSS.escape(id)}"] .photo-open, [data-cover="${CSS.escape(id)}"]`)) {
            slot.replaceChildren(h("img", { src: url, alt: "", decoding: "async" }));
          }
        }
      } catch {
        // Tiles keep their icons.
      }
      if (this.app.route.name !== "photos") return;
    }
  }

  open(item, items) {
    openPreview(this.call, item, {
      items,
      actions: target => [
        h("button", { type: "button", class: "btn secondary", "aria-pressed": String(Boolean(target.favorite)),
          onclick: async event => {
            const button = event.currentTarget;
            await this.toggleFavorite(target);
            button.setAttribute("aria-pressed", String(Boolean(target.favorite)));
            button.querySelector("span").textContent = target.favorite ? "Favorite" : "Add to favorites";
          } }, icon("star"), h("span", { text: target.favorite ? "Favorite" : "Add to favorites" })),
        h("button", { type: "button", class: "btn secondary", onclick: event => this.addToAlbumMenu(event.currentTarget, [target]) },
          icon("plus"), h("span", { text: "Add to album" })),
        ...(this.inHidden ? [] : [h("button", { type: "button", class: "btn secondary", onclick: event => this.hideMenu(event.currentTarget, [target]) },
          icon("lock"), h("span", { text: "Hide" }))]),
        h("button", { type: "button", class: "btn secondary", onclick: () => this.changeDate(target) },
          icon("clock"), h("span", { text: "Change date" })),
      ],
    });
  }

  /// Moves a photo to another place in the timeline. Only the date the
  /// server sorts by changes; the photo's own metadata stays as taken.
  changeDate(item) {
    const pad = n => String(n).padStart(2, "0");
    const at = new Date((item.captured || item.modified || 0) * 1000);
    const local = `${at.getFullYear()}-${pad(at.getMonth() + 1)}-${pad(at.getDate())}T${pad(at.getHours())}:${pad(at.getMinutes())}`;
    const input = h("input", { type: "datetime-local", value: local, required: true });
    return modal({
      title: "Change date",
      description: "The photo moves to this date in the timeline. Its own metadata keeps the original date.",
      submit: "Save",
      content: [field("Taken", input)],
      action: async () => {
        const captured = Math.floor(new Date(input.value).getTime() / 1000);
        if (!Number.isFinite(captured)) throw new Error("Enter a date and time.");
        await this.call("captureTime", { id: item.id, captured });
        for (const copy of [item, ...[this.timeline, this.current].flatMap(list => list?.items.filter(other => other.id === item.id) ?? [])]) {
          copy.captured = captured;
        }
        this.timeline = null;
        toast("Date changed.", { kind: "success" });
        return true;
      },
    });
  }

  async toggleFavorite(item) {
    const favorite = !item.favorite;
    try {
      await this.call("favorite", { id: item.id, favorite });
    } catch (error) {
      toast(errorText(error), { kind: "error" });
      return;
    }
    // The timeline and an open album may hold separate copies.
    for (const copy of [item, ...[this.timeline, this.current].flatMap(list => list?.items.filter(other => other.id === item.id) ?? [])]) {
      copy.favorite = favorite;
    }
    announce(favorite ? "Added to favorites." : "Removed from favorites.");
    const button = document.querySelector(`.photo-tile[data-id="${CSS.escape(item.id)}"] .photo-favorite`);
    if (button) {
      const name = item.name ?? "Encrypted photo";
      button.classList.toggle("on", favorite);
      button.setAttribute("aria-pressed", String(favorite));
      button.setAttribute("aria-label", favorite ? `Remove ${name} from favorites` : `Add ${name} to favorites`);
    }
    if (this.tab === "favorites" && !favorite && !document.querySelector("dialog.preview")) this.drawPhotos();
  }

  // ---- Albums ----------------------------------------------------------

  drawAlbums() {
    this.drawToolbarAlbums();
    const albums = this.inHidden ? this.hiddenAlbums : this.albums;
    if (!albums.length && this.inHidden) {
      this.body.replaceChildren(emptyState("lock", "No hidden albums",
        "Hide an album from its menu, or select photos and choose Hide. Hidden photos leave the timeline and every other album."));
      return;
    }
    if (!albums.length) {
      this.body.replaceChildren(emptyState("image", "No albums yet", "Group photos into albums. Albums share photos with the timeline and take no extra space.",
        h("button", { type: "button", class: "btn primary", onclick: () => this.createAndOpenAlbum() }, icon("plus"), h("span", { text: "New album" }))));
      return;
    }
    this.body.replaceChildren(h("ul", { class: "album-grid" }, albums.map(album => {
      const name = album.name ?? "Encrypted album";
      const cover = album.cover && this.thumbs.get(album.cover);
      return h("li", { class: "album-card" },
        h("button", { type: "button", class: "album-open", onclick: () => this.app.navigate(`#/photos/${album.hidden ? "hidden" : "albums"}/${encodeURIComponent(album.id)}`) },
          h("span", { class: "album-cover", dataset: album.cover ? { cover: album.cover } : {} },
            cover ? h("img", { src: cover, alt: "", decoding: "async" }) : icon("image", { size: 32 })),
          h("span", { class: "album-text" },
            h("strong", { text: name }),
            h("span", { text: album.count === 1 ? "1 photo" : `${album.count ?? 0} photos` }))),
        h("button", { type: "button", class: "btn icon-only ghost album-more", "aria-label": `Actions for ${name}`,
          onclick: event => this.albumMenu(event.currentTarget, album) }, icon("more")));
    })));
    const covers = albums.filter(album => album.cover && !this.thumbs.has(album.cover)).map(album => ({ id: album.cover, thumbnail: true }));
    if (covers.length) this.coverThumbnails(covers);
  }

  drawToolbarAlbums() {
    const albums = this.inHidden ? this.hiddenAlbums : this.albums;
    this.toolbar.className = "toolbar";
    this.toolbar.replaceChildren(this.tabs(), h("span", { class: "spacer" }),
      h("span", { class: "muted small", text: albums.length === 1 ? "1 album" : `${albums.length} albums` }));
  }

  /// What a locked hidden section shows: what it is, and the way in.
  drawLocked(parts) {
    this.toolbar.className = "toolbar";
    this.toolbar.replaceChildren(this.tabs());
    this.body.replaceChildren(emptyState("lock", "Hidden albums",
      "Hidden albums and their photos show up nowhere else: not in the timeline, other albums or the trash, and not in other apps. They lock again when you leave them.",
      h("button", { type: "button", class: "btn primary", onclick: () => {
        this.unlocked = true;
        this.render(parts);
      } }, icon("eye"), h("span", { text: "Show hidden albums" }))));
  }

  /// Trashed photos of hidden albums. Nothing else lists them, so this is
  /// where they come back or go for good.
  drawHiddenTrash(items) {
    this.toolbar.className = "toolbar";
    this.toolbar.replaceChildren(this.tabs(), h("span", { class: "spacer" }),
      h("span", { class: "muted small", text: items.length === 1 ? "1 photo" : `${items.length} photos` }));
    if (!items.length) {
      this.body.replaceChildren(emptyState("trash", "No hidden photos in the trash",
        "Hidden photos deleted in other apps wait here. Restoring one puts it back into its hidden album."));
      return;
    }
    const row = item => h("li", { class: "option-row" },
      h("div", {},
        h("strong", { text: item.name ?? "Encrypted photo" }),
        h("div", { class: "muted small", text: item.modified ? `Deleted ${dateTime(item.modified)}` : "" })),
      h("div", { class: "row-buttons" },
        h("button", { type: "button", class: "btn secondary small", onclick: () => this.changeHiddenTrash("restore", item) }, icon("refresh"), h("span", { text: "Restore" })),
        h("button", { type: "button", class: "btn secondary small danger-text", onclick: () => this.changeHiddenTrash("delete", item) }, icon("trash"), h("span", { text: "Delete permanently" }))));
    this.body.replaceChildren(h("ul", { class: "hidden-trash", "aria-label": "Trashed hidden photos" }, ...items.map(row)));
  }

  async changeHiddenTrash(action, item) {
    const name = item.name ?? "this photo";
    if (action === "delete") {
      const ok = await confirmAction({
        title: `Delete “${name}” permanently?`,
        message: "It is deleted for good. This cannot be undone.",
        submit: "Delete permanently",
        action: async () => { await this.trashCall(action, item); return true; },
      });
      if (!ok) return;
    } else {
      try {
        await this.trashCall(action, item);
      } catch (error) {
        toast(errorText(error), { kind: "error" });
        return;
      }
    }
    this.hiddenAlbums = null;
    toast(action === "restore" ? "Photo restored to its hidden album." : "Photo deleted permanently.", { kind: "success" });
    await this.render(["hidden-trash"]);
  }

  async trashCall(action, item) {
    const { failed } = await this.call(action, { ids: [item.id] });
    if (failed.length) throw new Error(failed[0].error);
  }

  /// Album covers are photos the worker may not have listed yet.
  async coverThumbnails(covers) {
    if (!this.timeline) {
      try { this.timeline = await this.call("timeline"); } catch { return; }
    }
    this.loadThumbnails(covers);
  }

  albumMenu(anchor, album) {
    const name = album.name ?? "Encrypted album";
    openMenu(anchor, [
      { label: "Rename", icon: "pencil", run: () => this.renameAlbum(album) },
      album.hidden
        ? { label: "Show album", icon: "eye", run: () => this.setHidden(album, false) }
        : { label: "Hide album", icon: "lock", run: () => this.setHidden(album, true) },
      "-",
      { label: "Delete album", icon: "trash", danger: true, run: () => this.deleteAlbum(album) },
    ], { label: `Actions for ${name}` });
  }

  async createAlbum() {
    const id = await promptName({
      title: "New album", submit: "Create",
      action: async name => (await this.call("albumCreate", { name })).id,
    });
    if (!id) return null;
    this.albums = null;
    toast("Album created.", { kind: "success" });
    return id;
  }

  /// Creates an album and opens it, ready for photos.
  async createAndOpenAlbum() {
    const id = await this.createAlbum();
    if (id) this.app.navigate(`#/photos/albums/${encodeURIComponent(id)}`);
  }

  async renameAlbum(album) {
    const done = await promptName({
      title: "Rename album", value: album.name ?? "", submit: "Rename",
      action: async name => { await this.call("albumRename", { id: album.id, name }); return true; },
    });
    if (!done) return;
    this.albums = null;
    toast("Album renamed.", { kind: "success" });
    await this.render(location.hash.split("/").slice(2).map(decodeURIComponent));
  }

  async deleteAlbum(album) {
    const ok = await confirmAction({
      title: `Delete “${album.name ?? "this album"}”?`,
      message: album.hidden
        ? "The album goes away. Its photos go back to the timeline, unless another hidden album holds them."
        : "The album goes away. Its photos stay in your library.",
      submit: "Delete album",
      action: async () => { await this.call("albumDelete", { id: album.id }); return true; },
    });
    if (!ok) return;
    this.albums = null;
    this.hiddenAlbums = null;
    if (album.hidden) this.timeline = null;
    toast("Album deleted.", { kind: "success" });
    const section = this.inHidden ? "hidden" : "albums";
    if (this.inAlbum) this.app.navigate(`#/photos/${section}`);
    else await this.render([section]);
  }

  /// What to tell the user when hiding left `count` photos in the timeline,
  /// `shared` of them because they are shared.
  static skippedText(count, shared) {
    const photos = count === 1 ? "1 photo" : `${count} photos`;
    const why = shared === count ? " because shared photos cannot be hidden" : "";
    return `Album hidden. ${photos} stayed in the timeline${why}, and left the album.`;
  }

  /// Hides an album, or shows it again. The server moves its photos.
  async setHidden(album, hidden) {
    const name = album.name ?? "this album";
    let result = null;
    const ok = await confirmAction({
      title: hidden ? `Hide “${name}”?` : `Show “${name}”?`,
      message: hidden
        ? "The album and its photos leave the timeline, every other album and the trash, here and in other apps. Find them under Albums › Hidden."
        : "The album shows among your albums again, and its photos go back into the timeline.",
      submit: hidden ? "Hide album" : "Show album",
      action: async () => { result = await this.call("albumHide", { id: album.id, hidden }); return true; },
    });
    if (!ok) return;
    this.albums = null;
    this.hiddenAlbums = null;
    this.timeline = null;
    const left = result?.skipped ?? 0;
    if (hidden && left) toast(Photos.skippedText(left, result.shared), { kind: "info", timeout: 8000 });
    else toast(hidden ? "Album hidden." : "Album shown again.", { kind: "success" });
    if (this.inAlbum) {
      // The user just hid it; following it needs no second step.
      if (hidden) this.unlocked = true;
      this.app.navigate(`#/photos/${hidden ? "hidden" : "albums"}/${encodeURIComponent(album.id)}`);
    }
    else await this.render([this.inHidden ? "hidden" : "albums"]);
  }

  /// Hides photos by adding them to a hidden album, made first if none
  /// exists.
  async hideMenu(anchor, photos) {
    let hidden;
    try {
      hidden = this.hiddenAlbums ?? (await this.call("albums", { hidden: true })).items;
    } catch (error) {
      toast(errorText(error), { kind: "error" });
      return;
    }
    const intoNew = async () => {
      let id;
      try {
        id = (await this.call("albumCreate", { name: "Hidden" })).id;
        await this.call("albumHide", { id, hidden: true });
      } catch (error) {
        toast(errorText(error), { kind: "error" });
        return;
      }
      await this.addTo(id, "Hidden", photos, true);
    };
    if (!hidden.length) return intoNew();
    const here = this.inAlbum ? this.current.id : null;
    openMenu(anchor, [
      ...hidden.filter(album => album.id !== here).map(album => ({ label: album.name ?? "Encrypted album", icon: "lock", run: () => this.addTo(album.id, album.name, photos, true) })),
      "-",
      { label: "New hidden album", icon: "plus", run: intoNew },
    ], { label: "Hide in", align: "start" });
  }

  async addToAlbumMenu(anchor, photos) {
    // A hidden photo joins only hidden albums.
    if (this.inHidden) return this.hideMenu(anchor, photos);
    let albums;
    try {
      albums = this.albums ??= (await this.call("albums")).items;
    } catch (error) {
      toast(errorText(error), { kind: "error" });
      return;
    }
    const here = this.inAlbum ? this.current.id : null;
    openMenu(anchor, [
      ...albums.filter(album => album.id !== here).map(album => ({ label: album.name ?? "Encrypted album", icon: "image", run: () => this.addTo(album.id, album.name, photos) })),
      ...(albums.length ? ["-"] : []),
      { label: "New album…", icon: "plus", run: async () => {
        const id = await this.createAlbum();
        if (id) await this.addTo(id, null, photos);
      } },
    ], { label: "Add to album", align: "start" });
  }

  async addTo(album, name, photos, hiding = false) {
    try {
      const { failed } = await this.call("albumAdd", { id: album, photos: photos.map(item => item.id) });
      this.albums = null;
      this.hiddenAlbums = null;
      const added = photos.length - failed.length;
      if (hiding && added) this.timeline = null;
      const verb = hiding ? "hidden" : "added";
      if (failed.length && !added) toast(failed[0].error, { kind: "error" });
      else toast(`${added === 1 ? "1 photo" : `${added} photos`} ${verb}${name && !hiding ? ` to “${name}”` : ""}.${failed.length ? ` ${failed.length} could not be ${verb}.` : ""}`, { kind: "success" });
      this.selected.clear();
      if (hiding) document.querySelector("dialog.preview")?.close();
      if (this.place === `album:${album}` || !document.querySelector("dialog.preview")) await this.render(location.hash.split("/").slice(2).map(decodeURIComponent));
    } catch (error) {
      toast(errorText(error), { kind: "error" });
    }
  }

  async removeFromAlbum(photos) {
    try {
      const { failed } = await this.call("albumRemove", { id: this.current.id, photos: photos.map(item => item.id) });
      this.albums = null;
      const removed = photos.length - failed.length;
      const where = this.inHidden ? " Photos in no other hidden album are back in the timeline." : "";
      toast(`${removed === 1 ? "1 photo" : `${removed} photos`} removed from the album.${where}${failed.length ? ` ${failed.length} could not be removed.` : ""}`, { kind: failed.length ? "error" : "success" });
      this.selected.clear();
      this.timeline = null;
      await this.render([this.inHidden ? "hidden" : "albums", this.current.id]);
    } catch (error) {
      toast(errorText(error), { kind: "error" });
    }
  }

  /// Uploads photos and videos into the library. Each one's capture time
  /// is the file's modification time; a taken name gets a number.
  pickUploads() {
    const input = h("input", { type: "file", multiple: true, accept: "image/*,video/*", hidden: true });
    input.addEventListener("change", () => {
      this.upload([...input.files]);
      input.remove();
    });
    document.body.append(input);
    input.click();
  }

  upload(files) {
    if (!files.length) return;
    const taken = new Set((this.timeline?.items ?? []).map(item => item.name));
    for (const file of files) {
      let name = file.name;
      for (let n = 1; taken.has(name); n++) {
        const dot = file.name.lastIndexOf(".");
        name = dot > 0 ? `${file.name.slice(0, dot)} (${n})${file.name.slice(dot)}` : `${file.name} (${n})`;
      }
      taken.add(name);
      this.app.transfers.add({
        name, size: file.size, kind: "upload", item: { name, mime: file.type },
        run: (signal, onProgress) => this.call("upload", { file, name }, { signal, onProgress }),
        onDone: () => {
          clearTimeout(this.uploadTimer);
          this.uploadTimer = setTimeout(() => {
            if (this.app.route.name === "photos") this.refreshQuietly();
            else this.timeline = null;
          }, 600);
        },
      });
    }
    announce(files.length === 1 ? "Uploading 1 photo." : `Uploading ${files.length} photos.`);
  }

  /// Picks photos from the library to add to the open album.
  async pickPhotos() {
    let timeline;
    try {
      timeline = this.timeline ??= await this.call("timeline");
    } catch (error) {
      toast(errorText(error), { kind: "error" });
      return;
    }
    const inAlbum = new Set(this.current.items.map(item => item.id));
    const candidates = timeline.items.filter(item => !inAlbum.has(item.id));
    const chosen = new Set();
    const count = h("p", { class: "muted small", "aria-live": "polite", text: "No photos selected" });
    const grid = h("ul", { class: "photo-grid picker-grid" }, candidates.map(item => {
      const name = item.name ?? "Encrypted photo";
      const image = this.thumbs.get(item.id);
      return h("li", { class: "photo-tile", dataset: { id: item.id } },
        h("button", { type: "button", class: "photo-open", role: "checkbox", "aria-checked": "false", "aria-label": name, title: name,
          onclick: event => {
            const button = event.currentTarget;
            if (chosen.has(item.id)) chosen.delete(item.id); else chosen.add(item.id);
            button.setAttribute("aria-checked", String(chosen.has(item.id)));
            button.closest(".photo-tile").classList.toggle("selected", chosen.has(item.id));
            count.textContent = chosen.size ? `${chosen.size} selected` : "No photos selected";
            const submit = button.closest("dialog")?.querySelector("button[type=submit]");
            if (submit) submit.disabled = !chosen.size;
          } },
          image ? h("img", { src: image, alt: "", decoding: "async" }) : h("span", { class: "photo-placeholder" }, fileIcon(item, 24))));
    }));
    const album = this.current;
    const picked = await modal({
      title: `Add to “${album.title}”`, size: "wide", submit: "Add photos",
      content: candidates.length ? [count, grid] : [h("p", { text: "Every photo in your library is already in this album." })],
      action: () => candidates.filter(item => chosen.has(item.id)),
      onOpen: dialog => {
        const submit = dialog?.querySelector?.("button[type=submit]");
        if (submit && candidates.length) submit.disabled = true;
        this.loadThumbnails(candidates);
      },
    });
    if (picked?.length) await this.addTo(album.id, album.title, picked);
  }
}

function groups(items) {
  const byMonth = new Map();
  for (const item of items) {
    const key = month.format(new Date((item.captured || item.modified || 0) * 1000));
    if (!byMonth.has(key)) byMonth.set(key, []);
    byMonth.get(key).push(item);
  }
  return [...byMonth];
}

function emptyState(name, title, text, ...extra) {
  return h("div", { class: "empty-state" },
    h("div", { class: "empty-art", "aria-hidden": "true" }, icon(name, { size: 32 })),
    h("h2", { text: title }), h("p", { text }), ...extra);
}
