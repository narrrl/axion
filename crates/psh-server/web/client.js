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
