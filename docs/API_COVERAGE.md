# API coverage

Endpoints the SDK (`proton-sdk` / `proton-drive-rs`) calls, and their
state here. The list was written against 0.13; the conformance suite now
runs against 0.19. Paths are relative to the base URL. ✅ implemented and covered by
conformance tests, ⬜ not yet.

A request no route matches answers HTTP 404 with code `404`, whatever its
headers; a matched route without `x-pm-appversion` answers 400 / `5002`.
Only misses under an API prefix (`core/`, `drive/`, `x/` and the like) are
logged as unimplemented endpoints; others, mostly scanners, log at debug.

## Auth — M1

| Endpoint | State |
|---|---|
| `POST auth/v4/info` | ✅ 429 after 120 handshakes a minute from one address |
| `POST auth/v4` | ✅ 429 with `Retry-After` after repeated wrong passwords |
| `POST auth/v4/2fa` (TOTP) | ✅ wrong codes count toward the same throttle; an unused recovery code also answers |
| `GET auth/v4/scopes` | ✅ |
| `POST auth/v4/refresh` | ✅ |
| `DELETE auth/v4` | ✅ |
| `GET auth/v4/modulus` | ✅ Proton's modulus, or the instance's own (`auth.srp_modulus`) |
| `GET auth/v4/sessions` | ✅ the user's live sessions; extension fields `LastActivityTime`, `AppVersion`, `UserAgent`, `Current` |
| `DELETE auth/v4/sessions/{uid}` | ✅ only the user's own sessions; 404 otherwise |
| `DELETE auth/v4/sessions` | ✅ every session but the asking one |

## Core — M1

| Endpoint | State |
|---|---|
| `GET core/v4/users` | ✅ |
| `GET core/v4/addresses` | ✅ |
| `GET core/v4/addresses/{id}` | ✅ |
| `GET core/v4/keys/salts` (`locked` scope) | ✅ |
| `GET core/v4/keys/all?Email=` | ✅ |
| `PUT core/v4/users/password` (unlock password changes) | ✅ SRP proof again after `auth/v4/info`; TOTP code when enabled; counts toward the sign-in throttle |
| `PUT core/v4/keys/private` (`password` scope) | ✅ `KeySalt`, every `UserKeys` entry and `Auth` verifier in one transaction; the user's other sessions end |
| `GET core/v4/settings` | ✅ `Email`, `Password.Mode` and `2FA` only; extension `2FA.RecoveryCodesLeft` |
| `POST core/v4/settings/2fa/totp` (`password` scope) | ✅ base32 `TOTPSharedSecret` checked against `TOTPConfirmation`; returns ten one-time `TwoFactorRecoveryCodes`, stored hashed |
| `PUT core/v4/settings/2fa/totp` (`password` scope) | ✅ turns the authenticator app off and drops the recovery codes |

The SDK has no call for the password change, so
`crates/psh-conformance/tests/password.rs` drives both routes over the
SDK's HTTP client and checks the result through SDK sign-in and key
unlock. Address keys open through tokens encrypted to the user key, so
only user keys are re-locked; `Keys` and `OrganizationKey` are not read.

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
| `POST drive/volumes/{vid}/revisions/thumbnails` | ✅ |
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

No new endpoints. The Axion build of proton-drive-linux (the `axion`
cargo feature, packaged as `axion-drive-linux`) names a server with
`pdfs login --server <url>` or the login page's Advanced section; the
Proton build has neither, stores it with the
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
| `GET`/`POST drive/photos/volumes/{vid}/albums` | ✅ |
| `PUT`/`DELETE drive/photos/volumes/{vid}/albums/{lid}` (rename, cover, delete) | ✅ |
| `GET drive/photos/volumes/{vid}/albums/{lid}/children` | ✅ |
| `POST …/albums/{lid}/add-multiple`, `…/remove-multiple` | ✅ |
| `POST drive/photos/volumes/{vid}/links/{lid}/favorite` (own photos) | ✅ |
| `PUT drive/photos/volumes/{vid}/links/{lid}/capture-time` (own photos; the SDK does not call it) | ✅ `CaptureTime` moves the photo in the timeline; the encrypted metadata is untouched |
| `POST`/`DELETE drive/photos/volumes/{vid}/links/{lid}/tags` | ✅ |
| `GET drive/photos/albums/shared-with-me` | ✅ |
| `POST drive/recently-accessed-items`, `POST drive/photos/recently-accessed-items` | ✅ |
| `PUT drive/photos/volumes/{vid}/links/transfer-multiple`, photo copy across volumes | ✅ |

