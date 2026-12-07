// Range-served media: the page side of sw.js. A <video> or <audio> gets a
// same-origin URL; the service worker asks this page for each byte range,
// and the page reads only the encrypted blocks that cover it. Playback
// starts after the first block and seeking fetches only what it needs.

const sources = new Map();
/// Decrypted blocks kept per file for repeated and overlapping ranges.
const CACHED_BLOCKS = 6;

const registration = "serviceWorker" in navigator && window.isSecureContext
  ? navigator.serviceWorker.register("/web/sw.js", { scope: "/" }).catch(() => null)
  : Promise.resolve(null);

if ("serviceWorker" in navigator) {
  navigator.serviceWorker.addEventListener("message", async event => {
    const { data } = event;
    const port = event.ports[0];
    if (data?.psh !== "media" || !port) return;
    const source = sources.get(data.id);
    if (!source) return port.postMessage({ missing: true });
    try {
      if (data.op === "info") return port.postMessage({ size: source.size, type: source.type });
      const bytes = await source.read(data.start, data.end);
      port.postMessage({ bytes }, [bytes]);
    } catch (error) {
      port.postMessage({ error: String(error?.message ?? error) });
    }
  });
}

/// Whether a service worker controls this page, waiting briefly for the
/// first registration to take over.
async function controlled() {
  if (!await registration) return false;
  if (navigator.serviceWorker.controller) return true;
  await Promise.race([
    new Promise(resolve => navigator.serviceWorker.addEventListener("controllerchange", resolve, { once: true })),
    new Promise(resolve => setTimeout(resolve, 1500)),
  ]);
  return Boolean(navigator.serviceWorker.controller);
}

/// Opens `payload` (as for `downloadStart`) for range reads. Returns
/// `{ url, failure, close }`, or null when this browser cannot serve it this way.
/// Plaintext reaches the element block by block, so the download must
/// allow progressive release (`progressive: true`).
export async function openRangeMedia(call, payload, type, onProgress) {
  if (!await controlled()) return null;
  const file = await call("downloadStart", { ...payload, progressive: true });
  if (!file.blocks) {
    call("downloadEnd", { handle: file.handle }).catch(() => {});
    return null;
  }
  // The revision's `size` counts encrypted bytes. Take the plaintext size
  // the uploader recorded, or learn it from the first and last blocks.
  let size = file.plainSize;
  const cache = new Map();
  let blockSize = 0;
  let closed = false;
  let fetched = 0;
  // The worker's first refusal (an integrity failure, say), to report
  // instead of falling back to another way of reading the same blocks.
  let failure = null;

  // Every block but the last has the size of the first.
  function check(index, bytes) {
    const last = index === file.blocks - 1;
    const expected = last ? size - blockSize * (file.blocks - 1) : blockSize;
    if (bytes.byteLength !== expected) throw new Error("This file's blocks have uneven sizes.");
  }

  function fetchBlock(index) {
    return call("downloadBlock", { handle: file.handle, index });
  }

  function block(index) {
    let entry = cache.get(index);
    if (entry) {
      cache.delete(index);
      cache.set(index, entry);
      return entry;
    }
    entry = fetchBlock(index).then(bytes => {
      if (closed) throw new Error("Closed.");
      if (index === 0) {
        blockSize = bytes.byteLength;
        if (file.blocks === 1 && size != null && blockSize !== size) throw new Error("This file's blocks have uneven sizes.");
      }
      else check(index, bytes);
      fetched = Math.max(fetched, index + 1);
      onProgress?.(fetched / file.blocks);
      return bytes;
    }, error => {
      if (typeof error === "string") failure ??= error;
      throw error;
    });
    entry.catch(() => cache.delete(index));
    cache.set(index, entry);
    while (cache.size > CACHED_BLOCKS) cache.delete(cache.keys().next().value);
    return entry;
  }

  async function read(start, end) {
    if (closed) throw new Error("Closed.");
    if (!blockSize) {
      await block(0);
      if (file.blocks > 1 && blockSize * (file.blocks - 1) >= size) throw new Error("This file's blocks have uneven sizes.");
    }
    const index = Math.floor(start / blockSize);
    if (index >= file.blocks) throw new Error("Out of range.");
    const bytes = await block(index);
    // Fetch ahead while the element reads this block.
    if (index + 1 < file.blocks) block(index + 1).catch(() => {});
    const from = start - index * blockSize;
    const to = Math.min(bytes.byteLength, end - index * blockSize + 1);
    return bytes.slice(from, to).buffer;
  }

  try {
    if (size == null) {
      const first = await block(0);
      const last = file.blocks > 1 ? await fetchBlock(file.blocks - 1) : first;
      size = file.blocks > 1 ? first.byteLength * (file.blocks - 1) + last.byteLength : first.byteLength;
    }
  } catch (error) {
    call("downloadEnd", { handle: file.handle }).catch(() => {});
    throw failure ?? error;
  }

  const id = crypto.randomUUID();
  sources.set(id, { size, type, read });
  return {
    url: `/web/media/${id}`,
    get failure() { return failure; },
    close() {
      closed = true;
      sources.delete(id);
      cache.clear();
      call("downloadEnd", { handle: file.handle }).catch(() => {});
    },
  };
}
