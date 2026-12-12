# Findings

Things learned while building the server that matter beyond it: SDK
behaviour, performance, and changes the apps or `proton-sdk-rs` may want.
Newest milestone last. Each entry says where it was seen and what to do.

## SDK and protocol

### The SRP modulus must be signed by Proton's key

`proton-sdk` verifies the modulus from `auth/v4/info` against a Proton
signing key compiled into the SDK (`crypto/srp.rs`). A self-hosted server
cannot sign its own modulus, so it serves one of Proton's published, signed
moduli verbatim. The modulus is a public parameter; this gives Proton no
access to anything, and each user's verifier stays on the server.

proton-sdk 0.13 adds
`ProtonClientConfiguration::with_trusted_modulus_key`, checked at sign-in
and for public links, and this server can serve its own modulus
(`psh modulus generate`, `auth.srp_modulus`). Each verifier is computed over
N, so the server records the modulus per account and per public link, and
keeps Proton's for those made before the switch. Apps must be given the key,
or they refuse to sign in to accounts over the instance's modulus. A safe
prime of 2048 bits took between 10 seconds and 2 minutes on 8 cores.

### TLS accepts only publicly trusted certificates

The SDK uses reqwest with rustls and `webpki-roots`, with no pinning. Plain
`http://` works; self-signed certificates are rejected. Deployments need a
public certificate (the compose file puts Caddy in front).

proton-sdk 0.13 adds
`ProtonClientConfiguration::with_extra_root_certificate` for PEM roots on
top of the web PKI ones, so an instance behind a private CA works without a
public certificate once the apps expose the setting.

### No sign-up endpoint

The SDK has no account creation call, so accounts are provisioned by the
operator (`psh user create`), which generates keys with the SDK's own
derivation functions.

### Public-link URLs hard-code `drive.proton.me`

`proton-drive-rs` 0.12.11 builds bookmark URLs with a fixed host; links it
creates take the server's `PublicUrl`. 0.13 adds
`ProtonDriveClient::with_public_link_base` (see Sharing below).

### Apps have nowhere to store the server

Each app stores its own session struct; the shared `proton-auth-rs`
session module is deprecated in favour of `proton_sdk::login`, so the
server field belongs in each app, not in a shared crate. proton-drive-linux
(branch `feat/self-hosted-server`) adds `StoredSession.server`, absent for
Proton, and resumes a session only on the server it was made on. A stored
value that does not parse is an error, never a silent fallback to Proton,
which would hand one server's tokens to another. The `server_url` config
key only picks the server for the next sign-in.

### The SDK creates the volume itself

For a new account, `v2/shares/my-files` answers 2501. The SDK then builds all
key material and calls `POST volumes`, and reads `my-files` again. The server
never creates the volume on its own.

### The SDK cannot create a photos volume

`ProtonPhotosClient::get_photos_root` is read-only: on `2501` from
`v2/shares/photos` it reports "no photos volume", and nothing in
`proton-drive-rs` calls `POST photos/volumes` (C#
`GetOrCreatePhotosFolderAsync` is not ported). On Proton the web client
creates the volume; against this server nothing would. So `psh user
create` builds the photos volume's keys with the same SDK function that
makes My Files (`crypto::build_volume_creation_material`), and `psh user
photos` does it for older accounts with their password.

proton-drive-rs 0.13 ports it: `upload_photo` and
`ProtonPhotosClient::get_or_create_photos_root` create the volume when the
account has none, so a fresh Proton account used only from the apps gets
one too. Test: `the_first_photo_creates_the_photos_volume`.

### Error codes the SDK reacts to

- `2500` with `Details.ConflictLinkID`: name taken. `get_available_name`
  relies on `checkAvailableHashes` instead.
- `2000` on a stale `OriginalHash`: the SDK re-reads the node and retries the
  rename or move once.
- `2511`: incompatible state, for example a move into its own subtree.
- `2501` with HTTP 422: does not exist. Used for other users' resources too,
  so IDs cannot be probed.
- `move-multiple` answers `Code: 1001` with one `Response` per link.

### Sign-in throttling and HTTP 429

