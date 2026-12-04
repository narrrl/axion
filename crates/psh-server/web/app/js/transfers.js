// The transfer panel: queued uploads and downloads with progress, cancel
// and retry. Transfers run one at a time; the worker fits other commands
// in between their blocks.

import { h } from "./dom.js";
import { icon } from "./icons.js";
import { bytes, plural } from "./format.js";
import { fileIcon } from "./preview.js";

let nextId = 0;

export class Transfers {
  constructor({ onSettled } = {}) {
    this.jobs = [];
    this.onSettled = onSettled;
    this.collapsed = false;
    this.running = false;
    this.list = h("ul", { class: "transfers-list" });
    this.summary = h("span", { class: "transfers-summary" });
    this.bar = h("div", { class: "progress" }, h("span"));
    this.toggle = h("button", { type: "button", class: "btn icon-only ghost", "aria-label": "Collapse transfers",
      onclick: () => { this.collapsed = !this.collapsed; this.render(); } }, icon("chevron-down"));
    this.closer = h("button", { type: "button", class: "btn icon-only ghost", "aria-label": "Close transfers",
      onclick: () => this.clear() }, icon("x"));
    this.panel = h("section", { class: "transfers", "aria-label": "Transfers", hidden: true },
      h("header", { class: "transfers-header" }, this.summary, this.toggle, this.closer),
      this.bar, this.list);
    document.body.append(this.panel);
    addEventListener("beforeunload", event => {
      if (this.active) event.preventDefault();
    });
  }

  get active() {
    return this.jobs.some(job => job.state === "queued" || job.state === "running");
  }

  /// Queues a transfer. `run(signal, onProgress)` does the work.
  add({ name, size, kind, item, run, onDone }) {
    clearTimeout(this.hideTimer);
    const job = { id: ++nextId, name, size, kind, item, run, onDone, state: "queued", progress: 0 };
    this.jobs.push(job);
    this.collapsed = false;
    this.render();
    this.pump();
    return job;
  }

  async pump() {
    if (this.running) return;
    this.running = true;
    try {
      for (let job; (job = this.jobs.find(candidate => candidate.state === "queued"));) {
        job.state = "running";
        job.controller = new AbortController();
        this.update(job);
        try {
          job.result = await job.run(job.controller.signal, value => {
            job.progress = value;
            this.renderJob(job);
            this.renderSummary();
          });
          // A download whose save dialog was dismissed returns null.
          job.state = job.kind !== "upload" && job.result === null ? "cancelled" : "done";
          job.progress = 1;
          job.onDone?.(job.result);
        } catch (error) {
          job.state = job.controller.signal.aborted ? "cancelled" : "failed";
          job.error = typeof error === "string" ? error : error?.message ?? String(error);
        }
        this.update(job);
      }
    } finally {
      this.running = false;
      this.onSettled?.(this.jobs);
    }
    // Tidy away a panel of finished transfers; failures stay for a retry.
    clearTimeout(this.hideTimer);
    if (this.jobs.every(job => job.state === "done")) {
      this.hideTimer = setTimeout(() => { if (!this.active) this.clear(); }, 5000);
    }
  }

  cancel(job) {
    if (job.state === "queued") job.state = "cancelled";
    else job.controller?.abort("Cancelled.");
    if (job.state === "cancelled") this.update(job);
  }

  cancelAll() {
    for (const job of this.jobs) if (job.state === "queued" || job.state === "running") this.cancel(job);
  }

  retry(job) {
    job.state = "queued";
    job.progress = 0;
    job.error = undefined;
    this.render();
    this.pump();
  }

  clear() {
    if (this.active) {
      this.cancelAll();
      return;
    }
    this.jobs = [];
    this.render();
  }

