# Plugins

Plugins add features to an instance without forking it. Operators install
them from **repositories**: an official one run by the project, and any
others they choose to trust.

**Status.** Both halves work: repositories, signing, the CLI, serving,
previewers, editors that save new revisions, themes, and server halves
that receive instance events, keep values, run on a schedule and call the
hosts they were granted. Plugin routes, dashboard cards, `mail` and
`stats` are not built yet; a package asking for them is refused. The
official repository is `nvrl/axion-official-plugins`.

## The constraint that shapes everything

Drive is end-to-end encrypted. The server never sees file names or
contents, so a server plugin can only work with what the server already
knows: account and volume IDs, sizes, event kinds, times, sessions,
throttling, jobs. Anything that reads a file's contents (viewers,
editors, indexing, tagging) has to run in the browser, after the web app
has decrypted the file. A plugin can therefore have two halves:

| Half | Runs in | Sees | Typical use |
|---|---|---|---|
| server | the `psh` process, as a WASM component | metadata and events | notifications, policies, jobs, integrations |
| web | the Axion web app, in a sandboxed iframe | a file's plaintext, only when the user opens it with the plugin | viewers, editors, themes |

## Package

A plugin is one `.tar.gz` archive, `<id>-<version>.tar.gz`, made with
`psh plugin pack <folder>`. It holds plain files and folders only:

```
axion-plugin.toml
plugin.wasm          optional: the server half
web/                 optional: the web half (index.html, scripts, styles)
```

```toml
id = "ntfy-notify"           # [a-z0-9-], unique within a repository
version = "0.1.0"            # semver
api = 1                      # plugin API version this was built against
name = "ntfy notifications"
description = "Push a notification to ntfy when something happens."
license = "MIT"
permissions = ["events", "http:ntfy.sh", "kv"]

[server]
wasm = "plugin.wasm"
every = "15m"                # optional: call axion_on_tick; needs "schedule"

[web]
entry = "web/index.html"
[[web.previewers]]
mime = ["text/markdown"]
extensions = ["md", "markdown"]
edits = true                 # the page may save new revisions
[[web.themes]]
name = "Nord"
css = "web/nord.css"
[[web.templates]]            # a New menu entry that copies this file
name = "Markdown note"
file = "web/note.md"
extension = "md"
[[web.options]]              # a choice each user makes in Settings
key = "wrap"
label = "Wrap long lines"
default = true               # no `choices`: an on/off switch
[[web.options]]
key = "fontSize"
label = "Text size"
choices = ["Small", "Medium", "Large"]
default = "Medium"

[config]                     # JSON Schema of the operator's settings
type = "object"
properties.topic = { type = "string" }
required = ["topic"]
```

The server refuses a package whose `api` it does not support, so a
plugin never runs against host functions that changed under it. It also
refuses paths outside the package, links, entries named twice, more than
32 MiB, and theme stylesheets that load anything (`url(`, `@import`,
`@font-face`, `image-set(`, backslash escapes). `psh plugin pack` makes the
same checks.

## Repositories

A repository is a static HTTPS directory:

```
index.json        every plugin version: its manifest, file, sha256 and size
index.json.sig    Ed25519 signature of index.json, base64
ntfy-notify-0.1.0.tar.gz
...
```

- The official repository's public key is compiled into `psh`; other
  repositories are added with their key:
  `psh plugin repo add <url> --key <base64 public key>`.
- A package installs only when the index signature checks out against
  the repository's key and the package's SHA-256 matches the index.
- `psh plugin keygen <file>` makes a key pair; `psh plugin sign <dir>
  --key <file>` builds `index.json` from the packages in a directory and
  signs it. The secret key stays with the maintainer, never on the
  instance.
- A repository may also be a local folder (an absolute path or
  `file://`), which the tests use.
- `[plugins] official = false` hides the official repository;
  `official_url` moves it.
- Any static host works: Gitea/GitHub pages, S3, a plain web server.

## Operator flow

