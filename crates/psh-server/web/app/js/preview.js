// File previews: images, text, PDF (through PDF.js), audio and video.
// Audio and video play through range requests (media.js and sw.js) where a
// service worker runs; otherwise WebM and fragmented MP4 play while they
// download, and other files after it.

import { h, trapFocus, announce } from "./dom.js";
import { icon } from "./icons.js";
import { kindOf, previewType, bytes } from "./format.js";
import { previewersFor, chooseOpenWith, framePlugin } from "./plugins.js";
import { save, chooseDestination } from "./worker-client.js";
import { confirmAction } from "./ui.js";
import { openRangeMedia } from "./media.js";

export function fileIcon(item, size = 20) {
  const kind = kindOf(item);
  const node = h("span", { class: `file-icon kind-${kind}` });
  node.append(icon(kind === "folder" ? "folder" : kind, { size }));
  return node;
}

function waitFor(target, event, signal, start) {
  return new Promise((resolve, reject) => {
    signal.throwIfAborted();
    const listeners = new AbortController();
    function finish(error) {
      listeners.abort();
      if (error) reject(error);
      else resolve();
    }
    const options = { signal: listeners.signal };
    target.addEventListener(event, () => finish(), options);
    target.addEventListener("error", () => finish(new Error("Unsupported media format")), options);
    signal.addEventListener("abort", () => finish(signal.reason), options);
    try { start?.(); } catch (error) { finish(error); }
  });
}

// Track declarations are in the initialization segment. Include only codecs
// present in this file: some decoders wait for every declared track.
function mediaCodec(type, chunk) {
  const header = new TextDecoder("latin1").decode(chunk.subarray(0, 256 * 1024));
  const codecs = [];
  if (type.endsWith("webm")) {
    for (const [marker, codec] of [["V_VP9", "vp9"], ["V_VP8", "vp8"], ["A_OPUS", "opus"], ["A_VORBIS", "vorbis"]]) {
      if (header.includes(marker)) codecs.push(codec);
    }
  } else {
    const avc = header.indexOf("avcC");
    if (avc >= 0 && avc + 8 <= chunk.length) {
      const profile = Array.from(chunk.subarray(avc + 5, avc + 8), byte => byte.toString(16).padStart(2, "0")).join("");
      codecs.push(`avc1.${profile}`);
    }
    if (header.includes("mp4a")) codecs.push("mp4a.40.2");
    if (!header.includes("mvex")) return null;
  }
  const value = `${type}; codecs="${codecs.join(",")}"`;
  return codecs.length && MediaSource.isTypeSupported(value) ? value : null;
}

// Keep one append in flight. Backpressure reaches the worker through the
// transferred writable, including while the viewer pauses playback.
async function playStream(call, item, media, type, signal, channel, onProgress) {
  const source = new MediaSource();
  const url = URL.createObjectURL(source);
  let incompatible = false;
  function keepSeekBuffered() {
    const ranges = media.buffered;
    if (!ranges.length) return;
    for (let i = 0; i < ranges.length; i++) {
      if (media.currentTime < ranges.start(i)) {
        media.currentTime = ranges.start(i);
        return;
      }
      if (media.currentTime <= ranges.end(i)) return;
    }
    const last = ranges.length - 1;
    media.currentTime = Math.max(ranges.start(last), ranges.end(last) - 0.05);
  }
  media.addEventListener("seeking", keepSeekBuffered, { signal });
  let playingStream = false;
  try {
    await waitFor(source, "sourceopen", signal, () => { media.src = url; });
    let buffer;
    // A transferred stream can acknowledge close before its underlying
    // sink finishes the last asynchronous append.
    let finish;
    const drained = new Promise(resolve => { finish = resolve; });
    const stream = new WritableStream({
      close() { finish(true); },
      abort() { finish(false); },
      async write(chunk) {
        try {
          if (!buffer) {
            const codec = mediaCodec(type, chunk);
            if (!codec) throw new Error("Unsupported media format");
            buffer = source.addSourceBuffer(codec);
          }
          while (buffer.buffered.length && buffer.buffered.end(buffer.buffered.length - 1) > media.currentTime + 45) {
            await waitFor(media, "timeupdate", signal);
          }
          if (buffer.buffered.length && buffer.buffered.start(0) < media.currentTime - 30) {
            await waitFor(buffer, "updateend", signal, () => buffer.remove(0, media.currentTime - 15));
          }
          await waitFor(buffer, "updateend", signal, () => buffer.appendBuffer(chunk));
        } catch (error) {
          incompatible = !signal.aborted;
          finish(false);
          throw error;
        }
      },
    });
    try {
      await call("stream", { id: item.id, stream, lifetime: channel.port2 },
        { transfer: [stream, channel.port2], onProgress });
    } catch (error) {
      if (!incompatible && error?.name !== "DataCloneError" &&
          !String(error).includes("Full download required")) throw error;
      return false;
    }
    if (!await drained || !buffer?.buffered.length || media.error) return false;
    source.endOfStream();
    playingStream = true;
    return true;
  } finally {
    if (!playingStream) media.removeEventListener("seeking", keepSeekBuffered);
    URL.revokeObjectURL(url);
  }
}

