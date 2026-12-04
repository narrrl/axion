// The encrypted client's worker. It owns the WebAssembly client, which
// runs one command at a time, and schedules page requests onto it:
// interactive commands go first, and transfers run one block per command
// so browsing stays responsive while files move.
import { ZipWriter } from "./js/zip.js";

const ready = import("./pkg/psh_web.js").then(async ({ default: init, execute }) => {
  await init();
  return execute;
});
ready.then(() => postMessage({ ready: true }), () => {
  postMessage({ fatal: "The browser client could not load. Check that the WebAssembly assets were built and installed." });
});

// ---- Scheduler ---------------------------------------------------------

const queues = [[], []]; // interactive, transfer steps
let running = false;

/// Runs `command` on the WebAssembly client when it is free.
function exec(command, payload = {}, background = false) {
  return new Promise((resolve, reject) => {
    queues[background ? 1 : 0].push({ command, payload, resolve, reject });
    pump();
  });
}

async function pump() {
  if (running) return;
  running = true;
  const execute = await ready.catch(() => null);
  try {
    for (;;) {
      const job = queues[0].shift() ?? queues[1].shift();
      if (!job) break;
      if (!execute) { job.reject("The browser client could not load."); continue; }
      try { job.resolve(await execute(job.command, job.payload)); }
      catch (error) { job.reject(error); }
    }
  } finally {
    running = false;
  }
}

const BLOCK = 4 * 1024 * 1024;
const controllers = new Map();

function progress(id, value) {
  postMessage({ id, progress: Math.min(1, value) });
}

// ---- Thumbnails --------------------------------------------------------

const THUMBNAIL_TYPES = /^image\/(jpeg|png|webp|gif|avif|bmp)$/;

// A JPEG of at most 512 pixels a side and about 60 KiB, as Proton's
// clients make. Unsupported or broken images upload without one.
async function thumbnail(file) {
  if (!THUMBNAIL_TYPES.test(file.type) || file.size > 64 * 1024 * 1024 || !self.OffscreenCanvas) return null;
  try {
    const bitmap = await createImageBitmap(file);
    try {
      for (const [edge, quality] of [[512, 0.78], [512, 0.6], [320, 0.6]]) {
        const scale = Math.min(1, edge / Math.max(bitmap.width, bitmap.height));
        const canvas = new OffscreenCanvas(Math.max(1, Math.round(bitmap.width * scale)), Math.max(1, Math.round(bitmap.height * scale)));
        canvas.getContext("2d").drawImage(bitmap, 0, 0, canvas.width, canvas.height);
        const blob = await canvas.convertToBlob({ type: "image/jpeg", quality });
        if (blob.size <= 60 * 1024) return new Uint8Array(await blob.arrayBuffer());
      }
    } finally {
      bitmap.close();
    }
  } catch {
    // No thumbnail for this file.
  }
  return null;
}

// ---- Uploads -----------------------------------------------------------

async function upload(id, { file, folder, name, replace, space }, signal) {
  const handle = await exec("uploadStart", {
    name: name || file.name, size: file.size, mime: file.type, modified: file.lastModified,
    folder, replace, space, thumbnail: await thumbnail(file),
  }, true);
  try {
    for (let start = 0; start < file.size; start += BLOCK) {
      signal.throwIfAborted();
      const bytes = new Uint8Array(await file.slice(start, start + BLOCK).arrayBuffer());
      progress(id, await exec("uploadBlock", { handle, bytes }, true));
    }
    signal.throwIfAborted();
  } catch (error) {
    await exec("uploadAbort", { handle }, true).catch(() => {});
    throw error;
  }
  await exec("uploadFinish", { handle }, true);
  progress(id, 1);
  return null;
}

// ---- Downloads ---------------------------------------------------------

// Downloads stream decrypted blocks into one of three sinks, best first:
// the file the user picked (a WritableStream the page transferred), a
// temporary file in the origin's private storage, or memory. The worker
// pins the revision manifest before fetching payloads and checks each
// ciphertext block against its pinned hash before releasing plaintext.
const MEMORY_LIMIT = 512 * 1024 * 1024;
const TEMPORARY = "download-";
const TEMPORARY_AGE = 60 * 60 * 1000;

async function privateStorage() {
  try {
    const root = await navigator.storage.getDirectory();
    const name = `${TEMPORARY}${Date.now()}-${crypto.randomUUID()}`;
    const handle = await root.getFileHandle(name, { create: true });
    if (!handle.createSyncAccessHandle) {
      await root.removeEntry(name);
      return null;
    }
    return { root, name, handle, access: await handle.createSyncAccessHandle() };
  } catch {
    return null;
  }
}

