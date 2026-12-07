# Plugins (design, not built yet)

Plugins add features to an instance without forking it. Operators install
them from **repositories**: an official one run by the project, and any
others they choose to trust. This document is the design to agree on
before any code.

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

A plugin is one `.tar.zst` archive:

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
[[web.themes]]
name = "Nord"
css = "web/nord.css"

[config]                     # JSON Schema of the operator's settings
type = "object"
properties.topic = { type = "string" }
required = ["topic"]
```

The server refuses a package whose `api` it does not support, so a
plugin never runs against host functions that changed under it.

## Repositories

A repository is a static HTTPS directory:

```
index.json        every plugin and version, with sha256, size, api, permissions
index.json.sig    Ed25519 signature of index.json
ntfy-notify-0.1.0.tar.zst
...
```

- The official repository's public key is compiled into `psh`; other
  repositories are added with their key:
  `psh plugin repo add <url> --key <base64 public key>`.
- A package installs only when the index signature checks out against
  the repository's key and the package's SHA-256 matches the index.
- `psh plugin sign <dir>` builds `index.json` from the packages in a
  directory and signs it, for repository maintainers. The secret key
  stays with the maintainer, never on the instance.
- Any static host works: Gitea/GitHub pages, S3, a plain web server.

## Operator flow

The CLI and the dashboard (`/admin/#/plugins`) call one service.

```
psh plugin repo add|list|remove
psh plugin search [text]
psh plugin install <id> [--version v]   shows the permissions, asks to confirm
psh plugin update [<id>]
psh plugin enable|disable|remove <id>
psh plugin config <id> [--set key=value]
```

- Files are unpacked to `<data_dir>/plugins/<id>/<version>/`.
- A `plugins` table records id, version, repository, enabled, the
  permissions granted and the config (JSON). `plugin_kv` holds each
  plugin's own storage. Both get a migration for SQLite and PostgreSQL.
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
| `routes` | endpoints under `/x/v1/plugins/<id>/…`, called with the user's session |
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
- `x/v1/capabilities` lists enabled plugins and their web entries, so
  apps can tell what an instance offers.

## Web half

- `psh` serves a plugin's `web/` at `/web/plugins/<id>/<version>/` with a
  strict CSP.
- The app loads it in an iframe with `sandbox="allow-scripts"`, so it
  runs at an opaque origin: no cookies, no storage of the app, no access
  to tokens or keys.
- The app and the plugin talk over `postMessage` with a small typed API:
  `open(file)` hands over the decrypted bytes and metadata;
  `saveRevision(bytes)` asks the app to encrypt and upload a new
  revision, which the user confirms.
- Extension points: `previewers` (by MIME type or extension),
  `open-with` actions, `themes` (CSS custom properties only, no
  scripts), a settings panel, new-file templates.
- The operator enables a plugin for the instance; each user then turns
  on the web plugins they want in Settings.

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

1. Repository format, `psh plugin sign`, CLI install/list/remove, the
   `plugins` table. Tests against a local fixture repository.
2. Web half: serving, the sandboxed host in the app, previewers and
   themes. Needs no wasmtime.
3. `psh-plugins`: wasmtime, `EventSink`, `events`, `kv`, `http`,
   `schedule`. Measure the release build time and image size first;
   the live server is small.
4. Plugin routes, dashboard cards and the dashboard's plugin page.
5. The official repository, `axion-plugins`, with a Markdown
   viewer/editor, a theme and an ntfy/webhook notifier.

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
  encrypted through `x/v1/search-indexes`.
- Themes, and a notes app on top of Drive files.