async function readPdf(blob, content, status, signal) {
  const pdfjs = await import("/web/pdfjs/build/pdf.min.mjs");
  pdfjs.GlobalWorkerOptions.workerSrc = "/web/pdfjs/build/pdf.worker.min.mjs";
  const data = await blob.arrayBuffer();
  signal.throwIfAborted();
  const task = pdfjs.getDocument({ data, isEvalSupported: false, disableFontFace: true,
    cMapUrl: "/web/pdfjs/cmaps/", cMapPacked: true, standardFontDataUrl: "/web/pdfjs/standard_fonts/",
    wasmUrl: "/web/pdfjs/wasm/" });
  signal.addEventListener("abort", () => { task.destroy().catch(() => {}); }, { once: true });
  const pdf = await task.promise;
  signal.throwIfAborted();
  const label = h("span", { class: "pdf-page", "aria-live": "polite" });
  const canvas = h("canvas");
  const sheet = h("div", { class: "pdf-sheet" }, canvas);
  const zoom = h("select", { class: "select", "aria-label": "Page zoom", onchange: () => draw() },
    [["1", "Fit width"], ["1.5", "150%"], ["2", "200%"], ["3", "300%"]].map(([value, name]) => new Option(name, value)));
  const pageText = h("pre", { class: "pdf-text", hidden: true });
  let pageNumber = 1;
  let textMode = false;
  const previous = h("button", { type: "button", class: "btn secondary icon-only", "aria-label": "Previous page", onclick: () => { pageNumber--; draw(); } }, icon("chevron-left"));
  const next = h("button", { type: "button", class: "btn secondary icon-only", "aria-label": "Next page", onclick: () => { pageNumber++; draw(); } }, icon("chevron-right"));
  const toggle = h("button", { type: "button", class: "btn secondary", text: "Read text", onclick: () => { textMode = !textMode; draw(); } });
  content.append(h("div", { class: "pdf-controls" }, previous, label, next, zoom, toggle), sheet, pageText);
  async function draw() {
    previous.disabled = next.disabled = toggle.disabled = zoom.disabled = true;
    try {
      const page = await pdf.getPage(pageNumber);
      signal.throwIfAborted();
      label.textContent = `Page ${pageNumber} of ${pdf.numPages}`;
      toggle.textContent = textMode ? "Show page" : "Read text";
      sheet.hidden = textMode;
      zoom.hidden = textMode;
      pageText.hidden = !textMode;
      if (textMode) {
        const text = await page.getTextContent();
        pageText.textContent = text.items.map(item => (item.str ?? "") + (item.hasEOL ? "\n" : " ")).join("") || "This page contains no selectable text.";
      } else {
        const unit = page.getViewport({ scale: 1 });
        const factor = Number(zoom.value);
        const cssWidth = Math.min(sheet.clientWidth, 900) * factor;
        canvas.style.width = `min(${100 * factor}%, ${900 * factor}px)`;
        const scale = Math.min(2 * cssWidth / unit.width, 4800 / Math.max(unit.width, unit.height));
        const viewport = page.getViewport({ scale });
        canvas.width = Math.max(1, Math.ceil(viewport.width));
        canvas.height = Math.max(1, Math.ceil(viewport.height));
        canvas.setAttribute("aria-label", label.textContent);
        await page.render({ canvas, viewport }).promise;
      }
      page.cleanup();
    } catch {
      if (!signal.aborted) status.textContent = "Could not render this page. Use Download to open the original.";
    } finally {
      previous.disabled = pageNumber === 1;
      next.disabled = pageNumber === pdf.numPages;
      toggle.disabled = zoom.disabled = false;
    }
  }
  await draw();
}

