// Formatting and file-type helpers shared by the app and the public page.

export const collator = new Intl.Collator(undefined, { numeric: true, sensitivity: "base" });
const dateFormat = new Intl.DateTimeFormat(undefined, { dateStyle: "medium" });
const dateTimeFormat = new Intl.DateTimeFormat(undefined, { dateStyle: "medium", timeStyle: "short" });
const timeFormat = new Intl.DateTimeFormat(undefined, { timeStyle: "short" });
const relative = new Intl.RelativeTimeFormat(undefined, { numeric: "auto" });

export function bytes(value) {
  if (value == null || Number.isNaN(value)) return "—";
  const units = ["B", "KB", "MB", "GB", "TB"];
  let unit = 0;
  // Binary multiples with the familiar short names, as file managers on
  // Windows show them; quotas such as 100 GiB then read as 100 GB.
  while (value >= 1024 && unit < units.length - 1) {
    value /= 1024;
    unit++;
  }
  return `${new Intl.NumberFormat(undefined, { maximumFractionDigits: unit && value < 100 ? 1 : 0 }).format(value)} ${units[unit]}`;
}

export function date(seconds) {
  return seconds ? dateFormat.format(seconds * 1000) : "—";
}

export function dateTime(seconds) {
  return seconds ? dateTimeFormat.format(seconds * 1000) : "—";
}

/// "Today, 14:02", "Yesterday", "3 days ago" up to a week, then a date.
export function when(seconds) {
  if (!seconds) return "—";
  const then = new Date(seconds * 1000);
  const now = new Date();
  const days = Math.round((startOfDay(now) - startOfDay(then)) / 86_400_000);
  if (days === 0) return `${capitalize(relative.format(0, "day"))}, ${timeFormat.format(then)}`;
  if (days > 0 && days < 7) return capitalize(relative.format(-days, "day"));
  return dateFormat.format(then);
}

function startOfDay(value) {
  return new Date(value.getFullYear(), value.getMonth(), value.getDate()).getTime();
}

function capitalize(text) {
  return text.charAt(0).toLocaleUpperCase() + text.slice(1);
}

/// A usage percentage: "<1%" for a little use rather than a misleading 0%.
export function percentText(percent) {
  if (percent > 0 && percent < 1) return "<1%";
  return `${Math.floor(percent)}%`;
}

export function plural(count, one, many = `${one}s`) {
  return `${new Intl.NumberFormat().format(count)} ${count === 1 ? one : many}`;
}

const PREVIEW_TYPES = {
  png: "image/png", jpg: "image/jpeg", jpeg: "image/jpeg", gif: "image/gif", webp: "image/webp",
  avif: "image/avif", bmp: "image/bmp", svg: "image/svg+xml",
  txt: "text/plain", md: "text/plain", json: "text/plain", csv: "text/plain", log: "text/plain",
  xml: "text/plain", yml: "text/plain", yaml: "text/plain", toml: "text/plain", ini: "text/plain",
  js: "text/plain", ts: "text/plain", rs: "text/plain", py: "text/plain", sh: "text/plain",
  html: "text/plain", css: "text/plain", go: "text/plain", java: "text/plain", c: "text/plain",
  h: "text/plain", cpp: "text/plain",
  pdf: "application/pdf",
  mp3: "audio/mpeg", wav: "audio/wav", ogg: "audio/ogg", m4a: "audio/mp4", flac: "audio/flac", weba: "audio/webm",
  mp4: "video/mp4", webm: "video/webm", mov: "video/quicktime", m4v: "video/mp4",
};

export function extension(name) {
  return name?.match(/\.([a-z0-9]+)$/i)?.[1]?.toLowerCase() ?? "";
}

/// The type a preview opens `name` as, or null when it cannot preview it.
/// SVG previews as text: drawing a stranger's SVG as an image is safe, but
/// a text view shows what it holds.
export function previewType(name) {
  const ext = extension(name);
  if (ext === "svg") return "text/plain";
  return Object.hasOwn(PREVIEW_TYPES, ext) ? PREVIEW_TYPES[ext] : null;
}

const CODE = new Set(["js", "ts", "rs", "py", "sh", "html", "css", "go", "java", "c", "h", "cpp", "json", "xml", "yml", "yaml", "toml"]);

/// A file's kind, for its icon and colour.
export function kindOf(item) {
  if (item.folder) return "folder";
  const ext = extension(item.name);
  const mime = item.mime || PREVIEW_TYPES[ext] || "";
  if (mime === "application/pdf") return "pdf";
  if (["zip", "7z", "gz", "tgz", "tar", "rar", "xz", "bz2", "zst"].includes(ext)) return "archive";
  if (["xls", "xlsx", "ods", "csv", "numbers"].includes(ext)) return "sheet";
  if (["doc", "docx", "odt", "rtf", "pages"].includes(ext)) return "doc";
  if (CODE.has(ext)) return "code";
  if (mime.startsWith("image/")) return "image";
  if (mime.startsWith("video/")) return "video";
  if (mime.startsWith("audio/")) return "audio";
  if (mime.startsWith("text/")) return "text";
  return "file";
}

export const KIND_LABELS = {
  folder: "Folder", pdf: "PDF document", archive: "Archive", sheet: "Spreadsheet", doc: "Document",
  code: "Code", image: "Image", video: "Video", audio: "Audio", text: "Text", file: "File",
};
