// Photos: the Photos library as a timeline grouped by month, with
// favourites. Photos come from the phone apps and Proton-compatible
// clients; this view reads them through the worker's Photos drive.

import { h, $, announce } from "./dom.js";
import { icon } from "./icons.js";
import { toast, errorText } from "./ui.js";
import { openPreview, fileIcon } from "./preview.js";

const month = new Intl.DateTimeFormat(undefined, { month: "long", year: "numeric" });

export class Photos {
  constructor(app) {
    this.app = app;
    this.call = (command, payload = {}, options) => app.call(command, { ...payload, space: "photos" }, options);
    this.listing = null;
    this.thumbs = new Map();
    this.onlyFavorites = false;
  }

  reset() {
    for (const url of this.thumbs.values()) URL.revokeObjectURL(url);
    this.thumbs.clear();
    this.listing = null;
  }

  async render() {
    const main = $("#main");
    document.title = `Photos · ${this.app.instanceName}`;
    const body = h("div", { class: "explorer-scroll photos-body" },
      h("div", { class: "loading-state" }, h("div", { class: "spinner" }), h("span", { text: "Loading photos…" })));
    const filter = h("div", { class: "segmented", role: "group", "aria-label": "Show" },
      this.filterButton("All photos", false), this.filterButton("Favorites", true));
    main.replaceChildren(
      h("div", { class: "view-header" },
        h("div", { class: "view-title" }, h("h1", { id: "page-title", tabIndex: -1, text: "Photos" })),
        h("div", { class: "view-tools" },
          h("button", { type: "button", class: "btn icon-only ghost", "aria-label": "Refresh", title: "Refresh", onclick: () => { this.listing = null; this.render(); } }, icon("refresh")))),
      h("div", { class: "toolbar" }, filter, h("span", { class: "spacer" }), this.count = h("span", { class: "muted small", "aria-live": "polite" })),
      body);
    try {
      this.listing ??= await this.call("timeline");
    } catch (error) {
      body.replaceChildren(emptyState("alert", "Could not load photos", errorText(error),
        h("button", { type: "button", class: "btn secondary", text: "Try again", onclick: () => this.render() })));
      return;
    }
    this.draw(body);
  }

  filterButton(label, favorites) {
    return h("button", { type: "button", "aria-pressed": String(this.onlyFavorites === favorites), text: label,
      onclick: () => { this.onlyFavorites = favorites; this.render(); } });
  }

  get items() {
    const items = this.listing?.items ?? [];
    return this.onlyFavorites ? items.filter(item => item.favorite) : items;
  }

  draw(body) {
    const items = this.items;
    this.count.textContent = items.length === 1 ? "1 photo" : `${items.length} photos`;
    if (!items.length) {
      body.replaceChildren(this.onlyFavorites
        ? emptyState("star", "No favorites yet", "Open a photo and mark it as a favorite to find it here.")
        : emptyState("image", "No photos yet", "Photos backed up from the Proton Photos apps and compatible clients show up here, newest first."));
      return;
    }
    const groups = new Map();
    for (const item of items) {
      const key = month.format(new Date((item.captured || item.modified || 0) * 1000));
      if (!groups.has(key)) groups.set(key, []);
      groups.get(key).push(item);
    }
    body.replaceChildren(...[...groups].map(([label, photos]) => h("section", { class: "photo-group", "aria-label": label },
      h("h2", { class: "section-label", text: label }),
      h("ul", { class: "photo-grid" }, photos.map(item => this.tile(item, items))))));
    this.loadThumbnails(items);
  }

  tile(item, items) {
    const name = item.name ?? "Encrypted photo";
    const image = this.thumbs.get(item.id);
    const tile = h("li", { class: "photo-tile", dataset: { id: item.id } },
      h("button", { type: "button", class: "photo-open", "aria-label": `Open ${name}`, title: name, onclick: () => this.open(item, items) },
        image ? h("img", { src: image, alt: "", loading: "lazy", decoding: "async" }) : h("span", { class: "photo-placeholder" }, fileIcon(item, 28))),
      h("button", { type: "button", class: `photo-favorite${item.favorite ? " on" : ""}`, "aria-pressed": String(Boolean(item.favorite)),
        "aria-label": item.favorite ? `Remove ${name} from favorites` : `Add ${name} to favorites`,
        onclick: () => this.toggleFavorite(item) }, icon("star", { size: 16 })));
    return tile;
  }

  async loadThumbnails(items) {
    const wanted = items.filter(item => item.thumbnail && !this.thumbs.has(item.id));
    for (let start = 0; start < wanted.length; start += 30) {
      const batch = wanted.slice(start, start + 30).map(item => item.id);
      try {
        for (const [id, bytes] of await this.call("thumbnails", { ids: batch })) {
          const url = URL.createObjectURL(new Blob([bytes], { type: "image/jpeg" }));
          this.thumbs.set(id, url);
          const slot = document.querySelector(`.photo-tile[data-id="${CSS.escape(id)}"] .photo-open`);
          if (slot) slot.replaceChildren(h("img", { src: url, alt: "", decoding: "async" }));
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
        h("button", { type: "button", class: `btn secondary${target.favorite ? " active" : ""}`, "aria-pressed": String(Boolean(target.favorite)),
          onclick: async event => {
            await this.toggleFavorite(target);
            event.currentTarget.setAttribute("aria-pressed", String(Boolean(target.favorite)));
            event.currentTarget.querySelector("span").textContent = target.favorite ? "Favorite" : "Add to favorites";
          } }, icon("star"), h("span", { text: target.favorite ? "Favorite" : "Add to favorites" })),
      ],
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
    item.favorite = favorite;
    announce(favorite ? "Added to favorites." : "Removed from favorites.");
    const button = document.querySelector(`.photo-tile[data-id="${CSS.escape(item.id)}"] .photo-favorite`);
    if (button) {
      button.classList.toggle("on", favorite);
      button.setAttribute("aria-pressed", String(favorite));
      const name = item.name ?? "Encrypted photo";
      button.setAttribute("aria-label", favorite ? `Remove ${name} from favorites` : `Add ${name} to favorites`);
    }
    if (this.onlyFavorites && !favorite) this.draw($(".photos-body"));
  }
}

function emptyState(name, title, text, ...extra) {
  return h("div", { class: "empty-state" },
    h("div", { class: "empty-art", "aria-hidden": "true" }, icon(name, { size: 32 })),
    h("h2", { text: title }), h("p", { text }), ...extra);
}
