# Changelog

All notable changes to this project. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow
[Semantic Versioning](https://semver.org/). Until 1.0, a minor version may
change configuration or the database in ways that need a step on upgrade;
the notes say so.

## [Unreleased]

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

[Unreleased]: https://github.com/narrrl/proton-selfhosted/compare/v0.1.0...HEAD
[0.1.0]: https://github.com/narrrl/proton-selfhosted/releases/tag/v0.1.0