Notes:

- `psh user create` makes the photos volume with the account (the
  provisioning tool holds the keys while it runs), because proton-drive-rs
  before 0.13 reads photos volumes but cannot create one. 0.13 creates it on
  the first photo upload (`the_first_photo_creates_the_photos_volume`). `psh user photos <name>` does the same later for an account made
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
- An album is a link of type 3 in the photos root with its own node key and
  hash key. Its link details carry the hash key in an `Album` block
  (`Locked`, `CoverLinkID`, `LastActivityTime`, `PhotoCount`) and no
  `Folder` block. Album names may repeat; only folders and files hold their
  name among siblings. Albums cannot be moved or copied.
- Adding a photo stores its name and node passphrase re-encrypted to the
  album key plus hashes under the album's hash key; the photo stays in the
  timeline and lists its albums in `Photo.Albums`. Outcomes are per photo
  (`1001`): `2500` already in the album, `2501` unknown, and `2000` with
  `Details.Missing` for a main photo whose related photos are neither sent
  nor in the album (related photos sent with it fail too). A locked album
  refuses the whole request (`2511`).
- Album children list main photos (related ones nested in
  `RelatedPhotos` when both are in the album) by `CaptureTime` or
  `AddedTime` (`Sort=Added`), newest first unless `Desc=0`, 500 per page
  after `AnchorID`; `Tag` filters. `IsChildOfAlbum` is true for a photo
  that lives in the album itself. Trashed photos drop out of listings and
  `PhotoCount`; removing the cover photo clears the cover.
- A photo from another volume (a shared album) is copied with
  `POST volumes/{vid}/links/{lid}/copy` and a `Photos` block: its content
  hash under the new parent's hash key and its related photos, which are
  copied with it (`2000` with `Details.Missing` when one is left out). The
  parent is the timeline root or an album; copied into an album, the photo
  lives in it. Favorites are not copied.
- Deleting an album that holds photos of its own is `200302` with
  `Details.ChildLinkIDs` (main photos only) unless `DeleteAlbumPhotos=1`,
  which deletes them with it. A hidden album's photos are first taken out
  of it, as `remove-multiple` would, so they go back to the timeline (or
  another hidden album) and a plain delete succeeds.
- `transfer-multiple` moves photos of the volume under a folder, usually
  out of an album into the timeline, with name, passphrase and hashes
  re-encrypted. Outcomes are per photo (`1001`): `2000` for a stale
  `OriginalHash` or a main photo without its related photos (which fail
  too), `2511` for a photo already there, `2500` for a name taken.
- The timeline lists only photos in the volume's root folder.
- Members of a share on an album list its photos and read each one through
  the album: parented to it, with the name and passphrase the album key
  opens. Such photos are read-only for them.
- `favorite` tags a main photo and its active related photos; on a related
  photo it is `2511`, and with `PhotoData` (a photo from someone else's
  volume) `2511`. `tags` refuses `Favorite` (`2001`) and a tag the
  photo already has (`2500`); removal ignores missing tags.
- Recently-accessed reports (at most 50 items) are checked and dropped:
  nothing lists recent items yet.