The SDK retries a 429 on its own and waits the `Retry-After` seconds, so a
throttled client slows down instead of failing at once. With retries off
(`RetryPolicy::disabled()`), `login::begin` reports a 429 as
`LoginError::Proton(ProtonError::Api)`, not `LoginError::Rejected`; apps that
show "wrong password" only for `Rejected` show a generic error for it, which
is right. Behind a reverse proxy the server must trust the proxy's
`X-Forwarded-For` (`server.trusted_proxies`), or every client shares the
proxy's address and one guesser locks out everyone on the per-address limit.

### Upload and download protocol details (M3)

- The SDK derives the verification code two ways: the block path asks
  `…/verification`, the small-upload path takes the last 32 bytes of the
  content key packet itself (`client.rs` `small_upload_body`). A server must
  make both agree; this one serves the packet tail from `verification`.
- An expired upload grant is only re-requested on HTTP 404 or code 2501
  (`is_expired_upload_token`). A 401 or 403 from storage ends the upload.
  Downloads accept 401, 403 and 404 as "expired" (`is_expired_block_url`).
- Small uploads are off by default (`with_small_file_upload`).
  proton-drive-linux and proton-stream turn them on, so a server for those
  apps needs `files/small` and `revisions/small`.
- The SDK recovers a stuck draft only when the conflict's `Details` carry
  `ConflictDraftRevisionID` and `ConflictDraftClientUID`, and only its own
  (matching client UID) unless told to override. Without those fields, an
  interrupted upload blocks its name until someone deletes the draft.
- Revision restore: the SDK treats both `1000` and HTTP `202` as success.
- `GET …/revisions/{rid}?NoBlockUrls=true` must not carry non-null fields the
  SDK's `BlockDto` requires; the SDK reads it with a block-less DTO for that
  reason. Listing pages are 50 blocks, fetched up to 6 at a time.

### Trash and devices (M4)

- Batch trash, restore and delete report per link only for links the
  server names in `Responses`; a link left out produces no outcome at all
  in `trash_nodes`, so a server must answer for every requested link.
- `enumerate_trash_node_uids` stops on a short page or on a full page with
  nothing new, so a server that ignores `Page` cannot loop it. It reads
  only `LinkIDs`; `ParentIDs` is optional.
- `empty_trash` accepts HTTP 202 as success because Proton empties
  asynchronously; a listing right after may still show links there.
- A device's name is its root folder's name, encrypted to the device's
  share key, so `enumerate_devices` needs `GET shares/{id}` for each
  device. Renaming re-encrypts under the current name's session key and
  sends empty `Hash`/`OriginalHash` to the normal rename endpoint; a
  server that requires a hash on every rename breaks device renames.
- Device roots are parentless links in the regular volume. Anything that
  assumes a volume has one parentless link (the My Files root) is wrong
  once devices exist; `links/{lid}/context` must name the device's share.

### proton-drive-linux against this server (M5)

An end-to-end run of `pdfs login --server`, `pdfs mount`, file operations,
a cold remount and `pdfs logout` passes: folders, small and block
uploads, revisions, renames, trash and downloads all round-trip, and
logout ends the session here (`DELETE auth/v4`). What it showed:

- A fresh account's first `GET v2/shares/my-files` answers 2501; the SDK
  then creates the volume. That is the intended path, not an error.
- The mount reads `v2/shares/photos` and `v2/sharedwithme` on start.
  Before M6 the photos root retried in the background; until M7 "Shared
  with me" fails with EIO. The rest of the mount is unaffected.
- The local-first queue folds a create, rename and move made before the
  upload drains into one upload, and drops a file deleted before it was
  sent, so few rename or move requests reach the server in a quick test.
- drive-linux trashes a folder's children before the folder, so the
  trash listing holds both, as it would on Proton.
- drive-linux's control socket lives under `XDG_STATE_HOME`. A long state
  path (over the 108-byte `sun_path` limit) makes `pdfs mount` fail with
  "path must be shorter than SUN_LEN". This is unrelated to the server,
  but anyone isolating a test instance in a deep temp directory hits it.