/// Opens the preview for `item`. `items` are its previewable neighbours,
/// reachable with the arrow buttons and keys. `actions` adds buttons such
/// as Share to the header, given the shown item. `saveFile(item, file)`,
/// where the user may change files, saves a plugin's edit as a new version.
export function openPreview(call, item, { items = [item], actions, saveFile } = {}) {
  let index = Math.max(0, items.findIndex(candidate => candidate.id === item.id));
  const opener = document.activeElement;
  const title = h("h2", { class: "preview-title" });
  const meta = h("span", { class: "preview-meta" });
  const extra = h("div", { class: "preview-actions" });
  const saveButton = h("button", { type: "button", class: "btn primary", "aria-label": "Save", hidden: true }, icon("check"), h("span", { text: "Save" }));
  const download = h("button", { type: "button", class: "btn secondary", "aria-label": "Download" }, icon("download"), h("span", { text: "Download" }));
  const close = h("button", { type: "button", class: "btn icon-only ghost", "aria-label": "Close preview" }, icon("x"));
  const previous = h("button", { type: "button", class: "btn icon-only preview-nav prev", "aria-label": "Previous file" }, icon("chevron-left", { size: 22 }));
  const next = h("button", { type: "button", class: "btn icon-only preview-nav next", "aria-label": "Next file" }, icon("chevron-right", { size: 22 }));
  const progress = h("div", { class: "progress indeterminate" }, h("span"));
  const status = h("p", { class: "preview-status", role: "status" });
  const content = h("div", { class: "preview-stage" });
  const iconSlot = h("span");
  const dialog = h("dialog", { class: "preview", "aria-label": "Preview" },
    h("header", { class: "preview-header" }, iconSlot, h("div", { class: "preview-heading" }, title, meta), extra, saveButton, download, close),
    progress,
    h("div", { class: "preview-body" }, previous, h("div", { class: "preview-scroll" }, status, content), next));
  document.body.append(dialog);
  dialog.showModal();
  trapFocus(dialog);
  close.focus();

  let session;
  // The plugin page showing the current file, while it can save.
  let editor = null;
  /// True when nothing unsaved would be lost, after asking if needed.
  async function mayLeave() {
    if (!editor?.dirty) return true;
    return Boolean(await confirmAction({ title: "Discard changes?", message: `Your changes to “${title.textContent}” are not saved.`, submit: "Discard" }));
  }
  async function show(target) {
    session?.stop();
    editor = null;
    saveButton.hidden = true;
    const controller = new AbortController();
    const { signal } = controller;
    let channel = new MessageChannel();
    let url;
    let media;
    let rangedMedia = null;
    session = {
      stop() {
        controller.abort("Closed.");
        rangedMedia?.close();
        channel.port1.postMessage("cancel");
        channel.port1.close();
        if (media) {
          media.onerror = null;
          media.pause();
          media.removeAttribute("src");
          media.load();
        }
        if (url) URL.revokeObjectURL(url);
        content.replaceChildren();
      },
    };
    title.textContent = target.name;
    dialog.setAttribute("aria-label", `Preview of ${target.name}`);
    meta.textContent = items.length > 1 ? `${index + 1} of ${items.length}` : "";
    iconSlot.replaceChildren(fileIcon(target));
    previous.hidden = next.hidden = items.length < 2;
    previous.disabled = index === 0;
    next.disabled = index === items.length - 1;
    extra.replaceChildren(...(actions?.(target) ?? []));
    status.textContent = "";
    progress.hidden = false;
    progress.classList.add("indeterminate");
    const setProgress = value => {
      progress.classList.remove("indeterminate");
      progress.firstElementChild.style.width = `${Math.round(value * 100)}%`;
    };
    download.onclick = () => {
      const destination = chooseDestination(target.name);
      save(call, "download", { id: target.id }, destination).catch(error => { status.textContent = String(error); });
    };
    const type = previewType(target.name);
    try {
      const candidates = await previewersFor(target, target.mime || type);
      const plugin = candidates[0] ?? null;
      signal.throwIfAborted();
      // More than one way to show the file: let the user pick, and keep the
      // pick for files with the same extension.
      if (candidates.filter(Boolean).length > 1 || (candidates.length && candidates[0] === null)) {
        const options = [...candidates.filter(Boolean), null];
        const select = h("select", { class: "open-with", "aria-label": "Open with" },
          options.map(option => h("option", { value: option?.id ?? "", text: option?.name ?? "Built-in preview",
            selected: (option?.id ?? "") === (plugin?.id ?? "") })));
        select.onchange = () => { chooseOpenWith(target, target.mime || type, select.value); show(target); };
        extra.append(select);
      }
      if (plugin) {
        const { blob } = await call("download", { id: target.id, lifetime: channel.port2 },
          { transfer: [channel.port2], onProgress: setProgress });
        signal.throwIfAborted();
        meta.textContent = [meta.textContent, `Shown by ${plugin.name}`].filter(Boolean).join(" · ");
        const editable = Boolean(plugin.edits && saveFile);
        const handle = await framePlugin(plugin, { name: target.name, type: target.mime || type || "" }, blob, content, signal, {
          editable,
          save: async bytes => {
            await saveFile(target, new File([bytes], target.name, { type: target.mime || type || "" }));
            announce(`Saved a new version of ${target.name}.`);
          },
          onDirty: dirty => { saveButton.disabled = !dirty; },
          onSaving: saving => {
            saveButton.disabled = saving || !handle?.dirty;
            saveButton.lastElementChild.textContent = saving ? "Saving…" : "Save";
          },
        });
        if (editable && !signal.aborted) {
          editor = handle;
          saveButton.hidden = false;
          saveButton.disabled = !handle.dirty;
          saveButton.onclick = () => handle.requestSave();
        }
        return;
      }
      if (!type) {
        content.append(h("div", { class: "preview-empty" }, fileIcon(target, 48),
          h("p", { text: "No preview for this kind of file." }),
          h("p", { class: "muted", text: target.size ? bytes(target.size) : "" })));
        return;
      }
      const kind = type.split("/")[0];
      media = ["audio", "video"].includes(kind) && h(kind, { controls: true, preload: "auto" });
      if (media) {
        media.onerror = () => { status.textContent = "Playback unavailable. Use Download to open this file."; };
        content.append(media);
      }
      let streamed = false;
      if (media) {
        // Range requests through the service worker: plays any layout,
        // seeks without reading what lies before.
        const ranged = await openRangeMedia(call, { id: target.id }, type, setProgress).catch(() => null);
        signal.throwIfAborted();
        if (ranged) {
          rangedMedia = ranged;
          const playable = await new Promise(resolve => {
            media.addEventListener("loadedmetadata", () => resolve(true), { once: true, signal });
            media.addEventListener("error", () => resolve(false), { once: true, signal });
            media.src = ranged.url;
          });
          signal.throwIfAborted();
          if (playable) streamed = true;
          else {
            const failure = ranged.failure;
            ranged.close();
            rangedMedia = null;
            if (failure) throw failure;
            media.removeAttribute("src");
            media.load();
            status.textContent = "";
          }
        }
      }
      const progressive = !streamed && media && window.MediaSource && /\/(mp4|webm)$/.test(type);
      if (progressive) {
        streamed = await playStream(call, target, media, type, signal, channel, setProgress);
        signal.throwIfAborted();
        if (!streamed) {
          channel.port1.close();
          channel = new MessageChannel();
          media.removeAttribute("src");
          media.load();
          status.textContent = "";
        }
      }
      if (!streamed) {
        const { blob } = await call("download", { id: target.id, lifetime: channel.port2 },
          { transfer: [channel.port2], onProgress: setProgress });
        signal.throwIfAborted();
        url = URL.createObjectURL(blob.slice(0, blob.size, type));
        if (kind === "text") {
          const limit = 1024 * 1024;
          content.append(h("pre", { class: "preview-text", text: await blob.slice(0, limit).text() }));
          if (blob.size > limit) status.textContent = "Showing the first 1 MiB.";
        } else if (type === "application/pdf") {
          await readPdf(blob, content, status, signal);
        } else if (media) {
          media.src = url;
        } else {
          content.append(h("img", { src: url, alt: target.name, class: "preview-image" }));
        }
      }
    } catch (error) {
      if (!signal.aborted) {
        content.replaceChildren();
        status.textContent = String(error);
      }
    } finally {
      if (!signal.aborted) progress.hidden = true;
    }
  }
  const step = async delta => {
    const target = index + delta;
    if (target < 0 || target >= items.length || !await mayLeave()) return;
    index = target;
    show(items[index]);
  };
  previous.onclick = () => step(-1);
  next.onclick = () => step(1);
  close.onclick = async () => { if (await mayLeave()) dialog.close(); };
  dialog.addEventListener("cancel", async event => {
    if (!editor?.dirty) return;
    event.preventDefault();
    if (await mayLeave()) dialog.close();
  });
  // A horizontal swipe moves through the files on touch screens, where the
  // arrow buttons are hidden. Zoomed pages and media scrubbing stay alone.
  let swipe = null;
  const body = dialog.querySelector(".preview-body");
  body.addEventListener("touchstart", event => {
    const touch = event.touches[0];
    swipe = event.touches.length === 1 && !event.target.closest("video, audio, input, .pdf-sheet") && (visualViewport?.scale ?? 1) <= 1
      ? { x: touch.clientX, y: touch.clientY } : null;
  }, { passive: true });
  body.addEventListener("touchend", event => {
    if (!swipe) return;
    const touch = event.changedTouches[0];
    const dx = touch.clientX - swipe.x;
    const dy = touch.clientY - swipe.y;
    swipe = null;
    if (Math.abs(dx) > 60 && Math.abs(dx) > 2 * Math.abs(dy)) step(dx < 0 ? 1 : -1);
  }, { passive: true });
  dialog.addEventListener("keydown", event => {
    if (event.target.closest("input, select, textarea, video, audio")) return;
    if (event.key === "ArrowLeft") { step(-1); event.preventDefault(); }
    if (event.key === "ArrowRight") { step(1); event.preventDefault(); }
  });
  dialog.addEventListener("close", () => {
    session?.stop();
    dialog.remove();
    requestAnimationFrame(() => opener?.isConnected && opener.focus?.());
  }, { once: true });
  show(items[index]);
}
