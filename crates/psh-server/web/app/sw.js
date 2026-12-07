// Serves decrypted media to <video> and <audio> with HTTP range requests,
// so a file plays and seeks before it is downloaded in full, whatever its
// layout (an MP4 with its index at the end included).
//
// The worker holds no keys and sees no plaintext beyond what it relays: a
// page registers a media id, the element requests `/web/media/<id>`, and
// this worker asks that page for the bytes of each range. Everything else
// goes to the network untouched.

const PREFIX = "/web/media/";

self.addEventListener("install", () => self.skipWaiting());
self.addEventListener("activate", event => event.waitUntil(self.clients.claim()));

self.addEventListener("fetch", event => {
  const url = new URL(event.request.url);
  if (url.origin !== self.location.origin || !url.pathname.startsWith(PREFIX)) return;
  event.respondWith(serve(event, decodeURIComponent(url.pathname.slice(PREFIX.length))));
});

/// Sends one request to the page that registered `id`. Pages that do not
/// know it answer `{ missing: true }`.
function ask(client, message) {
  return new Promise((resolve, reject) => {
    const channel = new MessageChannel();
    channel.port1.onmessage = ({ data }) => {
      channel.port1.close();
      if (data?.error) reject(new Error(data.error));
      else resolve(data);
    };
    client.postMessage({ psh: "media", ...message }, [channel.port2]);
  });
}

async function owner(event, id) {
  const direct = event.clientId && await self.clients.get(event.clientId);
  const candidates = direct ? [direct] : await self.clients.matchAll({ type: "window" });
  for (const client of candidates) {
    const info = await ask(client, { id, op: "info" }).catch(() => null);
    if (info && !info.missing) return { client, info };
  }
  return null;
}

function parseRange(header, size) {
  const match = /^bytes=(\d*)-(\d*)$/.exec(header ?? "");
  if (!match) return null;
  let [, from, to] = match;
  if (from === "") {
    // A suffix: the last `to` bytes.
    const length = Math.min(Number(to), size);
    return [size - length, size - 1];
  }
  const start = Number(from);
  const end = to === "" ? size - 1 : Math.min(Number(to), size - 1);
  return start <= end ? [start, end] : "unsatisfiable";
}

async function serve(event, id) {
  const found = await owner(event, id);
  if (!found) return new Response(null, { status: 404 });
  const { client, info } = found;
  const { size, type } = info;
  const range = parseRange(event.request.headers.get("range"), size);
  if (range === "unsatisfiable" || size === 0 && range) {
    return new Response(null, { status: 416, headers: { "content-range": `bytes */${size}` } });
  }
  const [start, end] = range ?? [0, size - 1];
  let at = start;
  const body = new ReadableStream({
    async pull(controller) {
      if (at > end) return controller.close();
      try {
        const { bytes } = await ask(client, { id, op: "read", start: at, end });
        if (!bytes?.byteLength) throw new Error("No data");
        controller.enqueue(new Uint8Array(bytes));
        at += bytes.byteLength;
        if (at > end) controller.close();
      } catch (error) {
        controller.error(error);
      }
    },
  }, { highWaterMark: 0 });
  const headers = {
    "content-type": type || "application/octet-stream",
    "content-length": String(end - start + 1),
    "accept-ranges": "bytes",
    "cache-control": "no-store",
  };
  if (!range) return new Response(size ? body : null, { status: 200, headers });
  headers["content-range"] = `bytes ${start}-${end}/${size}`;
  return new Response(body, { status: 206, headers });
}
