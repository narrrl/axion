// The page side of the encrypted client: it starts the worker, sends it
// one command at a time, and saves downloads. Shared by the Drive app and
// the public link page.

export function startWorker({ onProgress, onFatal }) {
  const worker = new Worker("/web/worker.js", { type: "module" });
  let pending;
  let sequence = 0;
  const ready = new Promise((resolve, reject) => {
    const fail = message => {
      reject(message);
      pending?.reject(message);
      pending = undefined;
      onFatal?.(message);
    };
    worker.onmessage = ({ data }) => {
      if (data.fatal) return fail(data.fatal);
      if (data.ready) return resolve();
      if (typeof data.progress === "number") {
        onProgress?.(data.progress);
      } else if (pending?.id === data.id) {
        const { resolve, reject } = pending;
        pending = undefined;
        if (data.error) reject(data.error);
        else resolve(data.value);
      }
    };
    worker.onerror = () => fail("The browser client could not load. Reload this page and try again.");
  });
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
  return { ready, call, terminate: () => worker.terminate() };
}

export const modulusKey = window.isSecureContext
  ? fetch("/web/modulus.asc").then(response => response.ok ? response.text() : null).catch(() => null)
  : Promise.resolve(null);

// Where the user wants the file, asked while the click still counts as a
// user gesture. Browsers without a save dialog get null and save through
// the worker's temporary file instead.
export function chooseDestination(name) {
  if (!window.showSaveFilePicker || !window.isSecureContext) return Promise.resolve(null);
  return showSaveFilePicker({ suggestedName: name })
    .then(handle => handle.createWritable())
    .catch(error => error?.name === "AbortError" ? "cancelled" : null);
}

// Download `item` into `destination` (from chooseDestination). Returns the
// saved file's name, or null when the user cancelled.
export async function download(call, item, destination) {
  const stream = await destination;
  if (stream === "cancelled") return null;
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
  if (result.saved) return result.name;
  const { name, blob } = result;
  const url = URL.createObjectURL(blob);
  const link = document.createElement("a");
  link.href = url;
  link.download = name;
  document.body.append(link);
  link.click();
  link.remove();
  setTimeout(() => URL.revokeObjectURL(url), 60_000);
  return name;
}

const previewTypes = {
  png: "image/png", jpg: "image/jpeg", jpeg: "image/jpeg", gif: "image/gif",
  webp: "image/webp", avif: "image/avif", txt: "text/plain", md: "text/plain",
  json: "text/plain", csv: "text/plain", log: "text/plain", pdf: "application/pdf",
  mp3: "audio/mpeg", wav: "audio/wav", ogg: "audio/ogg", m4a: "audio/mp4",
  mp4: "video/mp4", webm: "video/webm", weba: "audio/webm", mov: "video/quicktime",
};

export function previewType(name) {
  const extension = name.match(/\.([a-z0-9]+)$/i)?.[1]?.toLowerCase();
  return Object.hasOwn(previewTypes, extension) ? previewTypes[extension] : null;
}

