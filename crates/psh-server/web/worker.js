const ready = import("./pkg/psh_web.js").then(async ({ default: init, execute }) => {
  await init();
  return execute;
});
ready.then(() => postMessage({ ready: true }), () => {
  postMessage({ fatal: "The browser client could not load. Check that the WebAssembly assets were built and installed." });
});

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

async function download(execute, { id, stream, lifetime }, command) {
  const controller = new AbortController();
  const { signal } = controller;
  let temporary;
  async function cleanup() {
    if (temporary) await temporary.root.removeEntry(temporary.name).catch(() => {});
    lifetime?.close();
  }
  if (lifetime) lifetime.onmessage = () => {
    controller.abort();
    cleanup();
  };
  function check() {
    signal.throwIfAborted();
  }
  if (stream) {
    const writer = stream.getWriter();
    try {
      const name = await execute(command, { id, signal, write: chunk => { check(); return writer.write(chunk); } });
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
      const name = await execute("download", {
        id, signal,
        write: chunk => {
          check();
          const written = file.access.write(chunk, { at });
          if (written !== chunk.byteLength) throw new Error("Short write");
          at += written;
        },
      });
      file.access.flush();
      file.access.close();
      closed = true;
      const blob = await file.handle.getFile();
      check();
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
  const name = await execute("download", {
    id, signal,
    write: chunk => {
      check();
      size += chunk.byteLength;
      if (size > MEMORY_LIMIT) throw new Error("too large");
      parts.push(chunk);
    },
  }).catch(error => {
    throw size > MEMORY_LIMIT ? "This browser can only download files up to 512 MiB. Use a desktop client." : error;
  });
  return { name, blob: new Blob(parts) };
}

self.onmessage = async ({ data: { id, command, payload } }) => {
  try {
    const execute = await ready;
    const value = ["download", "stream"].includes(command)
      ? await download(execute, payload, command)
      : await execute(command, payload);
    postMessage({ id, value });
  } catch (error) {
    postMessage({ id, error: typeof error === "string" ? error : "The browser client stopped. Sign out and try again." });
  }
};

sweepPrivateStorage();