- `Album.Hidden` in link details is the album's real flag, set through
  Axion's `hidden-albums` extension (see below). Upstream reports it but
  has no request that sets it. A hidden album and the photos that live in
  it are left out of the album list, folder children, the trash listing
  and its emptying. Their events read as `Delete`, and showing them again
  records `Create`. By ID they still open: link details, album children,
  revisions, blocks, thumbnails, restore and delete. `duplicates` still
  matches a hidden photo under its timeline name. Adding a hidden photo to
  an album that is shown is refused per photo (`2511`). Sharing a hidden
  album or photo is refused (`2511`).
- Restoring a trashed photo that lives in an album puts it back into the
  album.

## Sharing and public links — M7

| Endpoint | State |
|---|---|
| `POST drive/volumes/{vid}/shares` (standard share on a node) | ✅ |
| `GET drive/shares/{sid}` for members (own `AddressID`, composed `Passphrase`) | ✅ |
| `GET drive/volumes/{vid}/links/{lid}/context` for members | ✅ |
| `Sharing` and `Membership` blocks on link details | ✅ |
| Member reads: link details, children, revisions, blocks, thumbnails, folder size | ✅ |
| `GET`/`POST drive/v2/shares/{sid}/invitations`, `PUT`/`DELETE …/{iid}` | ✅ |
| `GET drive/v2/shares/{sid}/members`, `PUT`/`DELETE …/{mid}` | ✅ |
| `GET`/`POST drive/v2/shares/{sid}/external-invitations`, `DELETE …/{iid}` | ✅ (stored only) |
| `GET drive/v2/shares/invitations` (honours `ShareTargetTypes[]`), `GET …/{iid}`, `POST …/{iid}/accept`, `…/reject` | ✅ |
| `GET drive/v2/user-link-access` (invitations to a link or its ancestors; `ContextShare` always null) | ✅ |
| `GET drive/v2/sharedwithme` | ✅ |
| `GET drive/v2/volumes/{vid}/shares` (shared by me) | ✅ |
| Member writes (editors uploading, renaming, moving, trashing) | ✅ |
| Volume events for members (`events/latest`, `v2/…/events/{cursor}`) | ✅ |
| `DELETE drive/shares/{sid}` (`Force`), `PUT drive/shares/{sid}/editors-can-share` | ✅ |
| `GET`/`POST drive/shares/{sid}/urls`, `PUT`/`DELETE …/{urlid}` | ✅ |
| Visitor `GET drive/urls/{token}/info`, `POST drive/urls/{token}/auth` | ✅ 429 with `Retry-After` after repeated wrong passwords |
| Visitor reads: `drive/unauth/v2/volumes/{vid}/links`, `…/folders/{lid}/children`, `…/files/{lid}/revisions/{rid}`, `drive/unauth/volumes/{vid}/thumbnails` | ✅ |
| Visitor writes: `drive/unauth/v2/volumes/{vid}/folders`, `…/links/{lid}/rename`, `…/files`, `…/files/{lid}/revisions` (`POST`, and `PUT`/`DELETE …/{rid}`), `…/links/{lid}/revisions/{rid}/verification`, `…/delete_multiple`, `…/remove-mine`, `drive/unauth/blocks` | ✅ |
| `GET drive/v2/shared-bookmarks`, `POST`/`DELETE drive/v2/urls/{token}/bookmark` | ✅ |
| Shared albums: listing, album children for members | ✅ |
| Saving photos from a shared album (copy, `transfer-multiple`) | ✅ |

Notes:

- A standard share (type `2`) sits on a node below a volume's root; a node
  has at most one, and the root folder cannot be shared (`2511`). Creating
  it appends an update event for the node. Deleting the node for good
  deletes the share, its members and invitations.
- The server splices OpenPGP key packets, without any cryptography:
  - `GET shares/{sid}` for a member answers with the member's `AddressID`
    and a `Passphrase` of `[first key packet of SharePassphrase, member's
    KeyPacket, encrypted data]`. The first packet is the one for the shared
    node's key, which admins need to recover the session key.
  - A shared node's `NodePassphrase` and `Name` get the share's
    `PassphraseKeyPacket` / `NameKeyPacket` after their own packets, for
    everyone, so the share key opens them.
  - For a member the shared node has `ParentLinkID: null`.
  - The invitation details' `Share.Passphrase` is `[KeyPacket, data]` and
    `Link.Name` is `[NameKeyPacket, data]`.
