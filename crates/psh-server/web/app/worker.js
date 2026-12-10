// The encrypted client's worker. It owns the WebAssembly client, which
// runs one command at a time, and schedules page requests onto it:
// interactive commands go first, and transfers run one block per command
// so browsing stays responsive while files move.
import { ZipWriter } from "./js/zip.js";

let sessionToSave = () => null;
const ready = import("./pkg/psh_web.js").then(async ({ default: init, execute, session_to_save }) => {
  await init();
  sessionToSave = session_to_save;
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
      saveSession();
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

// ---- Saved session -----------------------------------------------------

// A reload resumes the session instead of asking for the password again.
// The WebAssembly client hands out the refresh token and the user keys'
// passphrases after sign-in and after every token refresh. They are sealed
// here with an AES-GCM key that cannot be exported, kept in this origin's
// IndexedDB, and only the sealed copy goes to the page, which keeps it in
// sessionStorage: it lasts as long as the tab and is gone when it closes.
// The page also holds a kept session, if the user asked for one (below).

function openKeys() {
  return new Promise((resolve, reject) => {
    const request = indexedDB.open("psh-session", 1);
    request.onupgradeneeded = () => request.result.createObjectStore("keys");
    request.onsuccess = () => resolve(request.result);
    request.onerror = () => reject(request.error);
  });
}

async function sealingKey(create) {
  const db = await openKeys();
  try {
    const stored = await new Promise((resolve, reject) => {
      const request = db.transaction("keys").objectStore("keys").get("session");
      request.onsuccess = () => resolve(request.result);
      request.onerror = () => reject(request.error);
    });
    if (stored || !create) return stored ?? null;
    const key = await crypto.subtle.generateKey({ name: "AES-GCM", length: 256 }, false, ["encrypt", "decrypt"]);
    await new Promise((resolve, reject) => {
      const transaction = db.transaction("keys", "readwrite");
      transaction.objectStore("keys").put(key, "session");
      transaction.oncomplete = resolve;
      transaction.onerror = () => reject(transaction.error);
    });
    return key;
  } finally {
    db.close();
  }
}

const base64 = bytes => btoa(String.fromCharCode(...new Uint8Array(bytes)));
const unbase64 = text => Uint8Array.from(atob(text), c => c.charCodeAt(0));

async function seal(text) {
  const key = await sealingKey(true);
  const iv = crypto.getRandomValues(new Uint8Array(12));
  const sealed = await crypto.subtle.encrypt({ name: "AES-GCM", iv }, key, new TextEncoder().encode(text));
  return `${base64(iv)}.${base64(sealed)}`;
}

async function unseal(sealed) {
  const [iv, data] = String(sealed ?? "").split(".");
  const key = await sealingKey(false);
  if (!key || !iv || !data) throw "The saved session is no longer available.";
  try {
    return new TextDecoder().decode(await crypto.subtle.decrypt({ name: "AES-GCM", iv: unbase64(iv) }, key, unbase64(data)));
  } catch {
    throw "The saved session is no longer available.";
  }
}

function saveSession() {
  let saved;
  try { saved = sessionToSave(); } catch { return; }
  if (!saved) return;
  seal(saved).then(session => postMessage({ session }), () => postMessage({ session: null }));
}

async function resume({ sealed }) {
  return exec("resume", { saved: await unseal(sealed) });
}

// "Keep me signed in": the page keeps a second sealed session in
// localStorage, one no tab calls with. A new tab forks its own session from
// it (`axion/v1/sessions/fork`), so tabs never rotate each other's refresh
// tokens. See docs/WEB.md.

async function keep() {
  return seal(await exec("keep", {}));
}

async function resumeKept({ sealed }) {
  return exec("resumeKept", { saved: await unseal(sealed) });
}

async function forget({ sealed }) {
  let saved;
  try { saved = await unseal(sealed); } catch { return null; }
  return exec("forget", { saved });
}

// ---- Live updates ------------------------------------------------------

// `axion/v1/events/stream` says when a watched volume has new events; the page
// then lists again what it shows. The stream needs the session's headers,
// which EventSource cannot send, so it is read here with fetch. It ends
// when the access token does, or after an hour; then it reconnects.
let watching = null;

function watch() {
  if (watching) {
    watching.restart = true;
    watching.controller.abort();
    return null;
  }
  watching = { controller: new AbortController(), restart: false };
  (async () => {
    let fresh = false;
    let delay = 2_000;
    while (watching) {
      watching.restart = false;
      const { controller } = watching;
      let opened = false;
      try {
        const target = await exec("streamTarget", { fresh });
        if (!target.volumes.length) return;
        const response = await fetch(`/axion/v1/events/stream?Volumes=${target.volumes.map(encodeURIComponent).join(",")}`, {
          headers: { "x-pm-uid": target.uid, authorization: `Bearer ${target.access}`, "x-pm-appversion": "web-psh@0.1.0", accept: "text/event-stream" },
          cache: "no-store", credentials: "omit", signal: controller.signal,
        });
        fresh = response.status === 401;
        if (!response.ok || !response.body) throw new Error(String(response.status));
        opened = true;
        delay = 2_000;
        const seen = new Set();
        const reader = response.body.pipeThrough(new TextDecoderStream()).getReader();
        let buffer = "";
        for (;;) {
          const { value, done } = await reader.read();
          if (done) break;
          buffer += value;
          let end;
          while ((end = buffer.indexOf("\n\n")) >= 0) {
            const frame = buffer.slice(0, end);
            buffer = buffer.slice(end + 2);
            const data = frame.split("\n").filter(line => line.startsWith("data:")).map(line => line.slice(5).trim()).join("");
            if (!/^event: ?volume$/m.test(frame) || !data) continue;
            try {
              const { VolumeID } = JSON.parse(data);
              // The first frame per volume only says where events stand.
              if (seen.has(VolumeID)) postMessage({ changed: VolumeID });
              else seen.add(VolumeID);
            } catch { /* A frame this client does not read. */ }
          }
        }
      } catch {
        // Closed, cancelled or offline; reconnect below.
      }
      if (!watching) return;
      if (watching.restart) { watching.controller = new AbortController(); continue; }
      if (!opened) {
        await new Promise(resolve => setTimeout(resolve, delay));
        delay = Math.min(delay * 2, 60_000);
      }
      if (watching) watching.controller = new AbortController();
    }
  })();
  return null;
}

function unwatch() {
  watching?.controller.abort();
  watching = null;
  return null;
}

// ---- Messages ----------------------------------------------------------

const TRANSFERS = new Set(["upload", "download", "stream", "archive"]);

async function handle(id, command, payload) {
  if (command === "resume") return resume(payload);
  if (command === "keep") return keep();
  if (command === "resumeKept") return resumeKept(payload);
  if (command === "forget") return forget(payload);
  if (command === "watch") return watch();
  if (command === "unwatch") return unwatch();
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
