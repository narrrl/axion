# Plugins

Plugins add features to an instance without forking it. Operators install
them from **repositories**: an official one run by the project, and any
others they choose to trust.

**Status.** Web plugins work: repositories, signing, the CLI, serving,
previewers, editors that save new revisions, and themes (build order
steps 1 and 2). Server halves (WASM)
are designed below but not built; a package with one is refused. The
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

[web]
entry = "web/index.html"
[[web.previewers]]
mime = ["text/markdown"]
extensions = ["md", "markdown"]
edits = true                 # the page may save new revisions
[[web.themes]]
name = "Nord"
css = "web/nord.css"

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
psh plugin config <id> [--set key=value]        (not built yet)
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
`plugin.update`, `plugin.enable`, `plugin.disable`, `plugin.remove`,
`plugin.repository.add` and `plugin.repository.remove`.

- Files are unpacked to `<data_dir>/plugins/<id>/<version>/`, through a
  staging folder, so a failed install leaves nothing behind.
- A `plugins` table records id, version, repository, enabled, the
  manifest, the permissions granted and the config (JSON);
  `plugin_repositories` the added repositories and their keys. `plugin_kv`
  (each plugin's own storage) comes with the server half.
- An update keeps the plugin's enabled state and settings and deletes the
  old version's files.
- An update that asks for new permissions waits for the operator to
  grant them; until then the old version keeps running.
- `psh diagnose` and the dashboard list installed plugins and versions.

## Server half

A new crate, `psh-plugins`, runs components with wasmtime against a WIT
world in `wit/axion.wit`. It sits behind a cargo feature, `plugins`.

Layering stays one-way: `psh-domain` gains an `EventSink` port that
services call after a write commits, with IDs and kinds only (never
plaintext). `psh-plugins` implements it; `psh-server` wires it in.

Events, first set: `link.created`, `link.trashed`, `link.deleted`,
`share.invited`, `share.accepted`, `public-link.created`,
`user.created`, `user.signed-in`, `user.sign-in-failed`,
`quota.threshold`, `backup.finished`, `backup.failed`,
`mail.received`, `job.failed`.

Host functions, each behind a permission:

| Permission | Gives |
|---|---|
| `events` | receive the events above |
| `kv` | the plugin's own key-value store |
| `http:<host>` | outbound HTTP(S) to that host only |
| `mail` | send system mail through the configured relay |
| `schedule` | run on a cron-like schedule |
| `routes` | endpoints under `/axion/v1/plugins/<id>/…`, called with the user's session |
| `admin` | a card on the dashboard, rendered from JSON |
| `stats` | the instance counters `psh diagnose` reads |

Rules:

- Hooks run after the commit, on a bounded queue. They never block a
  request and cannot fail one; a full queue drops events and counts it.
- Each call has a fuel limit, a memory cap and a timeout. A plugin that
  traps or times out repeatedly is disabled and shows up on the
  dashboard's health panel.
- No ambient authority: no file system, no sockets, no clock beyond
  what the host hands over.
- `axion/v1/capabilities` lists enabled plugins and their web entries, so
  apps can tell what an instance offers.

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
     size}, data: ArrayBuffer, theme: {scheme, tokens}}`
  3. page → app, optional: `{axion: 1, type: "error", message}`
  4. app → page, when the user switches light and dark or picks another
     theme: `{axion: 1, type: "theme", theme}`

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
  `themes` (stylesheets of custom properties). Planned: `open-with`
  actions, a settings panel, new-file templates.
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
3. `psh-plugins`: wasmtime, `EventSink`, `events`, `kv`, `http`,
   `schedule`. Measure the release build time and image size first;
   the live server is small.
4. Done: the dashboard's plugin page (the store). Still open: plugin
   routes and dashboard cards, which need step 3.
5. The official repository, `axion-official-plugins`: Markdown viewer
   and editor, CSV/TSV table viewer and Nord theme so far; an
   ntfy/webhook notifier (needs step 3) next.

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