### Photos (M6)

- `upload_photo` uses the ordinary file endpoints (`v2/volumes/{vid}/files`
  and the block path, or `files/small`) on the photos volume; only the seal
  differs, with a `Photo` block. The content hash is
  `HMAC(root hash key, hex(SHA-1(plaintext)))`, so the server can find
  exact duplicates without seeing content.
- `find_duplicates` matches on name hash and content hash and ignores
  drafts and trashed links on its own; the server may send them.
- The SDK caches "no photos volume" per client. After `psh user photos`,
  apps see the new volume only with a new client (a fresh sign-in or
  restart).
- The SDK never sends `Desc`, `Tag` or `MinimumCaptureTime` on the
  timeline and pages on 500. It routes link details of photos through
  `photos/volumes/{vid}/links`.
- drive-linux reads the photos root and the album list on every mount, so
  albums were needed before its Photos folder is complete.
- `add_photos_to_album` looks up each photo's related photos and sends
  them along, so the server's `2000` + `Details.Missing` answer is only a
  backstop against other clients; a raw request is needed to test it.
- An album node is `NodeKind::Folder` with `Node::album` set. The SDK reads
  the album's hash key from the `Album` block, so an album sent with a
  `Folder` block and no `Album` one decrypts as a plain folder.
- `update_photos` with `Favorite` calls the `favorite` endpoint (body
  `{}`) and sends the other tags to `tags`; removing `Favorite` goes to
  `DELETE tags`. Favorite is per photo group, so the server tags the
  related photos too.
- `delete_album_saving_photos` first tries a plain delete and only acts on
  `200302`; when every photo lives in the timeline, as here, it is one
  request.

### Sharing (M7)

- **Renaming a shared node breaks its name for members** (fixed in
  proton-drive-rs 0.13).
  `ProtonDriveClient::rename_node` in 0.12.11 encrypts the new name under a
  fresh session key (the TS SDK reuses the name's session key). The share's
  `NameKeyPacket` then no longer opens the name, and a member's `get_node`
  fails with "Modification Detection Code error". Moving a shared node
  re-encrypts its name the same way. The server cannot repair this. The
  fix encrypts the new name under the session key recovered from the
  current name, for renames and moves alike; it matters on Proton too.
  Test: `members_read_a_shared_folder_renamed_by_its_owner`.
- `rename_node` refuses, client-side, to rename a node without a parent
  ("cannot rename the root node"), which is how a member sees the shared
  node. Members therefore never rename it; the server refuses anyway.
- Member uploads, renames and moves need nothing member-specific on the
  wire: the SDK reaches the parent's key through the member's share and
  signs with the member's own address.
- Public links: the visitor client takes only the token from a link's URL
  and sends everything to its configured base URL, so links made here open
  through any client pointed at this server, whatever `PublicUrl` says.
  `list_bookmarks`, though, rebuilds each URL as
  `https://drive.proton.me/urls/{token}` (`client.rs`), because the
  bookmarks answer carries only the token (upstream
  `BookmarkShareURLInfoResponseDto` has no URL). Bookmarks listed from a
  self-hosted server therefore show Proton's host. The SDK branch adds
  `ProtonDriveClient::with_public_link_base`; apps pointed at a
  self-hosted server should set it to that server's public origin.
- `create_public_link` decrypts nothing on the server's side and sends the
  SRP verifier over the modulus from `auth/v4/modulus`, which is the
  instance's current one; the link records its `SRPModulusID`, so visitors
  get the same group back from `urls/{token}/info`.
- `recover_message_session_key` reads only the first key packet of a
  message. The share passphrase a member reads must therefore keep the
  packet for the node key first, or admin members cannot re-share.
- A member resolves a shared node's key through its `v2/sharedwithme`
  index, not through `Link.Sharing.ShareID`, and re-pages the listing once
  on a miss.
- `ShareResponse.AddressID` is not optional in the Rust SDK (TS and C#
  allow null), so `GET shares/{sid}` must always name an address of the
  caller.
- Photos and albums shared with a user do not enter that index in 0.12.11,
  so that SDK cannot decrypt them. On the photos path a parentless node is
  opened with the caller's own photos share key (`resolve_parent_key_walk`
  with `for_photos`), and the drive path keeps only folder and file targets
  (`drive_items`), so a member of another user's album gets
  `failed to decrypt: missing key` on any photo in it. Listing works:
  `photos/albums/shared-with-me` and the album's children need no key.
  proton-drive-rs 0.13 indexes albums and photos from `v2/sharedwithme`
  as well and, on the photos path, opens a parentless node other than the
  own photos root with its membership share. This matters on Proton too,
  where shared albums fail the same way. With 0.13, saving photos from a
  shared album passes end to end
  (`a_member_saves_photos_from_a_shared_album`).