// Temporary download files are only needed until the browser has saved
// them, which starts right after the download; remove those older than an
// hour, at startup and before each download.
async function sweepPrivateStorage() {
  try {
    const root = await navigator.storage.getDirectory();
    for await (const name of root.keys()) {
      const created = Number(name.startsWith(TEMPORARY) && name.slice(TEMPORARY.length).split("-")[0]);
      if (created && Date.now() - created > TEMPORARY_AGE) await root.removeEntry(name).catch(() => {});
    }
  } catch {
    // No private storage in this browser.
  }
}

/// Streams one file's blocks to `write`. Returns its name.
async function produceFile(id, payload, write, signal, scale = [0, 1]) {
  const file = await exec("downloadStart", payload, true);
  try {
    for (let index = 0; index < file.blocks; index++) {
      signal.throwIfAborted();
      const chunk = await exec("downloadBlock", { handle: file.handle, index }, true);
      signal.throwIfAborted();
      await write(chunk);
      progress(id, scale[0] + scale[1] * (index + 1) / file.blocks);
    }
  } finally {
    exec("downloadEnd", { handle: file.handle }, true).catch(() => {});
  }
  return file.name;
}

/// Writes the items `ids` and everything below them into a ZIP archive.
async function produceArchive(id, { ids, name, space }, write, signal) {
  const entries = await exec("treeStart", { ids, signal, space }, true);
  const zip = new ZipWriter(write);
  const files = entries.filter(entry => entry.token != null).length || 1;
  let done = 0;
  for (const entry of entries) {
    signal.throwIfAborted();
    const modified = new Date(entry.modified * 1000);
    if (entry.token == null) {
      await zip.add(entry.path, modified);
      continue;
    }
    await zip.add(entry.path, modified);
    await produceFile(id, { token: entry.token }, chunk => zip.write(chunk), signal, [done / files, 1 / files]);
    done++;
  }
  await zip.finish();
  return name;
}

async function download(id, payload, signal, produce) {
  const { stream, lifetime } = payload;
  let temporary;
  async function cleanup() {
    if (temporary) await temporary.root.removeEntry(temporary.name).catch(() => {});
    lifetime?.close();
  }
  if (lifetime) lifetime.onmessage = () => {
    controllers.get(id)?.abort("Cancelled.");
    cleanup();
  };
  if (stream) {
    const writer = stream.getWriter();
    try {
      const name = await produce(chunk => writer.write(chunk));
      await writer.close();
      return { name, saved: true };
    } catch (error) {
      await writer.abort(String(error)).catch(() => {});
      throw error;
    }
  }

  await sweepPrivateStorage();
  const file = await privateStorage();
  if (file) {
    let at = 0;
    let closed = false;
    try {
      const name = await produce(chunk => {
        const written = file.access.write(chunk, { at });
        if (written !== chunk.byteLength) throw new Error("Short write");
        at += written;
      });
      file.access.flush();
      file.access.close();
      closed = true;
      const blob = await file.handle.getFile();
      signal.throwIfAborted();
      if (lifetime) temporary = file;
      return { name, blob };
    } catch (error) {
      if (!closed) file.access.close();
      await file.root.removeEntry(file.name).catch(() => {});
      throw error;
    }
  }

  const parts = [];
  let size = 0;
  const name = await produce(chunk => {
    size += chunk.byteLength;
    if (size > MEMORY_LIMIT) throw new Error("too large");
    parts.push(chunk);
  }).catch(error => {
    throw size > MEMORY_LIMIT ? "This browser can only download files up to 512 MiB. Use a desktop client." : error;
  });
  return { name, blob: new Blob(parts) };
}

// ---- Messages ----------------------------------------------------------

const TRANSFERS = new Set(["upload", "download", "stream", "archive"]);

async function handle(id, command, payload) {
  if (!TRANSFERS.has(command)) return exec(command, payload);
  const controller = new AbortController();
  controllers.set(id, controller);
  const { signal } = controller;
  try {
    switch (command) {
      case "upload": return await upload(id, payload, signal);
      case "archive": return await download(id, payload, signal,
        write => produceArchive(id, payload, write, signal));
      default: return await download(id, payload, signal,
        write => produceFile(id, { id: payload.id, revision: payload.revision, space: payload.space, progressive: command === "stream" }, write, signal));
    }
  } finally {
    controllers.delete(id);
  }
}

self.onmessage = async ({ data }) => {
  if (data.cancel != null) {
    controllers.get(data.cancel)?.abort("Cancelled.");
    return;
  }
  const { id, command, payload } = data;
  try {
    postMessage({ id, value: await handle(id, command, payload) });
  } catch (error) {
    const message = typeof error === "string" ? error
      : error?.name === "AbortError" || error === "Cancelled." ? "Cancelled."
        : "The browser client stopped. Sign out and try again.";
    postMessage({ id, error: message });
  }
};

sweepPrivateStorage();