The CLI and the dashboard (`/admin/#/plugins`) call one service.

```
psh plugin repo add|list|remove
psh plugin search [text]
psh plugin install <id> [--version v] [--yes]   shows what it asks for, asks to confirm
psh plugin install --file <package>             unsigned, for plugin authors
psh plugin update [<id>]
psh plugin enable|disable|remove <id>
psh plugin list
psh plugin config <id> [--set key=value]        show or change settings, checked
                                                against the manifest's [config]
```

The dashboard's **Plugins** page is the store: it browses every
repository, installs and updates in the background with progress, turns
plugins on and off, removes them, and adds or removes repositories. Its
operator routes (all need the operator token):

```
GET    /admin/plugins                         catalogue: offered and installed plugins,
                                              repository status, installs still running
POST   /admin/plugins/install                 {id, version?, permissions} -> 202 job
GET    /admin/plugins/jobs/{job}              downloading {done,total} | verifying |
                                              unpacking | done {version} | failed {message}
PUT    /admin/plugins/{id}/enabled            {enabled}
PUT    /admin/plugins/{id}/config             the settings object; 400 when it does
                                              not fit the manifest's [config]
DELETE /admin/plugins/{id}
GET    /admin/plugins/repositories
POST   /admin/plugins/repositories            {url, key}; the index must verify
DELETE /admin/plugins/repositories?url=…
```

`permissions` must list exactly what the package asks for, as the
operator was shown it; otherwise the install answers `400`. One install
per plugin runs at a time (`409` for a second). Jobs live in memory and
are forgotten ten minutes after they finish. The page polls a job rather
than streaming it, because `EventSource` cannot send the operator's
`Authorization` header. Dashboard changes are audited as `plugin.install`,
`plugin.update`, `plugin.enable`, `plugin.disable`, `plugin.config`, `plugin.remove`,
`plugin.repository.add` and `plugin.repository.remove`.

- Files are unpacked to `<data_dir>/plugins/<id>/<version>/`, through a
  staging folder, so a failed install leaves nothing behind.
- A `plugins` table records id, version, repository, enabled, the
  manifest, the permissions granted and the config (JSON);
  `plugin_repositories` the added repositories and their keys, and
  `plugin_kv` each server half's own values (removed with the plugin).
- An update keeps the plugin's enabled state and settings and deletes the
  old version's files.
- An update that asks for new permissions waits for the operator to
  grant them; until then the old version keeps running.
- `psh diagnose` and the dashboard list installed plugins and versions.

## Server half

