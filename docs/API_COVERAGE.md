# API coverage

Endpoints the SDK (`proton-sdk` / `proton-drive-rs` 0.12.x) calls, and their
state here. Paths are relative to the base URL. ✅ implemented and covered by
conformance tests, ⬜ not yet.

## Auth — M1

| Endpoint | State |
|---|---|
| `POST auth/v4/info` | ✅ |
| `POST auth/v4` | ✅ |
| `POST auth/v4/2fa` (TOTP) | ✅ |
| `GET auth/v4/scopes` | ✅ |
| `POST auth/v4/refresh` | ✅ |
| `DELETE auth/v4` | ✅ |
| `GET auth/v4/modulus` | ✅ |

## Core — M1

| Endpoint | State |
|---|---|
| `GET core/v4/users` | ✅ |
| `GET core/v4/addresses` | ✅ |
| `GET core/v4/addresses/{id}` | ✅ |
| `GET core/v4/keys/salts` (`locked` scope) | ✅ |
| `GET core/v4/keys/all?Email=` | ✅ |

## Drive tree and events — M2

| Endpoint | State |
|---|---|
| `GET drive/volumes`, `POST drive/volumes`, `GET drive/volumes/{vid}` | ✅ |
| `GET drive/v2/shares/my-files`, `GET drive/shares/{id}` | ✅ |
| `GET drive/volumes/{vid}/links/{lid}/context` | ✅ |
| `POST drive/v2/volumes/{vid}/links` (batch details) | ✅ |
| `GET drive/v2/volumes/{vid}/folders/{lid}/children` | ✅ |
| `POST drive/v2/volumes/{vid}/folders` | ✅ |
| `POST drive/v2/volumes/{vid}/links/{lid}/checkAvailableHashes` | ✅ |
| `PUT …/links/{lid}/rename`, `PUT …/links/{lid}/move`, `PUT drive/volumes/{vid}/links/move-multiple` | ✅ |
| `GET drive/volumes/{vid}/events/latest`, `GET drive/v2/volumes/{vid}/events/{cursor}` | ✅ |

Notes:

- Sibling names are unique per folder by `Hash` among drafts and active
  links; a clash is `2500` with `Details.ConflictLinkID`.
- A stale `OriginalHash` on rename or move is `2000`, which makes the SDK
  refetch and retry. Moving a folder into its own subtree is `2511`.
- Events: every change is written in the same transaction as its event.
  Create is `1`, move is `2`, rename is `3`. An unknown cursor answers
  `Refresh: true` with the latest `EventID`.
- Moving between shares (`NewShareID`) waits for sharing (M7).

## Files, revisions, blocks — M3

| Endpoint | State |
|---|---|
| `POST drive/v2/volumes/{vid}/files`, `…/files/small` (multipart) | ✅ |
| `GET/POST …/files/{lid}/revisions`, `…/revisions/small` (multipart) | ✅ |
| `GET/PUT/DELETE …/revisions/{rid}`, `POST …/revisions/{rid}/restore` | ✅ |
| `GET …/links/{lid}/revisions/{rid}/verification` | ✅ |
| `POST drive/blocks`, storage `BareURL` upload/download (`pm-storage-token`) | ✅ |
| `POST drive/v2/volumes/{vid}/delete_multiple` (drafts) | ✅ |
| `POST drive/volumes/{vid}/links/{lid}/copy` | ✅ |
| `POST drive/volumes/{vid}/thumbnails` | ✅ |
| `GET drive/volumes/{vid}/folders/{lid}/calculate-descendents-size` | ✅ |

Notes:

- A new file is a draft (link state `0`) until its first revision is
  sealed; drafts hold their name but appear in no listing and no event.
  A name held by a draft answers `2500` with `ConflictDraftRevisionID` and
  `ConflictDraftClientUID`, which lets the SDK delete its own stale draft
  and retry. A second draft revision on a file is the same `2500`.
- Storage URLs are `<base>/storage/blocks/{id}`, outside `drive/` and
  without session or app version. Grants last an hour. An expired grant
  or unknown block is HTTP 404 / `2501`, which makes the SDK fetch a fresh
  one; a forged one is 403 / `2011`.
- Uploads are checked against what `POST blocks` declared: size, SHA-256
  and the verifier token (`code XOR ciphertext prefix`, code = last 32
  bytes of the content key packet).
