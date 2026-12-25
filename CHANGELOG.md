# Changelog

All notable changes to this project. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow
[Semantic Versioning](https://semver.org/). Until 1.0, a minor version may
change configuration or the database in ways that need a step on upgrade;
the notes say so.

## [Unreleased]

### Security

- rPGP 0.23 (was 0.21) for key provisioning, mail sealing and the web
  client. Its ml-dsa 0.1 fixes GHSA-hcp2-x6j4-29j7, GHSA-5x2r-hc65-25f9 and
  GHSA-h37v-hp6w-2pp8, all in the checks of post-quantum (ML-DSA)
  signatures. The conformance suite now runs against proton-sdk 0.18 and
  axion-client 0.3, which use the same rPGP.
- SQLite 3.54 or newer (through sqlx 0.9), which fixes CVE-2026-119375, and
  ed25519-dalek 3, whose curve25519-dalek 5 fixes RUSTSEC-2026-0620. CI now
  checks every dependency for known vulnerabilities.

### Added

- `POST drive/volumes/{vid}/revisions/thumbnails`, with which proton-sdk 0.18
  loads the thumbnails of up to 150 files at once. Without it such a batch
  failed for every file.
- Hidden albums (`hidden-albums`, docs/AXION.md): `PUT
  axion/v1/photos/volumes/{vid}/albums/{lid}/hidden` hides an album. Its
  photos move out of the timeline into it, and leave every album that is
  shown. No Proton listing, trash listing or event shows them, so official
  Proton apps don't either. Axion apps list them through
  `axion/v1/…/albums/hidden` and `axion/v1/volumes/{vid}/trash/hidden`
  and open them by ID. Showing the album again puts the photos back into
  the timeline, and so does deleting the album, unless another hidden
  album holds them. In the web app the Hidden button opens the section in
  one click, and its Trash lists trashed hidden photos to restore or
  delete. `Album.Hidden` in link details now reports the flag.
  `"SkipBlocked": true` hides an album even when some of its photos are
  shared or cannot move: those stay in the timeline, leave the album, and
  are listed in the reply. The web app sends it and says how many stayed.
  The database gains migration 0020.
- Server plugins (docs/PLUGINS.md, "Server half"): a package may carry a
  WebAssembly module that the server runs with wasmi. It receives instance
  events (`user.signed-in`, `user.sign-in-failed`, `user.created`,
  `share.invited`, `public-link.created`, `quota.threshold`,
  `mail.received`, `backup.finished`, `backup.failed`), keeps values
  (`kv`), runs on a schedule (`schedule`) and calls only the hosts it was
  granted (`http:<host>`). Events wait in a bounded queue and never slow
  a request; a plugin that fails five calls in a row is turned off and
  the dashboard says why. The database gains migration 0021.
- Web plugins can offer new-file templates (`[[web.templates]]`), listed
  in the New menu. When several plugins can show a file, the preview
  offers **Open with** and remembers the choice per extension.
- Web plugin options (`[[web.options]]`): on/off switches and choices
  each user sets in Settings → Plugins. The app keeps them in the browser
  and hands them to the plugin's page with the file, and again when they
  change.
- Plugin settings: `psh plugin config <id> [--set key=value]`, the
  dashboard's **Settings** button and `PUT /admin/plugins/{id}/config`
  check them against the manifest's `[config]` schema.
- Old versions of files can be cleaned up: `[versions] keep` keeps that
  many old versions per file, `[versions] retention` deletes older ones.
  The current version always stays.
- `PUT drive/photos/volumes/{vid}/links/{lid}/capture-time` (Proton's
  endpoint) moves a photo in the timeline. The web app's photo preview
  has **Change date**.
- Web plugins (docs/PLUGINS.md): `psh plugin` installs signed packages from
  the official repository or added ones; the web app previews files with
  them in a sandboxed frame and offers their colour themes. Users can turn
  plugins off in Settings. A plugin that names a file's extension wins
  over one that only accepts its MIME type. Maintainers use `psh plugin
  keygen`, `pack` and `sign`.
- Plugin editors: a previewer with `edits = true` can save the file as a
  new version through the preview's Save button or Ctrl+S, and closing
  asks before unsaved changes are lost.
- Plugin store: the dashboard's Plugins page browses the repositories,
  installs and updates plugins in the background with live progress
  (download, signature and hash check, unpacking), turns them on or off,
  removes them and manages repositories. Changes are in the audit log.
- Web app: "Keep me signed in" on the sign-in form. New tabs and windows of
  that browser open signed in, without the password or 2FA code, until the
  user signs out. Each tab forks its own session from one the browser
  keeps (`POST axion/v1/sessions/fork`), so tabs never sign each other out.

### Changed

- `sha1` 0.11, `sha2` 0.11, `hmac` 0.13, `getrandom` 0.4 and `base64` 0.23,
  the versions proton-sdk uses.
- The official plugin repository moved to
  `github.com/narrrl/axion-official-plugins`, and `plugins.official_url`
  now defaults to its GitHub address. The Gitea address keeps working as
  a mirror.

- A reload restores the session about twice as fast: signing keys unlock
  on first use, not on every page load, and a spinner replaces the
  sign-in form meanwhile.

### Fixed

- Block files (`FsBlobs`) survive a power cut right after the upload was
  confirmed: the directory is synced after the rename as well, not only the
  file.
- The web app deletes an album that holds photos of its own (copies from
  a shared album): it moves them to the timeline first, as Proton's apps
  do, instead of failing with `200302`.
- The web app adds a photo that lives in an album, such as a hidden one,
  to another album. It used to fail to decrypt the photo's name.
- A trashed photo that lives in an album (one copied from a shared album)
  can be restored. Restoring it used to fail with "the parent is not a
  folder".
- Moving rows onto a folder no longer shows the upload overlay.
- The preview's Share, Download and Save buttons keep their names on
  phones, where only their icons show.
- Double-clicking a file or folder opens it in every browser. The first
  click re-renders the list, and some browsers (Chromium 156) fired no
  double click on the new row.
- The bar of actions for selected items stays one row high, scrolling
  sideways when it does not fit, instead of wrapping and pushing the list
  down under the pointer.

## [0.1.0]

First public release.

### Server

- Speaks the Proton Drive API for apps built on `proton-sdk` and
  `proton-drive-rs`: SRP sign-in with two-factor, refresh and logout;
  account endpoints; the folder tree and its event stream (polled or pushed
  over SSE); block and small uploads, downloads, revisions, thumbnails,
  copies, folder sizes and quota; Trash and devices.
- Photos: a photos volume per account, timeline, related photos, duplicate
  detection, tags, favorites and albums, shared albums.
- Sharing between users with invitations, members and editors; public links
  with passwords, expiry and editor links; bookmarks.
- Mail received over LMTP and encrypted to its recipient on arrival.
- Metadata in SQLite or PostgreSQL; blocks on disk or in an S3-compatible
  bucket. `psh backup`, `psh restore` and scheduled backups.
- Sign-ups through one-time invites, sign-in throttling, event pruning,
  trash retention and runtime instance settings.
- Prometheus metrics, OpenTelemetry traces, fault-injection profiles and
  `psh diagnose`.
- An operator dashboard behind an operator token: traffic, health, accounts,
  invites and the audit log.
- Unknown paths answer 404; only misses under a Proton API prefix are logged
  as unimplemented endpoints.

### Web app (Axion)

- Browse, upload, download, rename, move, copy and trash, with versions,
  thumbnails, grid and list views, search over an encrypted local index and
  live updates.
- Previews for images, PDFs, text, audio and video. Any audio or video plays
  and seeks before it is fully downloaded, through range requests served by
  a service worker.
- Photos timeline, albums and uploads; Computers view.
- Share with people, Shared with me / by me, and public link pages,
  including editor links and Download all.
- Settings: display name, password, two-factor with recovery codes, signed-in
  sessions and storage usage.

### Known limitations

- Photos saved from a shared album are stored, but the SDK cannot open them
  yet.
- Listings show the encrypted size of a file, which is slightly larger than
  the original.

[Unreleased]: https://github.com/narrrl/axion/compare/v0.1.0...HEAD
[0.1.0]: https://github.com/narrrl/axion/releases/tag/v0.1.0