- A member reaches the shared node and everything below it on the owner's
  volume, and nothing else: other links are left out of link details or
  answer `2501`, like another user's volume. Role: viewer `4`, editor `6`,
  admin `22`; `Membership.Permissions` and `Link.DirectPermissions` carry it
  on the shared node.
- A member reads the owner's volume events, filtered to their reach: a
  change to a link they reach now, or to a link since deleted whose parent
  at the time they reach. The cursor moves past the events left out, so a
  page may be empty with a new cursor. The shared node's events carry no
  parent. Reach is judged on the tree as it is at the read, so a link moved
  out of a shared folder is not reported to its members; their apps keep it
  until they next list the folder.
- `DELETE shares/{sid}` deletes a standard share; owner and admins only.
  Without `Force=1` a share that still has members, invitations, external
  invitations or a public link answers `2005`; with it they all go. Either
  way an update event for the node follows. The SDK's `unshare_node`
  always forces.
- `EditorsCanShare` is on `GET shares/{sid}` and set with
  `PUT shares/{sid}/editors-can-share` (`{"Value": bool}`) by the owner or
  an admin. While it is on, editors may invite (up to editor), withdraw
  invitations and manage the public link, like admins; changing or
  removing members and the setting itself stay with admins.
- Admins (the owner, or members with `22`) invite, change and remove;
  anyone in the share lists invitations and members; a member may remove
  their own membership (leave). Grants above the caller's role are `2011`.
  Invitees must be an enabled address of another user here (`2501`
  otherwise); inviting someone already invited or a member is `2500`.
  Signatures are stored as sent; the server cannot check them without the
  share's session key.
- Editors and admins write below the shared node: create folders, upload
  files and revisions, rename, move within their reach, copy out, delete
  drafts and trash. Viewers get `2011`, and so does a member renaming,
  moving or trashing the shared node itself. Moves out of reach are `2501`.
  What members add counts against the owner's quota; what they trash goes
  to the owner's trash, which only the owner lists, restores and empties.
- External invitations are kept so that admins see them; this server sends
  no email, and an address with an account here must be invited directly.
- `v2/sharedwithme` lists memberships whose node is active, oldest first,
  150 per page after `AnchorID`. Shared by me lists standard shares with a
  member, pending invitation or public link; an abandoned share stays on the node
  (`Sharing` remains, as upstream) but leaves the listing.
