// Web plugins (docs/PLUGINS.md). The operator installs and enables them
// with `psh plugin`; each user can turn them off in Settings. A plugin's
// page runs in an iframe sandboxed to an opaque origin: it gets a file's
// bytes only when the user opens that file with it, and never the
// session, the keys or the app's storage.

const OFF_KEY = "psh.plugins.off";
const THEME_KEY = "psh.plugins.theme";
const TOKENS = ["--bg", "--surface", "--surface-raised", "--surface-sunken", "--surface-hover", "--text", "--text-muted",
  "--text-faint", "--border", "--border-strong", "--primary", "--on-primary", "--primary-soft", "--danger", "--success",
  "--font", "--font-mono", "--radius-md", "--radius-lg"];

let plugins = null;

/// The plugins the operator enabled, fetched once per page.
export function installedPlugins() {
  plugins ??= fetch("/web/plugins.json", { cache: "no-store", credentials: "omit" })
    .then(response => response.ok ? response.json() : { plugins: [] })
    .then(list => Array.isArray(list.plugins) ? list.plugins : [])
    .catch(() => []);
  return plugins;
}

function turnedOff() {
  try { return new Set(JSON.parse(localStorage.getItem(OFF_KEY) ?? "[]")); } catch { return new Set(); }
}

export function pluginOn(id) {
  return !turnedOff().has(id);
}

export function setPluginOn(id, on) {
  const off = turnedOff();
  if (on) off.delete(id); else off.add(id);
  localStorage.setItem(OFF_KEY, JSON.stringify([...off]));
}

const OPEN_WITH_KEY = "psh.plugins.openWith";

function extensionOf(name) {
  const dot = name.lastIndexOf(".");
  return dot > 0 ? name.slice(dot + 1).toLowerCase() : "";
}

function openWithChoices() {
  try { return JSON.parse(localStorage.getItem(OPEN_WITH_KEY) ?? "{}") ?? {}; } catch { return {}; }
}

/// Every plugin turned on that previews `item`, best first. A plugin that
/// names the file's extension comes before one that only accepts its MIME
/// type, so a general text editor taking text/plain does not take .csv
/// files from a table viewer. The user's "Open with" choice for the
/// extension comes first of all.
export async function previewersFor(item, type) {
  const extension = extensionOf(item.name);
  const plugins = (await installedPlugins()).filter(plugin => plugin.entry && pluginOn(plugin.id));
  const tests = [
    previewer => extension && previewer.extensions?.includes(extension),
    previewer => type && previewer.mime?.includes(type),
  ];
  const found = [];
  for (const test of tests) {
    for (const plugin of plugins) {
      const match = (plugin.previewers ?? []).find(test);
      if (match && !found.some(other => other.id === plugin.id)) found.push({ ...plugin, edits: match.edits === true });
    }
  }
  const chosen = openWithChoices()[extension || type];
  const index = found.findIndex(plugin => plugin.id === chosen);
  if (index > 0) found.unshift(...found.splice(index, 1));
  if (chosen === "") return [null, ...found];
  return found;
}

/// The plugin that previews `item` first, or null for the built-in preview.
export async function previewerFor(item, type) {
  return (await previewersFor(item, type))[0] ?? null;
}

/// Remembers `pluginId` (or "" for the built-in preview) for files like
/// `item`.
export function chooseOpenWith(item, type, pluginId) {
  const choices = openWithChoices();
  choices[extensionOf(item.name) || type] = pluginId;
  localStorage.setItem(OPEN_WITH_KEY, JSON.stringify(choices));
}

/// New-file templates of the plugins turned on: `{ name, file, extension,
/// plugin }`.
export async function pluginTemplates() {
  return (await installedPlugins())
    .filter(plugin => pluginOn(plugin.id))
    .flatMap(plugin => (plugin.templates ?? []).map(template => ({ ...template, plugin: plugin.name })));
}