export function previewProgress(value) {
  const progress = document.querySelector(".file-preview progress");
  if (progress) progress.value = value;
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
async function playStream(call, item, media, type, signal, channel) {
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
      await call("stream", { id: item.id, stream, lifetime: channel.port2 }, [stream, channel.port2]);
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

const fileMarks = {
  image: ["Image", "▧"], audio: ["Audio", "♫"], video: ["Video", "▶"],
  pdf: ["PDF", "PDF"], text: ["Text", "≡"], archive: ["Archive", "ZIP"],
  sheet: ["Spreadsheet", "▦"], document: ["Document", "¶"], file: ["File", "◇"],
};

export function fileIcon(name) {
  const extension = name?.split(".").pop()?.toLowerCase();
  const mime = previewType(name || "");
  let kind = mime?.split("/")[0] || "file";
  if (mime === "application/pdf") kind = "pdf";
  if (["zip", "7z", "gz", "tar", "rar"].includes(extension)) kind = "archive";
  if (["xls", "xlsx", "ods", "csv"].includes(extension)) kind = "sheet";
  if (["doc", "docx", "odt", "rtf"].includes(extension)) kind = "document";
  const icon = document.createElement("span");
  icon.className = `file-mark mark-${kind}`;
  icon.title = fileMarks[kind][0];
  icon.textContent = fileMarks[kind][1];
  icon.setAttribute("aria-hidden", "true");
  return icon;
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
  const toolbar = document.createElement("div");
  toolbar.className = "pdf-controls";
  const label = document.createElement("span");
  label.setAttribute("aria-live", "polite");
  const canvas = document.createElement("canvas");
  const sheet = document.createElement("div");
  sheet.className = "pdf-sheet";
  sheet.append(canvas);
  const zoom = document.createElement("select");
  zoom.setAttribute("aria-label", "Page zoom");
  for (const [value, name] of [["1", "Fit width"], ["1.5", "150%"], ["2", "200%"], ["3", "300%"]]) {
    zoom.add(new Option(name, value));
  }
  zoom.onchange = () => draw();
  const pageText = document.createElement("pre");
  pageText.hidden = true;
  let pageNumber = 1;
  let textMode = false;
  function control(label, action) {
    const button = document.createElement("button");
    button.textContent = label;
    button.onclick = action;
    return button;
  }
  const previous = control("Previous", () => { pageNumber--; draw(); });
  const next = control("Next", () => { pageNumber++; draw(); });
  const toggle = control("Read text", () => { textMode = !textMode; draw(); });
  toolbar.append(previous, label, next, zoom, toggle);
  content.append(toolbar, sheet, pageText);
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
        const cssWidth = Math.min(sheet.clientWidth, 840) * factor;
        canvas.style.width = `min(${100 * factor}%, ${840 * factor}px)`;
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

export async function previewFile(call, item, type, opener) {
  const dialog = document.createElement("dialog");
  dialog.className = "file-preview";
  dialog.setAttribute("aria-label", item.name);
  const title = document.createElement("h2");
  title.textContent = item.name;
  const close = document.createElement("button");
  close.textContent = "Close";
  const progress = document.createElement("progress");
  progress.max = 1;
  progress.setAttribute("aria-label", "Opening preview");
  const status = document.createElement("p");
  status.setAttribute("role", "status");
  const content = document.createElement("div");
  const controller = new AbortController();
  const { signal } = controller;
  let channel = new MessageChannel();
  let url;
  let media;
  function clearContent() {
    if (media) {
      media.onerror = null;
      media.pause();
      media.removeAttribute("src");
      media.load();
    }
    content.replaceChildren();
  }
  const header = document.createElement("header");
  header.className = "preview-header";
  header.append(fileIcon(item.name), title, close);
  content.className = "preview-stage";
  dialog.append(header, progress, status, content);
  document.body.append(dialog);
  dialog.showModal();
  close.focus();
  close.onclick = () => dialog.close();
  const closed = new Promise(resolve => dialog.addEventListener("close", () => {
    controller.abort();
    channel.port1.postMessage("cancel");
    channel.port1.close();
    clearContent();
    if (url) URL.revokeObjectURL(url);
    dialog.remove();
    resolve();
  }, { once: true }));
  try {
    const kind = type.split("/")[0];
    media = ["audio", "video"].includes(kind) && document.createElement(kind);
    if (media) {
      media.controls = true;
      media.preload = "auto";
      media.onerror = () => { status.textContent = "Playback unavailable. Use Download to open this file."; };
      content.append(media);
    }
    const progressive = media && window.MediaSource && /\/(mp4|webm)$/.test(type);
    let streamed = false;
    if (progressive) {
      streamed = await playStream(call, item, media, type, signal, channel);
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
      const { blob } = await call("download", { id: item.id, lifetime: channel.port2 }, [channel.port2]);
      signal.throwIfAborted();
      const save = document.createElement("a");
      url = URL.createObjectURL(blob.slice(0, blob.size, type));
      save.href = url;
      save.download = item.name;
      save.textContent = "Download";
      close.before(save);
      if (kind === "text") {
        const pre = document.createElement("pre");
        const limit = 1024 * 1024;
        pre.textContent = await blob.slice(0, limit).text();
        if (blob.size > limit) status.textContent = "Showing the first 1 MiB.";
        content.append(pre);
      } else if (type === "application/pdf") {
        await readPdf(blob, content, status, signal);
      } else {
        const node = media || document.createElement("img");
        if (kind === "image") node.alt = item.name;
        node.src = url;
        content.append(node);
      }
    }
  } catch (error) {
    if (!signal.aborted) {
      clearContent();
      status.textContent = String(error);
    }
  } finally {
    progress.hidden = true;
  }
  await closed;
  // The caller releases its busy state after this promise settles.
  requestAnimationFrame(() => opener?.focus());
}