- Saving a photo from a shared album sends `Photos.RelatedPhotos: []` for
  a photo with no related photos. The server first refused that as an
  empty batch; an empty list is the normal case and only the upper bound
  applies.
- proton-drive-rs up to 0.13 never deleted a share or toggled
  `editors-can-share`, so an unshared node kept its share and `Sharing`
  block. The next release adds `unshare_node`, `editors_can_share` and
  `set_editors_can_share`.
- The SDK's entity cache kept a node's `is_shared` after `share_node`,
  so a node read before it was shared still read as unshared. The next
  release drops the cached node after `share_node`, `unshare_node` and
  `create_public_link`, as the TS SDK's `notifyNodeChanged` does. drive-linux polls
  events only for its own My Files and photos roots, but the SDK's
  `tree_event_scope_id` of a shared node names the owner's volume, so an
  app following a shared folder polls the owner's stream. The server serves
  it filtered to the member's reach.
- proton-drive-rs up to 0.13 has no visitor writes. The SDK branch adds
  `create_folder`, `rename_node`, `upload_file`, `upload_file_from`,
  `upload_new_revision` and `delete_nodes` (`remove-mine`) to
  `ProtonDrivePublicLinkClient`, signing as the TS SDK does for anonymous
  users: name and passphrase with the parent's node key, content, manifest
  and xattr with the file's own, every signer email null. Upload and seal
  share one block pipeline with the account client. The owner's client
  does not see a visitor's removal until it reads events or drops its
  cache.
- `invite_external_users` signs as the My Files address, `share_node` as
  the address of the node's context share.

### Photos can leave the timeline only by moving into an album

Upstream has no way to hide a photo. `TagType` is a closed enum with no
hidden tag, and `AlbumDto.Hidden` (`driveTypes.ts`) is returned but no
request sets it; `Locked` can only be set at creation. The timeline is the
children of the photos root, so the only lever is the album-only photo:
`transfer-multiple` with `ParentLinkID` set to an album (the spec says
"from and to albums", though the JS SDK only moves photos out). Things to
know before an app relies on it on proton.me:

- Favouriting a photo that is not in the timeline moves it into the
  timeline (`protonDrivePhotosClient.ts`, `favoritePhotos`).
- Deleting the album with `saveToTimeline` brings its photos back; with
  `force` it deletes them.
- What happens when an album-only photo is removed from its album is not
  documented. Move it first.
- proton-drive-rs has no call that transfers a photo into an album, only
  `save_photos_to_timeline`. Apps need one, built like its timeline path
  with the album's key and hash key.