// ---- Options -------------------------------------------------------------

const OPTIONS_KEY = "psh.plugins.options";

function storedOptions() {
  try { return JSON.parse(localStorage.getItem(OPTIONS_KEY) ?? "{}") ?? {}; } catch { return {}; }
}

/// The value of each of `plugin`'s options: the user's choice if it is
/// still one the plugin offers, else the plugin's default, else off or the
/// first choice.
export function pluginOptions(plugin) {
  const stored = storedOptions()[plugin.id] ?? {};
  const values = {};
  for (const option of plugin.options ?? []) {
    const choices = option.choices ?? [];
    const valid = value => choices.length ? choices.includes(value) : typeof value === "boolean";
    values[option.key] = [stored[option.key], option.default].find(valid) ?? (choices.length ? choices[0] : false);
  }
  return values;
}

/// Keeps the user's choice for one of `plugin`'s options. Open plugin
/// pages hear of it through the "options-changed" event.
export function setPluginOption(plugin, key, value) {
  const stored = storedOptions();
  stored[plugin.id] = { ...(stored[plugin.id] ?? {}), [key]: value };
  localStorage.setItem(OPTIONS_KEY, JSON.stringify(stored));
  dispatchEvent(new CustomEvent("psh-plugin-options", { detail: plugin.id }));
}

/// The app's colours, so a plugin page can match them.
function theme() {
  const style = getComputedStyle(document.documentElement);
  const colors = Object.fromEntries(TOKENS.map(name => [name, style.getPropertyValue(name).trim()]));
  const dark = matchMedia("(prefers-color-scheme: dark)").matches;
  const chosen = document.documentElement.dataset.theme;
  return { scheme: chosen === "dark" || (!chosen && dark) ? "dark" : "light", tokens: colors };
}

/// The most a plugin page may hand back to be saved.
const SAVE_LIMIT = 64 * 1024 * 1024;