- Incoming invitations come in one page.
- Public links: one per share, made by admins. Permissions `4` or `6`,
  `Flags` `2` or `3` (legacy links are refused), a 16-byte
  `SharePasswordSalt`, one SKESK as `SharePassphraseKeyPacket`, and an SRP
  verifier over a modulus this server knows (`SRPModulusID` from
  `auth/v4/modulus`, or Proton's). `ExpirationTime` must lie ahead; `null` on update
  clears it. `PublicUrl` is `<server.public_url>/urls/{token}`, or built
  from the request's host. Tokens are 19 characters of `[A-Z0-9]`.
  `GET /urls/{token}` serves the web client's link page, so the URL opens
  in a browser; the password after `#` never reaches the server (see
  `docs/WEB.md`). With browser assets installed, `GET /web/pdfjs/*` serves
  the viewer modules, fonts, character maps and image decoders for local PDF rendering.
  `GET /web/plugins.json` lists the enabled web plugins, and
  `GET /web/plugins/{id}/{version}/web/*` serves their files with a
  sandboxing Content Security Policy (docs/PLUGINS.md). Neither is a Proton
  endpoint; the SDK never calls them. The dashboard's plugin store routes
  (`/admin/plugins*`, operator token only, docs/PLUGINS.md) are not either;
  `tests/plugin_store.rs` drives them.
- The visitor's `urls/{token}/info` opens an SRP handshake on the link's
  verifier (`SRPSession` names it, five minutes); `auth` answers a
  session (`UID`, `AccessToken`, one hour, no refresh token) and the share
  with `SharePassphrase` as `[SharePassphraseKeyPacket, data]`. Unknown,
  expired or removed links are `2501`; a wrong password is `8002`.
  Updating a link ends its visitor sessions.
- Visitor sessions read the shared node and below through
  `drive/unauth/`, as members do, with `ParentLinkID: null` on the shared
  node. On a viewer link (`4`) they change nothing.
- On an editable link (`6`) visitors create folders, upload files and
  revisions, and rename below the shared node through the same paths under
  `drive/unauth/`; renaming the shared node itself is `2011`. They have no
  address: `SignatureEmail`, `SignatureAddress`, `NameSignatureEmail` and
  the blocks request's `AddressID` must be null (`2001` otherwise), and the
  server stores no signer, so clients verify those signatures with node
  keys (name and passphrase with the parent's, content and xattr with the
  file's). Photo attributes are refused. What they add counts against the
  owner's quota.
- `remove-mine` deletes, without the trash, nodes the visitor's own
  session created within the last hour: folders only when empty, files only
  when every revision is theirs. Anything else answers per link with an
  error. Members and owners use trash instead.
- Bookmarks are per user and link; the listing composes `SharePassphrase`
  as for visitors and `Name` as `[NameKeyPacket, data]`. Removing the link
  removes its bookmarks.

## Axion's own API (`axion/v1`)

Not part of the Proton API, and no Proton endpoint lives here. Apps call it
only through [axion-client](https://github.com/narrrl/axion-client). The
same endpoints answer under the old `x/v1/` prefix for one release, with a
`Deprecation: true` header and a `Link` to their `axion/v1` path.

| Endpoint | State |
|---|---|
| `GET axion/v1/server` (unauthenticated, no app version) | ✅ product, version, instance name, own modulus key, public-link origin |
| `GET axion/v1/capabilities` | ✅ `Proton` and `Axion` feature lists; flat `Features` kept for old apps |
| `GET axion/v1/instance` (unauthenticated) | ✅ name, announcement and trash retention from the dashboard settings or the config file |
| `PUT axion/v1/account/profile` | ✅ |
| `POST axion/v1/sessions/fork` (`x-pm-uid` and `RefreshToken` of the parent) | ✅ a new session; the parent's refresh token stays valid and its lifetime is extended. The web app's "Keep me signed in" |
| `POST axion/v1/signup/check`, `POST axion/v1/signup` (unauthenticated) | ✅ one-time invites from `psh invite create`; failures count toward the sign-in throttle |
| `GET axion/v1/search-indexes`, `GET`/`PUT`/`DELETE axion/v1/search-indexes/{name}` | ✅ |
| `GET axion/v1/events/stream?Volumes=…` (server-sent events) | ✅ |
| `GET axion/v1/mail/mailboxes`, `GET axion/v1/mail/messages?Mailbox=&Page=&PageSize=` | ✅ |
| `GET`/`PUT`/`DELETE axion/v1/mail/messages/{id}`, `GET axion/v1/mail/messages/{id}/body` | ✅ |
| `PUT axion/v1/photos/volumes/{vid}/albums/{lid}/hidden` | ✅ `{"Hidden": bool, "SkipBlocked"?: bool}`; moves the album's photos in or out of the timeline in one transaction; `Skipped` lists photos `SkipBlocked` left in the timeline |
| `GET axion/v1/photos/volumes/{vid}/albums/hidden?AnchorID=` | ✅ the hidden albums, in the album list's shape |
| `GET axion/v1/volumes/{vid}/trash/hidden?Page=&PageSize=` | ✅ trashed photos of hidden albums, in the trash listing's shape |
| LMTP on `mail.lmtp_listen` (not HTTP; for the mail transfer agent) | ✅ |
| `GET healthz` | ✅ |
| `GET metrics` (metrics listener only) | ✅ |
| `GET admin/`, `GET admin/traffic`, `GET admin/diagnostics` (opt-in loopback metrics listener) | ✅ |
| Operator routes under `admin/` (token): accounts, sessions, invites, audit log, health, configuration; also on the API listener with `metrics.dashboard_public` | ✅ |
| `GET`/`PUT`/`DELETE faults` (metrics listener, `metrics.fault_control` only) | ✅ |

Notes:

- `/metrics` is served only on `metrics.listen`, a separate listener, never
  on the API port. Labels are route templates, status and Proton code, so
  they carry no IDs or names; `metrics.rs` in the conformance suite checks
  that SDK traffic shows up there and that the API port does not serve it.
- The operator dashboard uses the same bounded request registry as Prometheus
  and displays redacted system counters. The loopback listener serves the
  page and JSON reads, and the conformance suite generates their traffic
  through the native SDK. See [operator setup](ADMIN.md).
- `/faults` is not part of any Proton API and no SDK calls it; it is for
  whoever drives a test. `fault_control.rs` switches faults on and off
  under a signed-in SDK client and checks the routes are absent unless
  configured, and never on the API port.
- The SDK has no client for `axion/v1`; the conformance tests call these
  endpoints through its authenticated `ApiHttpClient`, as an app would.
- `x.account-profile` lets a full-scope session set its own user
  `DisplayName` with `PUT axion/v1/account/profile`. The updated name is visible
  through `GET core/v4/users`. An empty name clears the override. The
  extension conformance tests drive the write and read through the SDK.
- Sign-up through an invite: the client generates the user key locked with
  `bcrypt(password, KeySalt)`, the address key with its token and
  signature, and the SRP verifier over `auth/v4/modulus`, then posts them to
  `axion/v1/signup`. The server checks their shape, creates the account as
  `{Username}@{instance.domain}` with the invite's quota, and marks the
  invite used, in one transaction. `crates/psh-conformance/tests/signup.rs`
  signs in to the new account with the SDK.
- Hidden albums (`x.hidden-albums`, contract in [AXION.md](AXION.md#hidden-albums)):
  hiding moves each photo of the album out of the timeline into the album,
  under the name and passphrase its album entry holds, and keeps its
  timeline entry for showing it again. A photo added to a hidden album
  moves the same way, and one removed from it goes back. Hidden wins: a
  hidden photo leaves every album that is shown. A shared album, or one
  holding a shared photo, cannot be hidden. `hidden_albums.rs` drives this
  through the SDK: a fresh client finds the album and photo in no listing,
  downloads the photo by ID through the album's key, and sees `Delete`
  events for both. With `SkipBlocked`, a photo with a public link stays in
  the timeline and comes back as `Skipped` with reason `shared`, while the
  rest is hidden.
- Mail (`x.mail`): a transfer agent delivers over LMTP; the server
  encrypts each message to the recipient address's primary key and stores
  it in the inbox. A listing carries `ID`, `AddressID`, `Mailbox` (0 inbox,
  1 archive, 2 spam, 3 trash), `Seen`, `Flagged`, `ReceiveTime`, `Size` and
  `Header`, an armored OpenPGP message of a JSON header summary. The body
  endpoint returns `Data`, base64 of a binary OpenPGP message holding the
  message exactly as received. `PUT` sets any of `Mailbox`, `Seen` and
  `Flagged`; `DELETE` removes for good. Bodies count against the quota.
  `crates/psh-conformance/tests/mail.rs` delivers over LMTP and opens both
  parts with the address key the SDK unlocks.
- Search indexes are opaque, client-encrypted blobs, at most 32 MiB each
  and 16 per user (`MaxSize` and `MaxCount` in the listing). The content
  travels base64 in `Data`. A `PUT` carries the `Revision` the client last
  read (0 to create); any other value is `2000`, and so is a `DELETE` with
  a stale `?Revision=`. Names are 1 to 64 of `A-Z a-z 0-9 . _ -` and are
  visible to the server, so clients should pick generic ones. A replaced or
  deleted index's blob goes to the orphan sweep.
