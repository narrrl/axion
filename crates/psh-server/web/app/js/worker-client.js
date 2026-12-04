// The page side of the encrypted client. It starts the worker and sends it
// commands; the worker schedules them, so the page may send several at
// once. Shared by the Drive app and the public link page.

export function startWorker({ onFatal, onSession, onChange } = {}) {
  const worker = new Worker("/web/worker.js", { type: "module" });
  const pending = new Map();
  let sequence = 0;
  const ready = new Promise((resolve, reject) => {
    const fail = message => {
      reject(message);
      for (const call of pending.values()) call.reject(message);
      pending.clear();
      onFatal?.(message);
    };
    worker.onmessage = ({ data }) => {
      if (data.fatal) return fail(data.fatal);
      if (data.ready) return resolve();
      if ("session" in data) return onSession?.(data.session);
      if ("changed" in data) return onChange?.(data.changed);
      const call = pending.get(data.id);
      if (!call) return;
      if (typeof data.progress === "number") {
        call.onProgress?.(data.progress);
        return;
      }
      pending.delete(data.id);
      if (data.error) call.reject(data.error);
      else call.resolve(data.value);
    };
    worker.onerror = () => fail("The browser client could not load. Reload this page and try again.");
  });

  /// Sends `command`. `options.transfer` lists transferable values in the
  /// payload; `options.onProgress` receives fractions for transfers;
  /// `options.signal` cancels a transfer.
  async function call(command, payload = {}, { transfer = [], onProgress, signal } = {}) {
    await ready;
    signal?.throwIfAborted();
    return new Promise((resolve, reject) => {
      const id = ++sequence;
      pending.set(id, { resolve, reject, onProgress });
      signal?.addEventListener("abort", () => worker.postMessage({ cancel: id }), { once: true });
      try {
        worker.postMessage({ id, command, payload }, transfer);
      } catch (error) {
        pending.delete(id);
        reject(error);
      }
    });
  }

  return { ready, call, terminate: () => worker.terminate() };
}

export const modulusKey = window.isSecureContext
  ? fetch("/web/modulus.asc").then(response => response.ok ? response.text() : null).catch(() => null)
  : Promise.resolve(null);

/// Where the user wants the file, asked while the click still counts as a
/// user gesture. Browsers without a save dialog get null and save through
/// the worker's temporary file instead.
export function chooseDestination(name) {
  if (!window.showSaveFilePicker || !window.isSecureContext) return Promise.resolve(null);
  return showSaveFilePicker({ suggestedName: name })
    .then(handle => handle.createWritable())
    .catch(error => error?.name === "AbortError" ? "cancelled" : null);
}

/// Runs a download command into `destination` (from chooseDestination).
/// Returns the saved name, or null when the user cancelled the dialog.
export async function save(call, command, payload, destination, options = {}) {
  const stream = await destination;
  if (stream === "cancelled") return null;
  let result;
  try {
    result = stream
      ? await call(command, { ...payload, stream }, { ...options, transfer: [stream] })
      : await call(command, payload, options);
  } catch (error) {
    // This browser cannot hand the picked file to the worker.
    if (error?.name !== "DataCloneError") throw error;
    await stream.abort().catch(() => {});
    result = await call(command, payload, options);
  }
  if (result.saved) return result.name;
  saveBlob(result.blob, result.name);
  return result.name;
}

export function saveBlob(blob, name) {
  const url = URL.createObjectURL(blob);
  const link = document.createElement("a");
  link.href = url;
  link.download = name;
  document.body.append(link);
  link.click();
  link.remove();
  setTimeout(() => URL.revokeObjectURL(url), 60_000);
}