An album entry made by `add-multiple` already holds the photo's name and
passphrase encrypted to the album key. That is everything an album-only
photo needs, so Axion moves photos into a hidden album without any client
crypto, and keeps the timeline entry to put them back
([AXION.md](docs/AXION.md#hidden-albums)). Official clients open such a
photo like any album-only photo; `hidden_albums.rs` downloads one through a
fresh SDK client.

Things apps need to know about hidden albums on Axion:

- Hiding is all or nothing per album. One photo that cannot move (it is
  shared, has no name hash, or its album name is taken in the album)
  refuses the whole hide. Gallery's sync only logs that refusal, so the
  album then reads as hidden in Gallery while the server still shows it.
  Apps should send `"SkipBlocked": true`, which hides the rest and lists
  the photos left in the timeline, and tell the user about them.
- A plain `DELETE` of a hidden album succeeds: the server first puts its
  photos back where they belong. Before this, the delete failed with
  `200302`, and `delete_album_saving_photos` could not recover, because
  `transfer-multiple` refuses to move a hidden photo.
- Nothing but `axion/v1/volumes/{vid}/trash/hidden` lists a trashed hidden
  photo. Gallery trashes photos but has no trash view, so the web app's
  hidden Trash is the only place to restore one.

## Performance

### Folder creation costs about 0.4 s in the client

Seen in M2 (debug build). `ProtonDriveClient::create_folder` spends about
0.4 s in client-side crypto; the server handles the request in 2–3 ms.
Creating 160 folders through the SDK took 82 s. The likely cost is node key
generation.

Worth profiling in `proton-drive-rs`, in release as well as debug, before
blaming the network for slow bulk folder creation in the apps.

### A small file costs five round trips on the block path

Seen in M3. The block path costs, per file: draft create, verification,
one `POST blocks` per batch of ready blocks, one storage POST per block,
and the seal: at least 5 round trips even for a tiny file. The
small-upload path is one request. For apps syncing many small files,
enabling small uploads is the single largest latency win.

### Load test: the client, not the server, sets the pace

`cargo run --release -p psh-conformance --example load` drives many
accounts at once through the SDK. 16 accounts on PostgreSQL, each making 4
folders of 20 files of 64 KiB, everything in one process on one machine:
17 operations a second; upload p50 0.9 s, p95 1.8 s; folder creation p50
0.55 s; listing p50 28 ms. The server's own time per request stays in
milliseconds; the SDK's per-file crypto and its five round trips per
upload dominate. Writers on different accounts no longer queue behind one
PostgreSQL lock (per-account advisory locks), so server-side contention is
not the limit at this scale; measure the client before the server.

## Robustness

### SDK futures overflow a 2 MiB stack in debug builds

Seen in M2. `get_node_path` and `get_node_by_path` overflow the default 2 MiB
test-thread stack in unoptimised builds; individual SDK futures are around
26–53 KB and nest deeply. About 3 MiB is enough. The multi-threaded runtime
does not help.

The conformance crate builds with `opt-level = 1` to avoid it. Debug builds of
the apps may hit the same overflow on threads with a small stack (spawned
threads, `spawn_blocking`, GTK callbacks). Options: `opt-level = 1` for the
SDK crates in the apps' dev profile, larger thread stacks, or boxing the
recursive futures in the SDK.

### The SDK retries a timed-out write, which can turn success into a conflict

Seen in M8 with the `stall` fault. proton-sdk 0.12.11 retries a failed send
when it is a timeout, a connect failure, or (for reads only) any request
failure (`is_retryable_error` in `http.rs`). A timeout is retried for writes
too. When the server applied a `POST` but answered after the client's
`request_timeout`, the retry hits the server's own result: creating a folder
comes back as `2500 AlreadyExists`, with `ConflictLinkID` naming the folder the
first attempt made. `faults.rs::a_timed_out_creation_still_creates_the_folder_once`
reproduces it with a 500 ms timeout and a 1.5 s stall.

The same happens on real Proton whenever a write is slow (large batches, a
loaded backend, a mobile link). Fixed in proton-sdk 0.13: a timed-out write
is no longer retried unless the connection was never made, so the app sees
the timeout and can check what happened. Block uploads, which are safe to
repeat, still retry. Apps should treat a timeout on a write
as "unknown outcome", and a `2500` right after a retry as possibly their own
change.

### A client that hangs up cancels the request on the server

Seen in M8. hyper drops a request's future when its client disconnects, so
the handler stops at its next `.await`. Each port method is one transaction,
so the database stays consistent, but a service that makes several calls can
stop between them: `SearchIndexService::put` writes the blob, then the row, so
a cancelled put can leave a blob nothing points to. `psh diagnose` shows such
leaks as blob store bytes above `blocks.bytes` plus index sizes. The request
log used to lose these requests entirely; it now counts them as status 499
("client closed request"). Long multi-step services should either finish in a
spawned task or record what to clean up before their first write.

### sqlx's `Any` driver and two SQL dialects

Seen in M8, adding PostgreSQL. sqlx 0.8's `Any` driver runs one statement
text on both backends, with these limits:

- PostgreSQL wants `$N` placeholders. SQLite accepts them too, so
  statements keep SQLite's `?` and are rewritten once per distinct text.
- `Any` decodes `bool` only from a real boolean column. Comparisons such
  as `state = 2` or `x IS NULL` return a boolean on PostgreSQL and an
  integer on SQLite, and PostgreSQL will not store a boolean in a `BIGINT`
  column. Booleans therefore stay integers 0/1 everywhere, written as
  `CASE WHEN … THEN 1 ELSE 0 END` where a comparison yields one.
- `SUM` of a `BIGINT` is `NUMERIC` on PostgreSQL, which `Any` cannot
  decode; sums are cast to `BIGINT`.
- `Any` has no unsigned integers; read `i64` and convert.
- SQLite-only syntax that PostgreSQL refuses: `INSERT OR IGNORE`,
  `a IS NOT ?` (null-safe comparison; `IS DISTINCT FROM` works in both),
  `GROUP BY` an output alias that shadows a column, and `rowid`.

## Browser SDK portability

- The published Rust SDK's reqwest client builder, Send futures and Tokio
  task APIs are native assumptions. A browser SDK needs Fetch, browser timers,
  and local async tasks. A separately buildable crypto crate would let the
  browser and native SDK share the same implementation in the meantime.
- rPGP 0.21's `wasm` feature is needed even with Web Crypto-backed randomness
  enabled. Its key and signature builders read the clock, which traps through
  `std::time::SystemTime` on `wasm32-unknown-unknown`.
- Browser storage requests can use the same-origin `/storage/blocks/` path
  from each advertised grant. This lets browser users reach a LAN or proxy
  origin even when `server.public_url` advertises a different host.
- Generating node keys unlocked, signing them, and locking only the serialized
  copy avoids repeated OpenPGP S2K derivations during creation. The browser
  keeps the original key in memory and sends the locked copy through the
  same wire fields.
- Each new file still costs about 400 ms of worker CPU before its first
  request: locking the node key and its subkey runs rPGP's default S2K twice
  (iterated and salted, count byte 224, 16 MiB of SHA-256 each). Uploads of
  many small files are bound by this, not by the server, which answers the
  whole create, block and commit sequence in about 30 ms. The node key
  passphrase is 32 random bytes, so a far lower count would lose nothing,
  but upstream clients use a high count and the browser keeps the default.

## Operator diagnostics

- PostgreSQL's default READ COMMITTED isolation gives each statement its own
  snapshot. Use a read-only REPEATABLE READ transaction when comparing
  diagnostics counters assembled from several queries.
- Clients see an operator quota change through their ordinary account quota
  read. Updates share the write lock with block reservations, so a client
  cannot reserve new blocks against the old quota after the change commits.

## Mail

- An address key from `core/v4/addresses` is enough to read mail sealed on
  the server: the SDK's `PrivateKey::decrypt_armored_message` and
  `decrypt_binary_message` open rPGP SEIPDv1 messages encrypted to the
  X25519 subkey, so apps need no new crypto to show received mail.
- `mail-parser` 1.0 requires Rust 1.98; the workspace pins 0.11 while the
  toolchain is 1.96.


### Browser media playback and revision manifests

The revision pages provide ordered ciphertext hashes before block download.
A browser can verify the signed thumbnail and block hash list first, then
authenticate each ciphertext against that list before releasing plaintext to
a media decoder. Anonymous sessions lack the address-key lookup available
to signed-in clients. Node-signed public revisions support the same early
verification. Owner-address-signed public media uses the complete public
download path with the SDK’s existing block checks.

### Browser relocation and PDF rendering

Moving or copying a shared Drive item must preserve its name and passphrase
session keys. Existing public links carry those session keys. The browser
uses the SDK’s passphrase packet rewrap and signs the destination name under
the recovered name session key.

A sandboxed iframe can disable the browser’s native PDF viewer. Rendering
decrypted bytes with a same-origin PDF.js worker avoids the plugin restriction
and lets the same document open from an account or a public share.

### Responsive browser transfers

A wasm worker that runs one command at a time freezes the page while one
large transfer runs. Splitting a transfer into one-block steps and queueing
interactive commands ahead of them keeps browsing responsive with no
shared-state concurrency in the wasm client. The SDK would benefit from
the same split: a block-level upload and download API that callers can
schedule themselves.

Uploaded thumbnails must be the first entry in the manifest. The browser
can make them with `OffscreenCanvas` inside the worker, so no image data
crosses back to the page.

### Custom link passwords

A link with `Flags` 3 (generated plus custom password) authenticates with
the generated password from the URL fragment followed by the custom
password, as upstream `getSharedLinkPassword` joins them. `GET
drive/urls/{token}/info` reveals the flag before the handshake, so a
visitor page can ask for the custom part only when it is needed.

### Share passphrases carry several key packets

A standard share's `Passphrase` is encrypted to the shared node's key first
and to an address key second. For a member, the server splices the
member's invitation key packet in after the node's packet. A client that
recovers the session key from the first PKESK only, as a quick path for
node passphrases does, fails for both the owner and members; it has to try
every key packet in the message.

### SDK thumbnails are signed inline

Thumbnail blocks uploaded through proton-drive-rs are encrypted and signed
in one message: the decrypted payload is a one-pass signature packet, the
literal data, then the signature. File content blocks carry only literal
data, with the signature kept apart. A client that expects a bare literal
packet in every block fails to show SDK-made thumbnails; skip the one-pass
header (the manifest hash already covers the block) or verify the signature.

### A revision's Size is the encrypted size

`Revision.Size` (and a listing's `TotalEncryptedSize`) count stored,
encrypted bytes: block ciphertext plus per-block overhead. A reader that
maps byte ranges onto blocks needs the plaintext size, which only the
encrypted extended attributes carry (`XAttr` → `Common.Size`), or which
follows from the block sizes: every block but the last holds the uploader's
block size (4 MiB in the SDK and the web app). The web app takes the XAttr
size and checks it against each decrypted block, so a wrong claim fails
playback instead of serving misplaced bytes.

### Most MP4 files cannot stream through Media Source Extensions

MSE accepts only fragmented MP4. Cameras, phones and screen recorders write
plain MP4, usually with the `moov` index after the media data. Playing
those while downloading needs range requests: a service worker that serves
a same-origin URL and decrypts the blocks for each requested range works in
Chromium, Firefox and Safari, and makes seeking cheap as well.

## OpenPGP key unlocking dominates browser start-up (2026-12-07)

Every locked key costs an iterated S2K: rPGP's default count (224) hashes
16 MiB with SHA-256, about 0.25 to 0.5 s in the WebAssembly client, and a
key with a subkey has two locked packets. A reload unlocked the user key
and address key (four S2K runs, about 1 s), then the root share and node
key (four more) before the first listing: about 2.8 s from reload to files.
Reading needs only the encryption subkeys, so `PrivateKey::from_armored`
now leaves the primary locked until the first signature, and content keys
try subkeys before the primary. Reload to listed files fell to about 1.1 s.
The rest could go by keeping unlocked account keys in the sealed session.

## Server plugins and the photos trash (2026-12-12)

- An interpreter (wasmi) is enough for server plugins: they run on events
  and schedules, not per request, and a fresh instance per call costs
  little next to the network call most of them make. wasmtime would add
  several MiB and a JIT to a server that runs on small machines.
- Proton's trash listing (`volumes/{vid}/trash`) only covers the volume it
  is asked for; the SDK only ever asked for My files. Apps that want a
  photos trash must list the photos volume too
  (`ProtonPhotosClient::enumerate_trash` in proton-drive-rs). Trashed
  photos of Axion's hidden albums are left out of both and come from
  `axion/v1/volumes/{vid}/trash/hidden`.
- A plugin manifest field that an older server does not know is ignored,
  so additions like `[[web.templates]]` do not break older servers; they
  just do not show the new entry.