/// Shows `blob` with `plugin` in `container`. Resolves with a handle once
/// the page took the file; rejects if it reports an error or does not
/// start in time.
///
/// With `editable`, the page may send changes back: it reports unsaved
/// work with `changed`, and the app saves what it sends with `save` as a
/// new version through `host.save(bytes)`, one at a time. The handle's
/// `requestSave()` asks the page for its current bytes (the app's Save
/// button); `dirty` says whether the page reported unsaved changes.
export function framePlugin(plugin, file, blob, container, signal, host = {}) {
  const editable = Boolean(host.editable && host.save);
  const frame = document.createElement("iframe");
  frame.className = "plugin-frame";
  frame.title = `${file.name} in ${plugin.name}`;
  // Popups let links open in a new tab, outside the sandbox and without
  // an opener; the frame itself stays at an opaque origin.
  frame.setAttribute("sandbox", "allow-scripts allow-popups allow-popups-to-escape-sandbox");
  frame.setAttribute("referrerpolicy", "no-referrer");
  frame.src = plugin.entry;
  const post = (message, transfer) => frame.contentWindow?.postMessage({ axion: 1, ...message }, "*", transfer);
  const handle = {
    frame,
    dirty: false,
    saving: false,
    requestSave() {
      if (editable && !handle.saving) post({ type: "save-request" });
    },
  };
  const setDirty = dirty => {
    handle.dirty = dirty;
    host.onDirty?.(dirty);
  };
  const store = async data => {
    if (!editable || handle.saving) return;
    if (!(data instanceof ArrayBuffer) || data.byteLength > SAVE_LIMIT) {
      post({ type: "save-failed", message: "The file is too large to save here." });
      return;
    }
    handle.saving = true;
    host.onSaving?.(true);
    try {
      await host.save(data);
      if (signal.aborted) return;
      setDirty(false);
      post({ type: "saved" });
    } catch (error) {
      if (!signal.aborted) post({ type: "save-failed", message: String(error?.message ?? error) });
    } finally {
      handle.saving = false;
      host.onSaving?.(false);
    }
  };
  return new Promise((resolve, reject) => {
    let sent = false;
    const timer = setTimeout(() => finish(new Error(`${plugin.name} did not start.`)), 15_000);
    const finish = error => {
      clearTimeout(timer);
      if (error) { removeEventListener("message", onMessage); reject(error); }
      else resolve(handle);
    };
    const onMessage = async event => {
      if (event.source !== frame.contentWindow || event.data?.axion !== 1) return;
      const message = event.data;
      if (message.type === "ready" && !sent) {
        // Only the first ready gets the file: a page that navigated
        // away and back does not get it again.
        sent = true;
        const data = await blob.arrayBuffer();
        post({ type: "open", file: { name: file.name, type: file.type, size: blob.size }, data, theme: theme(), editable, options: pluginOptions(plugin) }, [data]);
        finish();
      } else if (message.type === "error") {
        finish(new Error(String(message.message ?? `${plugin.name} could not show this file.`)));
      } else if (message.type === "changed" && sent && editable) {
        setDirty(Boolean(message.dirty));
      } else if (message.type === "save" && sent) {
        store(message.data);
      }
    };
    addEventListener("message", onMessage);
    // The page follows the app when the user or the system switches
    // between light and dark, or picks another plugin theme.
    const dark = matchMedia("(prefers-color-scheme: dark)");
    const retheme = () => {
      if (!sent) return;
      const send = () => requestAnimationFrame(() => post({ type: "theme", theme: theme() }));
      // A plugin theme's colours apply once its stylesheet has loaded.
      const link = document.querySelector("link[data-plugin-theme]");
      if (link && !link.sheet) link.addEventListener("load", send, { once: true });
      else send();
    };
    // Settings is another view, but a second tab may change an option.
    const reoption = id => { if (sent && id === plugin.id) post({ type: "options", options: pluginOptions(plugin) }); };
    const onOptions = event => reoption(event.detail);
    const onStorage = event => { if (event.key === OPTIONS_KEY) reoption(plugin.id); };
    addEventListener("psh-plugin-options", onOptions);
    addEventListener("storage", onStorage);
    const observer = new MutationObserver(retheme);
    observer.observe(document.documentElement, { attributeFilter: ["data-theme"] });
    observer.observe(document.head, { childList: true });
    dark.addEventListener("change", retheme);
    signal.addEventListener("abort", () => {
      clearTimeout(timer);
      removeEventListener("message", onMessage);
      observer.disconnect();
      dark.removeEventListener("change", retheme);
      removeEventListener("psh-plugin-options", onOptions);
      removeEventListener("storage", onStorage);
    }, { once: true });
    container.append(frame);
  });
}

// ---- Themes ------------------------------------------------------------

/// Every theme the enabled plugins offer, as { id, plugin, name, css }.
export async function pluginThemes() {
  const themes = [];
  for (const plugin of await installedPlugins()) {
    if (!pluginOn(plugin.id)) continue;
    for (const theme of plugin.themes ?? []) {
      themes.push({ id: `${plugin.id}/${theme.name}`, plugin: plugin.name, name: theme.name, css: theme.css });
    }
  }
  return themes;
}

export function chosenTheme() {
  return localStorage.getItem(THEME_KEY);
}

/// Applies a plugin theme by ID, or none with null.
export async function applyPluginTheme(id) {
  if (id) localStorage.setItem(THEME_KEY, id); else localStorage.removeItem(THEME_KEY);
  document.querySelector("link[data-plugin-theme]")?.remove();
  if (!id) return;
  const theme = (await pluginThemes()).find(candidate => candidate.id === id);
  if (!theme || chosenTheme() !== id) return;
  const link = document.createElement("link");
  link.rel = "stylesheet";
  link.href = theme.css;
  link.dataset.pluginTheme = id;
  document.head.append(link);
}