  renderSummary() {
    const active = this.jobs.filter(job => job.state === "queued" || job.state === "running");
    const failed = this.jobs.filter(job => job.state === "failed").length;
    const uploads = this.jobs.some(job => job.kind === "upload");
    const downloads = this.jobs.some(job => job.kind !== "upload");
    const verb = uploads && downloads ? "Transferring" : uploads ? "Uploading" : "Downloading";
    if (active.length) {
      this.summary.textContent = `${verb} ${plural(active.length, "item")}`;
    } else {
      const done = this.jobs.filter(job => job.state === "done").length;
      const cancelled = this.jobs.filter(job => job.state === "cancelled").length;
      this.summary.textContent = failed ? `${plural(failed, "transfer")} failed`
        : done ? `${plural(done, "transfer")} complete${cancelled ? `, ${cancelled} cancelled` : ""}`
          : cancelled === 1 ? "Transfer cancelled" : `${plural(cancelled, "transfer")} cancelled`;
    }
    // Weight by size where known, so one big file is not a sliver.
    const weight = job => Math.max(job.size ?? 0, 256 * 1024);
    const counted = this.jobs.filter(job => job.state !== "cancelled");
    const total = counted.reduce((sum, job) => sum + weight(job), 0) || 1;
    const done = counted.reduce((sum, job) => sum + weight(job) * (job.state === "done" ? 1 : job.progress), 0);
    this.bar.hidden = !active.length;
    this.bar.firstElementChild.style.width = `${Math.round(100 * done / total)}%`;
    this.closer.setAttribute("aria-label", active.length ? "Cancel all transfers" : "Close transfers");
    this.closer.title = active.length ? "Cancel all" : "Close";
  }

  renderJob(job) {
    const row = job.row;
    if (!row) return;
    const status = row.querySelector(".transfer-status");
    const bar = row.querySelector(".progress span");
    if (bar) bar.style.width = `${Math.round(job.progress * 100)}%`;
    if (status && job.state === "running") {
      status.textContent = job.size ? `${bytes(job.size * job.progress)} of ${bytes(job.size)}` : `${Math.round(job.progress * 100)}%`;
    }
  }

  /// Redraws one job's row and the summary, not the whole list: a folder
  /// of hundreds of files would otherwise rebuild every row per file.
  update(job) {
    if (!job.row?.isConnected || this.frame) return this.render();
    const row = this.row(job);
    job.row.replaceWith(row);
    job.row = row;
    this.renderJob(job);
    this.renderSummary();
  }

  /// Redraws the panel on the next frame, once however many jobs changed.
  render() {
    if (this.frame) return;
    this.frame = requestAnimationFrame(() => {
      this.frame = 0;
      this.renderNow();
    });
  }

  row(job) {
    const text = {
      queued: "Waiting", running: "", done: job.kind === "upload" ? "Uploaded" : "Saved",
      failed: job.error ?? "Failed", cancelled: "Cancelled",
    }[job.state];
    const action = job.state === "queued" || job.state === "running"
      ? h("button", { type: "button", class: "btn icon-only ghost", "aria-label": `Cancel ${job.name}`, onclick: () => this.cancel(job) }, icon("x", { size: 16 }))
      : job.state === "failed" || job.state === "cancelled"
        ? h("button", { type: "button", class: "btn icon-only ghost", "aria-label": `Retry ${job.name}`, onclick: () => this.retry(job) }, icon("refresh", { size: 16 }))
        : h("span", { class: "transfer-done" }, icon("check", { size: 16 }));
    return h("li", { class: `transfer ${job.state}` },
      fileIcon(job.item ?? { name: job.name }, 18),
      h("div", { class: "transfer-main" },
        h("span", { class: "transfer-name", text: job.name, title: job.name }),
        job.state === "running" ? h("div", { class: "progress thin" }, h("span")) : null,
        h("span", { class: `transfer-status${job.state === "failed" ? " error" : ""}`, text })),
      action);
  }

  renderNow() {
    this.panel.hidden = !this.jobs.length;
    this.panel.classList.toggle("collapsed", this.collapsed);
    this.toggle.setAttribute("aria-label", this.collapsed ? "Expand transfers" : "Collapse transfers");
    this.toggle.replaceChildren(icon(this.collapsed ? "chevron-up" : "chevron-down"));
    this.renderSummary();
    this.list.replaceChildren(...this.jobs.map(job => {
      job.row = this.row(job);
      this.renderJob(job);
      return job.row;
    }));
  }
}