The server half is a WebAssembly module (`wasm32-unknown-unknown`, no
WASI) that `psh` runs with [wasmi](https://github.com/wasmi-labs/wasmi), an
interpreter written in Rust. wasmi was chosen over wasmtime because the
live server is small: it adds about a megabyte to the binary and little
build time, and plugins that react to a few events a minute do not need a
JIT. The code is in `crates/psh-server/src/plugins/{runtime,host}.rs`.

Layering stays one-way: `psh-domain` has an `EventSink` port
(`psh_domain::events`) that services call after a write commits, with
kinds, IDs, counts and account names only, never file names or contents.
The plugin host implements it; `psh-server` wires it in.

Events (`kind`, plus `time` in Unix seconds):

| Kind | Fields |
|---|---|
| `user.signed-in` | `user`, `username`, `address` |
| `user.sign-in-failed` | `username` as typed, `address` |
| `user.created` | `user`, `username` (invite sign-up) |
| `share.invited` | `user`, `invitee` (an email address) |
| `public-link.created` | `user` |
| `quota.threshold` | `user`, `username`, `percent`: 80, 90 or 100, when a file upload crosses it |
| `mail.received` | `user` |
| `backup.finished` | `bytes` (scheduled backups) |
| `backup.failed` | `reason` |

Permissions:

| Permission | Gives |
|---|---|
| `events` | the events above, to `axion_on_event` |
| `kv` | the plugin's own key-value store: keys up to 256 bytes, values up to 64 KiB, 1000 keys |
| `http:<host>` | requests to that host only: `https`, or plain `http` to `localhost` / `127.0.0.1`; no redirects, 10 s, 1 MiB answers |
| `schedule` | `axion_on_tick` every `[server] every` (at least a minute) |

Not built yet: `mail`, `routes`, `admin` and `stats`.

**ABI (plugin API 1).** The module exports `memory`,
`axion_alloc(len: i32) -> i32` (memory the host may write `len` bytes to),
`axion_on_event(ptr: i32, len: i32) -> i32` (an event as JSON) and, with a
schedule, `axion_on_tick() -> i32`. A result other than 0 is a failure.
It may import these functions from module `axion`, and nothing else:

| Import | |
|---|---|
| `log(level, ptr, len)` | 0 debug, 1 info, 2 warn, 3 error; goes to the server log under target `plugin` |
| `now() -> i64` | Unix seconds |
| `config() -> len` | the operator's settings as JSON, into the reply buffer |
| `kv_get(kptr, klen) -> len` | the value into the reply buffer, or -1 if unset |
| `kv_set(kptr, klen, vptr, vlen) -> i32` | 0, or -1 when refused (too many keys) |
| `kv_delete(kptr, klen) -> i32` | 0 |
| `http(ptr, len) -> len` | request `{"method", "url", "headers", "body"}`; the answer `{"status", "body"}` into the reply buffer, or minus the length of an error message there |
| `reply_read(ptr)` | copies the reply buffer to `ptr`; allocate its length first |

Rules:

- Events wait in a queue of 1024 and run after the request answered. They
  never block a request and cannot fail one; a full queue drops events
  and counts them.
- Each call gets a fresh instance, 200 million units of fuel and at most
  32 MiB of memory. A plugin keeps state only through `kv`.
- A plugin that fails five calls in a row (a trap, running out of fuel,
  or a result other than 0) is turned off, and the dashboard shows why.
  Turning it on again clears that.
- No ambient authority: no file system, no sockets, no clock beyond
  `now`, and only the permissions the operator granted that the package
  still asks for.
- A package is refused at install when its module is not valid, lacks a
  required export, or imports anything else.

## Web half

- `/web/plugins.json` lists the enabled plugins: entry page, previewers
  and themes. `psh` serves an enabled plugin's files at
  `/web/plugins/<id>/<version>/web/…` with this CSP: `sandbox
  allow-scripts allow-popups allow-popups-to-escape-sandbox;
  default-src 'none'; script-src 'self'; style-src 'self'
  'unsafe-inline'; img-src/media-src 'self' blob: data:;
  frame-ancestors 'self'`. Disabled or removed plugins answer 404.
- The app frames the entry page with the same sandbox flags, so it runs
  at an opaque origin: no cookies, no storage of the app, no access to
  tokens or keys, and no fetches. Popups let links open in a new tab.
  Module scripts would need CORS at an opaque origin; plugin pages use
  classic scripts.
- Protocol, over `postMessage` (the official repository's
  `sdk/axion-plugin.js` wraps it):
  1. page → app: `{axion: 1, type: "ready"}`
  2. app → page, once: `{axion: 1, type: "open", file: {name, type,
     size}, data: ArrayBuffer, theme: {scheme, tokens}, options}`.
     `options` maps each `[[web.options]]` key to its value: the user's
     pick, else the default, else `false` or the first choice.
  3. page → app, optional: `{axion: 1, type: "error", message}`
  4. app → page, when the user switches light and dark or picks another
     theme: `{axion: 1, type: "theme", theme}`; when the user changes an
     option: `{axion: 1, type: "options", options}`

  Editing, for a previewer with `edits = true`. The app sets `editable:
  true` in `open` only where the user may change the file:

  5. page → app: `{axion: 1, type: "changed", dirty}`. The app enables
     its Save button and asks before closing over unsaved changes.
  6. app → page, when the user presses Save: `{axion: 1, type:
     "save-request"}`
  7. page → app, on a request or on its own (Ctrl+S): `{axion: 1, type:
     "save", data: ArrayBuffer}`, at most 64 MiB. The app encrypts and
     uploads it as a new revision and answers `{axion: 1, type: "saved"}`
     or `{axion: 1, type: "save-failed", message}`.

  Earlier revisions stay in the file's history, so a bad save can be
  undone from Versions.
- Extension points built: `previewers` (by extension or MIME type; a
  plugin naming the file's extension wins over one matching only its
  MIME type, then the first enabled plugin wins, and any plugin wins over
  the built-in preview; `edits = true` lets one save new revisions) and
  `themes` (stylesheets of custom properties), and `templates` (the New
  menu lists **New Markdown note** and so on; the app copies the file
  into the folder on screen under the name the user picks, encrypted like
  any upload, and opens it). When more than one plugin, or a plugin and
  the built-in preview, can show a file, the preview offers **Open with**;
  the choice is kept per extension in the browser. `options` (at most
  16, each an on/off switch or up to 12 choices) appear in Settings under
  the plugin while it is on; the app draws them, so a plugin needs no
  settings page of its own.
- The operator enables a plugin for the instance; each user can turn a
  web plugin off and pick a plugin theme in Settings (kept in the
  browser's local storage).
- A web plugin sees the plaintext of the file it shows and could
  navigate itself elsewhere with it. That is why packages come only
  from repositories the operator trusts, with signed indexes.

## Security summary

- Signed indexes, pinned hashes, permission consent at install and on
  update.
- Server plugins are sandboxed WASM with explicit host functions and
  resource limits.
- Web plugins never share the app's origin and get plaintext only for
  a file the user opened with them.
- Nothing about plugins changes the Proton endpoints; the conformance
  suite runs without plugins.

## Build order

1. Done: repository format, `psh plugin keygen|pack|sign`, CLI
   install/list/remove/update, the `plugins` table. Tests against a
   local fixture repository.
2. Done: web half: serving, the sandboxed host in the app, previewers,
   saving new revisions, and themes.
3. Done: server halves with wasmi: `EventSink`, `events`, `kv`, `http`,
   `schedule`, settings (`psh plugin config`, the dashboard's Settings).
4. Done: the dashboard's plugin page (the store). Still open: plugin
   routes and dashboard cards.
5. The official repository, `axion-official-plugins`: viewers, editors,
   themes, and the `ntfy-notify` server plugin.

## Ideas for the official repository

Server (metadata only):

- Notifications to ntfy, Gotify, Matrix, Discord or a webhook: share
  received, quota at 90 %, backup failed, sign-in from a new device,
  invite accepted.
- Weekly usage report by mail.
- Backup targets: copy `psh backup` output to S3, SFTP, rclone or restic.
- Replicate blobs to a second S3 bucket.
- Security: CrowdSec or fail2ban bridge on throttle events, country
  block for sign-in, alerts on bursts of failed sign-ins.
- Sign-up gates: email domain allowlist, admin approval queue.
- Mail import from IMAP or POP3 (the `MailSource` adapter in
  ARCHITECTURE.md).
- Uptime heartbeat (Uptime Kuma push), audit log export to Loki or a
  SIEM.
- Cleanup policies: empty Trash after N days, keep the last N versions.

Web (client side, sees plaintext):

- Viewers: Markdown, code with highlighting, CSV/TSV as a table, EPUB,
  CBZ/CBR comics, HEIC and RAW photos, glTF/STL models, archive listing
  with single-file extract.
- Editors: Markdown and text editor saving new revisions, image crop
  and rotate, PDF annotate and sign.
- Media: music player with playlists and albums from tags, subtitles
  (.srt/.vtt) for videos.
- Photos: map from EXIF GPS, duplicate finder (perceptual hash),
  on-device object tagging with tags stored encrypted.
- Full-text search for text and PDF, indexed in the browser and synced
  encrypted through `axion/v1/search-indexes`.
- Themes, and a notes app on top of Drive files.