- Sealing requires every block stored, with indices contiguous from 1.
- Quota: sealed content plus all draft blocks must fit `MaxSpace`;
  otherwise `200001`.
- Restoring a revision is immediate and answers `1000` (Proton answers
  `202`; the SDK accepts both).
- Copies share block payloads with the original; used space still grows by
  the copied size, as on Proton.

## Trash and devices — M4

| Endpoint | State |
|---|---|
| `POST drive/v2/volumes/{vid}/trash_multiple`, `PUT …/trash/restore_multiple`, `POST …/trash/delete_multiple` | ✅ |
| `GET drive/volumes/{vid}/trash`, `DELETE drive/volumes/{vid}/trash` | ✅ |
| `GET/POST drive/devices`, `PUT/DELETE drive/devices/{id}` | ✅ |

Notes:

- Trashing marks one link (state `2`, `TrashTime`) and frees its name; its
  subtree keeps its own state and comes back with it. Restoring into a
  folder where the name was taken meanwhile is `2500` for that link.
- The batch endpoints answer `1001` with one response per link, like
  `move-multiple`. Trashing a trashed node or deleting an active one is
  `2511`.
- The trash listing pages with `Page` (0-based) and `PageSize` (default
  500), newest first, grouped by share with `ParentIDs` alongside.
- Emptying the trash is done before answering, so it answers `1000`
  (Proton answers `202` and empties in the background; the SDK accepts
  both).
- A device is a share of type `3` in the regular volume with its own root
  folder. Renaming one renames that root with empty `Hash` and
  `OriginalHash`; any other root rename with a hash is `2511`. `PUT
  devices/{id}` records `SyncState` and `LastSyncTime`; the deprecated
  `Share.Name` is never stored, so clearing it is a no-op.
- `links/{lid}/context` answers the device's share for links under a
  device.

## App wiring — M5

No new endpoints. proton-drive-linux names a server with `pdfs login
--server <url>` or the login page's Advanced section, stores it with the
session and resumes there. An end-to-end run (sign-in, mount, uploads,
revisions, rename, trash, cold remount, logout) passes against this
server. "Shared with me" stays unavailable until M7; see `FINDINGS.md`.

## Photos — M6

| Endpoint | State |
|---|---|
| `POST drive/photos/volumes`, `GET drive/v2/shares/photos` | ✅ |
| `POST drive/photos/volumes/{vid}/links` (photo details) | ✅ |
| `Photo` attributes on seals and small uploads | ✅ |
| `GET drive/volumes/{vid}/photos` (timeline) | ✅ |
| `POST drive/volumes/{vid}/photos/duplicates` | ✅ |
| Albums: `photos/volumes/{vid}/albums` CRUD, children, add/remove, transfer | ⬜ |
| Favorites and tags: `…/links/{lid}/favorite`, `…/links/{lid}/tags` | ⬜ |
| `photos/albums/shared-with-me`, `photos/recently-accessed-items` | ⬜ |

Notes:

- The SDK reads photos volumes but cannot create one, so `psh user create`
  makes it with the account (the provisioning tool holds the keys while it
  runs). `psh user photos <name>` does the same later for an account made
  before, given its password. `POST photos/volumes` takes the same keys
  over the API; a second one is `2500`.
- A photo is a file in the photos root. Sealing a revision with a `Photo`
  block records `CaptureTime`, `ContentHash`, `MainPhotoLinkID` and adds
  its `Tags`; a later revision replaces the first three and adds tags. On
  a regular volume the block is ignored. A main photo must be a sealed
  photo of the volume that is not itself related (`2501` or `2511`).
- Link details of a photo carry both `File` and `Photo`, on either links
  endpoint: upstream sends only `Photo` on the photos one, and the SDK reads
  `File` first.
- The timeline lists active main photos by `CaptureTime`, then upload
  order, newest first unless `Desc=0`; pages of `PageSize` (at most 500)
  continue after `PreviousPageLastLinkID`. `MinimumCaptureTime` and `Tag`
  filter. Related photos come with their main photo in `RelatedPhotos`.
- Duplicates are looked up by name hash among drafts and active files of
  the photos root, at most 150 per request.

## Sharing and public links — M7

See the endpoint list in the project plan; all ⬜. drive-linux calls
`GET v2/sharedwithme` on every mount, so it comes first.

## Extensions

| Endpoint | State |
|---|---|
| `GET x/v1/capabilities` | ✅ |
| `GET healthz` | ✅ |
