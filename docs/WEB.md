# Axion web app

The browser app for this instance covers its accounts and their personal
My Files volume.

## Brand

The web app, public link page and admin dashboard carry the Axion brand. The
name comes from the axion, a hypothetical particle that restores a broken
symmetry.

- `web/app/logo.svg` is the mark: three bound pieces around a triangular
  core. Each piece has a magenta face and a chrome backing offset up and to
  the right, the build of the suite's app icons.
- `web/app/wordmark.svg` is the text logo. It is one solid magenta, so it
  works on light and dark surfaces. Its A and x are one ligature with a
  single shadow where the strokes cross.
- The palette lives in `web/app/css/tokens.css`: near-black ink surfaces,
  magenta primary, and the same tokens in light and dark themes.

`branding/render.py` (mark and app icons) and `branding/wordmark.py` (text
logo and preview) regenerate the artwork with Python 3 and `rsvg-convert`.
Copy `branding/out/mark.svg` to `web/app/logo.svg` and
`branding/out/wordmark.svg` to `web/app/wordmark.svg` after a change.

## Run locally

```sh
rustup target add wasm32-unknown-unknown
cargo install wasm-bindgen-cli --version 0.2.130 --locked
scripts/build-web.sh
cargo run -- user create alice
cargo run -- serve
```

Open [Drive on localhost](http://127.0.0.1:8080/web/). Cargo builds the API
without WebAssembly tooling. `psh serve` automatically looks in `target/web`,
or set `server.web_assets` to the directory containing the generated files.
The Docker image builds and bundles these files.

Serve `/web/`, the Proton API and `/storage/blocks/` on the same origin.
The browser requires HTTPS outside localhost. Browser users trust the web
client served by their instance, including its configured SRP modulus signer.
Password sign-in, encrypted key unlocking and TOTP all use the same endpoints
as native clients. A reload keeps the tab signed in; see
[Staying signed in](#staying-signed-in).

## Layout

The page code is plain ES modules with no build step, embedded into the
binary from `crates/psh-server/web/` by `build.rs` and served with ETags:

- `web/app/index.html` and `js/app.js`: sign-in, sign-up, the workspace
  shell, hash routing and uploads.
- `js/explorer.js`: the file views (My files, Recent, Trash, Search).
- `js/settings.js`, `js/dialogs.js`, `js/preview.js`, `js/transfers.js`
  and `js/ui.js`: settings, link and version dialogs, previews, the
  transfer panel, and toasts, dialogs and menus.
- `public.html` and `js/public.js`: the public link page.
- `css/tokens.css`: design tokens with light and dark values. The theme
  (system, light or dark) and the density are stored in `localStorage` and
  applied by `js/theme.js` before the first paint.
- `web/admin/`: the operator dashboard.

The strict CSP stays as before, with `manifest-src 'self'` added for the web
app manifest. Routes are `#/files[/{linkId}]`, `#/recent`, `#/trash`,
`#/search/{query}` and `#/settings`, so Back and Forward work.

## Worker and transfers

The worker runs one command at a time, but transfers are split into steps:
`uploadStart`, `uploadBlock` and `uploadFinish` (or `uploadAbort`), and
`downloadStart`, `downloadBlock` and `downloadEnd`. `worker.js` queues
interactive commands ahead of transfer steps, so browsing stays responsive
while large files move. Each transfer can be cancelled; a cancelled upload
deletes its draft or revision.

The worker remembers folders it has opened, so queued uploads keep their
target folder when the user navigates elsewhere.

## Drive features

- **List and grid**, sortable by name, modified time or size, with a filter
  for the current folder and a details panel (`I`).
- **Selection**: click, Ctrl or Shift click, `Ctrl+A`, and the keyboard
  (arrows, Home, End, Enter, Space). Bulk download, move, trash, restore
  and delete use the Drive endpoints that take lists of links, in batches of
  100.
- **Uploads** from the picker, a folder picker, or drag and drop of files
  and folders onto the page, a folder row or a breadcrumb. Folders are
  created as needed. A name clash offers **Replace**, which adds a revision,
  **Keep both**, which renames the copy, or **Skip**.
- **Thumbnails**: images get a JPEG thumbnail (at most 512 px) made in the
  worker with `OffscreenCanvas`, encrypted with the file's content key and
  uploaded first in the manifest, as in the SDK. Grid view decrypts them
  into `blob:` URLs.
- **Version history**: list, download, restore or delete revisions.
- **Folder and multi-file downloads** stream into a ZIP64 archive (stored
  entries, no compression) written in the worker.
- **Trash**: restore, delete permanently, and empty the trash.
- **Recent** lists the newest files from the search index.
- **Settings**: display name, storage, password change, two-factor
  authentication with recovery codes, signed-in sessions, theme, density
  and default view.
- **Shortcuts**: `/` search, `U` upload, `Shift+N` new folder, `F2`
  rename, `Del` trash, `I` details, `Backspace` parent folder. `?` lists
  them all.

## Accessibility

Every view works from the keyboard. Dialogs are modal: they take focus,
keep Tab and Shift+Tab inside, and give focus back to what opened them,
also when a menu item opened them. Menus move with the arrow keys, Home and
End, and close with Escape. Text and status colours meet WCAG AA (4.5:1)
on the surfaces they sit on in both themes, except the brand magenta on
the darkest selection state. `scripts/e2e/a11y.test.cjs` checks that every
control on the main views has an accessible name in both themes and that
focus stays in dialogs.

## Live updates

While signed in, the worker reads `axion/v1/events/stream` for the volumes it
has open: My files, and Photos or a shared item once opened. The stream
needs the session's headers, which `EventSource` cannot send, so the
worker script reads it with `fetch`. It says only that a volume has new
events; the page then lists again what is on screen (a folder, the trash,
Recent, Shared, the Photos timeline or an album), waiting while a dialog
or menu is open or items are selected. Photos redraw only when something
shown changed, keeping the scroll position. The stream ends with the
access token or after an hour, and the worker reconnects, refreshing the
tokens first when the server refused them.

## Staying signed in

A reload, or reopening the address of a folder, keeps the tab signed in and
returns to the same place. After sign-in and after every token refresh the
WebAssembly client hands the worker the session UID, the refresh token and
the user keys' passphrases (never the password). The worker seals them with
AES-GCM under a key it generated as non-extractable and keeps in the
origin's IndexedDB; the page stores only the sealed copy, in
`sessionStorage`. On load the page gives the sealed copy back, the worker
opens it, refreshes the session and unlocks the keys again.

The copy lives as long as the tab: a new tab or window signs in afresh,
closing the tab forgets it, and signing out removes it, unless the user
chose "Keep me signed in" (below). A password change
or 2FA change re-saves it. The trade-off: script running in this origin
while the tab is open could ask the worker to open the sealed copy, which
the strict content security policy guards against. A reload during the
moment a refreshed token is being saved can leave a stale copy, in which
case the page asks for the password.

### Keep me signed in

The checkbox on the sign-in form, off by default and remembered for the
next sign-in, keeps the user signed in across tabs, windows and browser
restarts. After sign-in the worker forks a second session from the tab's
(`POST axion/v1/sessions/fork`) and seals it like the tab's copy; the page
keeps that copy in `localStorage`. No tab calls with this kept session. A
tab that opens without its own copy forks a new session from the kept one,
unlocks the keys with the kept passphrases and from then on works like a
signed-in tab. Forking leaves the parent's refresh token valid and extends
its lifetime (`auth.refresh_token_ttl`, 180 days), so a browser used at
least that often stays signed in.

Why a fork per tab: refresh tokens rotate. Tabs that shared one session
would each refresh it and the first to do so would sign the others out.

Signing out ends the kept session too. A password or 2FA change, or "Sign
out everywhere else", ends it or leaves it with stale key passphrases, so
the page keeps a new one. A kept session revoked from Settings → Sessions
or by an operator is dropped by the next tab that fails to fork from it,
which then shows the sign-in form. The trade-off is that of the tab's copy,
for longer: script in this origin, or anyone at this browser profile, can
open the account until sign-out. The form says to leave it off on a shared
computer.

## Previews

Double-click a file, or press Enter, in Drive or on a public link to open
its preview. The arrow keys move to the previous or next file.
Raster images, PDFs and text open after download. Text previews show up to
1 MiB. Audio and video use native browser controls and play while they
download. A service worker (`web/app/sw.js`, scope `/`) serves the element
a same-origin URL, `/web/media/<random id>`, with HTTP range requests; the
page (`js/media.js`) answers each range by decrypting only the blocks that
cover it, so an MP4 whose index sits at the end starts after two blocks and
seeking skips what lies between. The worker holds no keys and relays bytes
only to the page that registered the id. Without a service worker, WebM and
fragmented MP4 stream through Media Source Extensions and other formats
open after the full transfer. Owner-signed public media waits for the full
transfer either way. PDF pages render locally with PDF.js and include page navigation and a text view. The item’s
Download action is always available.

To run the Chromium streaming regression test, build the debug server and
web assets, make the Playwright Node package and ffmpeg available locally,
and run `node --test scripts/test-web-stream.cjs`. Set `CHROMIUM` to use an
installed Chromium executable. The test provisions a disposable instance
on loopback and exercises range-served MP4 playback, manifest rejection,
block corruption, grant renewal and playback with the final block held
back.

## Plugins

Web plugins (docs/PLUGINS.md) come from `/web/plugins.json`, which lists
what the operator enabled; each user can turn one off in Settings, where
plugin colour themes are picked too (`js/plugins.js`). A file whose
extension or type a plugin previews opens in an
`<iframe sandbox="allow-scripts allow-popups allow-popups-to-escape-sandbox">`:
the page runs at an opaque origin, so it reaches neither the session nor
the keys, and its CSP allows no requests beyond its own files. The app
waits for the page's `{axion: 1, type: "ready"}` and answers once with
the decrypted bytes, and sends the colours again when the theme changes.
Themes are stylesheets the server checked to set only custom properties.

A previewer with `edits = true` may save. Where the user may change the
file (My files, or a share they can edit), `open` carries `editable:
true`; the page reports unsaved work with `changed`, which enables the
preview's Save button and makes closing or moving to another file ask
first. Save asks the page for its bytes (`save-request`); the page answers
with `save`, also on its own for Ctrl+S. The app uploads them as a new
revision of the same file (the `replace` path of an upload), lists the
folder again so the worker reads the new revision, and answers `saved` or
`save-failed`. One save runs at a time, up to 64 MiB.

When several plugins, or a plugin and the built-in preview, can show a
file, the preview has an **Open with** list; the pick is kept per
extension in local storage (`psh.plugins.openWith`). Plugin templates
appear in the New menu: the app fetches the template from the plugin's
files, uploads it like any file under the name the user gives, and opens
it. A plugin's options show under it in Settings → Plugins; the values
are kept in local storage (`psh.plugins.options`) and sent to the page in
`open`, and again in an `options` message when they change.

## Downloads

The worker decrypts one 4 MiB block at a time and hands it to a sink, so a
disk-backed download holds revision metadata and about one payload block in memory:

1. **Save dialog** (Chromium over HTTPS or localhost). The page asks where
   to save while the click still counts, and hands the file's stream to the
   worker. Blocks go straight to disk. The browser keeps them in a
   temporary file until the worker closes the stream, and the worker aborts
   instead when a hash or the manifest signature does not check out, so a
   tampered file never appears under the chosen name.
2. **Private storage** (other browsers). Blocks go to a temporary file in
   the origin's private file system; once verified, the browser saves it as
   a normal download. Failed downloads are deleted at once, finished ones
   after an hour. The browser's storage quota for the origin limits the size.
3. **Memory**, only where neither exists, with a 512 MiB limit.

## Public links

An item's menu has **Share link**. The worker shares the item
(a standard share whose passphrase is encrypted to the node and the
owner's address key) and adds a view-only link with a random 12-character
password, sealed the way the SDK's `create_public_link` seals it: the
share's session key wrapped under the bcrypt-derived password, the
password encrypted to the owner's address key, and an SRP verifier. The
URL is `<instance>/urls/{token}#{password}`. Items with a link carry a
**Link** badge; **Share link** shows the URL again, read back from the
stored password, and **Remove link** deletes the link and the share, unless
members added from another client still use it.

The link opens `/urls/{token}`, a page of its own. It reads the password
from the URL fragment, which the browser never sends, runs the SRP
handshake on `drive/urls/{token}`, unlocks the share key and lists the
shared folder or file through `drive/unauth/`. Downloads use the same
sinks as the app; **Download all** saves the open folder, subfolders
included, as one ZIP file.

For a folder, **Let visitors add files** in the link dialog makes it an
editor link (`Permissions` 6). Its visitors get **Upload**, **New folder**
and **Rename** (not of the shared folder itself), and can drop files on
the page. A visitor has no address, so, as upstream `getNodeSigningKeys` in
an anonymous context, the worker signs names and passphrases with the
parent folder's key and content, manifest and attributes with the file's
own key, and sends every signature email and `AddressID` as null, through
`drive/unauth/` and `drive/unauth/blocks`. A name already taken gets a
number, since a visitor cannot replace someone else's file. What visitors
add counts toward the owner's storage. As in the SDK's public link client, a visitor cannot
look up the owner's public keys, so block hashes are checked but the
manifest signature only when the file was uploaded anonymously. The
anonymous session lasts an hour; reload the page to continue after that.
The link dialog can add an extra password (up to 50 characters, upstream
`MAX_SHARED_URL_PASSWORD_LENGTH`) and an expiry date. Changing either
seals the link again under the generated password followed by the extra
one, as upstream `getSharedLinkPassword` joins them, and sends the whole
link with `PUT drive/shares/{sid}/urls/{id}` (SDK
`UpdatePublicLinkRequest`); updating a link ends its visitor sessions. A
link with an extra password asks the visitor for it. Links stay view-only:
the page cannot upload to an editable link yet.

## Sharing with people

**Share with people** in an item's menu invites addresses on this
instance as viewers or editors, as the SDK's `share_node` does: the
worker looks up the invitee's key with `core/v4/keys/all`, encrypts the
share passphrase's session key to it and signs the key packet under the
`drive.share-member.inviter` context. The same dialog lists members and
pending invitations, changes roles, withdraws invitations, removes
members, sets **Editors can share** and stops sharing altogether
(`DELETE shares/{sid}?Force=1`). Shared items carry a **Shared** badge.

**Shared** in the sidebar lists invitations to accept or decline,
**Shared with me** and **Shared by me**. Accepting signs the session key
from the invitation under the `drive.share-member.member` context, as
the SDK's `accept_invitation` does. Opening a shared item gives it its
own drive in the worker, rooted at the share: the share key opens the
shared node's passphrase and name through the key packets the server
splices in, so members never need the owner's parent folders. Editors
upload, create folders, rename and delete inside it; viewers only read.
Members can leave a share from its menu.

Links made here open in the SDK, and links made through the SDK open
here.

## Sign-up

`/signup#<token>` opens the sign-in page in sign-up mode. The token stays in
the fragment, so it reaches the server only in the API calls, never in a
request line. The page checks the invite (`axion/v1/signup/check`) and shows
the address domain and quota. On submit the worker checks the modulus
signature, derives the user key passphrase from the password and a new
key salt, generates the user key and the address key (Ed25519 with an
X25519 subkey, as `psh user create` does), encrypts the address key's
passphrase to the user key and signs it, makes the SRP verifier and posts
everything to `axion/v1/signup`. It then signs in as usual and creates the
photos volume, which the photo apps need and cannot make.

## Password change

**Change password** in Settings asks for the current password (and
the authenticator code when one is set) and the new one twice. The worker
proves the current password with a fresh SRP exchange to
`PUT core/v4/users/password`, which grants the `password` scope. It then
re-locks every user key it unlocked at sign-in under the passphrase derived
from the new password and a new key salt, makes the new SRP verifier over
the instance's modulus, and sends both to `PUT core/v4/keys/private`. The
server stores them in one transaction and ends the account's other
sessions. Address keys open through tokens encrypted to the user key, so
they and everything below them, including the stored search index, keep
working unchanged. The change is refused in the browser when a user key did
not unlock at sign-in, since it could not be re-locked.

## Two-factor authentication

**Set up** in Settings asks for the password and proves it to
`PUT core/v4/users/password` for the `password` scope. The worker then
makes a 20-byte secret, builds the `otpauth://` URI and draws it as a QR
code (the `qrcode` crate, rendered as SVG squares). Nothing is stored until
the user types a code from the app: `POST core/v4/settings/2fa/totp`
checks it against the secret and returns ten one-time recovery codes,
shown once with Copy and Download. The server keeps only their SHA-256
digests.

At sign-in, **Use a recovery code instead** switches the code field to
accept one. **Turn off** asks for the password and a code (or a recovery
code), then sends `PUT core/v4/settings/2fa/totp`.

## Sessions

Settings lists the account's sessions from `GET auth/v4/sessions`, with
the app, browser and system read from the user agent, and when each signed
in and was last used. **Sign out** ends one (`DELETE auth/v4/sessions/{uid}`);
**Sign out others** ends all but this browser (`DELETE auth/v4/sessions`).

## Photos

`#/photos` shows the Photos library: what SDK clients, such as Proton
Gallery's Axion build, back up. The worker opens the photos share
(`drive/v2/shares/photos`, creating the photos volume on first use) as a
separate space and pages through `drive/volumes/{id}/photos`, newest first.
Photos are grouped by the month they were taken and shown as thumbnails.
"Favorites" filters to photos with the favourite tag; the star on a tile,
or the button in the lightbox, adds or removes it through
`drive/photos/volumes/{id}/links/{id}/favorite` and `…/tags`. Opening a
photo uses the preview, with arrows through the timeline. **Change date**
in the preview moves a photo in the timeline through `PUT
drive/photos/volumes/{id}/links/{id}/capture-time`; the photo's own
metadata keeps the date it was taken.
**Upload** adds photos and videos to the library. As SDK
`upload_photo`, the seal carries a `Photo` block: the capture time (here
the file's modification time), no tags, and the content hash, the HMAC of
the plaintext SHA-1 under the photos root's hash key.

**Albums** (`#/photos/albums`) are listed with their photo counts and
covers. An album is a node under the photos root, created and renamed with
the same name crypto as a folder (upstream `AlbumsCryptoService`). Select
photos on the timeline (the round check on a tile, or Ctrl+click) or open
one in the preview and choose **Add to album**; inside an album, **Add
photos** picks from the library and **Remove from album** takes the
selection out. Adding re-encrypts each photo's name and passphrase to the
album key and hashes its name and SHA-1 digest (from the photo's extended
attributes) with the album's hash key, as upstream `preparePhotoPayload`.
A photo that lives in an album (a hidden one, or a copy from a shared
album) is re-encrypted from the album's key instead of the root's.
Photos stay in the timeline; deleting an album leaves them there. When
the server refuses the delete with `200302` because photos live only in
the album, the web app first moves them, with their related photos, to
the timeline through `transfer-multiple`, as upstream `deleteAlbum` with
`saveToTimeline`, then deletes the album.

**Hidden albums** (`#/photos/hidden`, [AXION.md](AXION.md#hidden-albums)).

- An album's menu has **Hide album** and **Show album**. Selected photos,
  or the open preview, have **Hide**, which adds them to a hidden album
  of the user's choice, or to a new one named "Hidden" when there is none.
- **Hide album** sends `SkipBlocked`: shared photos, and photos that cannot
  move, stay in the timeline and leave the album, and the toast says how
  many.
- The server takes hidden photos out of the timeline and every shown
  album. They appear in no other view, and in no other app.
- The **Hidden** button opens the section. A link to it, or a return
  after it locked, shows a lock screen with **Show hidden albums** first.
  It locks again when the user leaves it, presses **Lock**, or the tab
  goes to the background.
- Deleting a hidden album shows its photos again: they go back to the
  timeline, unless another hidden album holds them.
- Inside a hidden album, **Add to album** offers only other hidden
  albums: a hidden photo cannot join one that is shown.
- **Trash** (`#/photos/hidden-trash`) lists trashed hidden photos, which
  no other trash shows, through `axion/v1/volumes/{id}/trash/hidden`.
  Each can be restored into its hidden album or deleted permanently.
  The worker lists it through `axion/v1/photos/volumes/{id}/albums/hidden`.
- That lock is a privacy screen, not encryption: anyone signed in to the
  account can open the section.
- A photo that lives in an album opens with the album's key, which the
  worker keeps once the album is open, so thumbnails and downloads work as
  in the timeline. This covers hidden photos and copies from shared albums.

## Computers

`#/computers` lists the account's devices (`drive/devices`): the folders
the desktop apps sync. A device's name is its root folder's name, read
with the device share's key. Opening one browses that share in the file
explorer at `#/computers/{share}/{folder}`, read-write like My files.

## Search

The server never sees names, so the worker builds the search index itself.
The first search walks My files from the root, decrypting every name, and
records each item's parent, name, folder flag, modify time and media type,
plus the volume's latest event ID read before the walk. Later searches in
the session pull the volume events since that cursor and re-read only the
links they name, unlocking a parent's key through its ancestors when the
walk did not see it. A cursor past event retention, or **Rebuild index**,
rebuilds the index.

The index is stored on the server through `axion/v1/search-indexes` as two
blobs: a base snapshot, `web-names-v1-{volume}`, and a log of the items
changed or removed since it, `web-names-v1-{volume}.log`. Updates rewrite
only the log, which names the base cursor it applies to; after a walk, or
once the log holds more than an eighth of the items (at least 256), the
worker writes a new base, and the old log no longer matches and is ignored.
Each blob is compressed JSON encrypted to and signed by the primary address
key, plus a detached signature over the plaintext, which is checked on load
because anyone can encrypt to a public key. A new session or another
browser loads both and catches up from the cursor instead of walking the
tree. A write that meets a newer revision replaces it once, since this copy
is current; a failed write only costs the next session a walk or a longer
catch-up.

A query matches items whose name contains every word, ignoring case. Names
that start with the first word rank first, then newer items. The page shows
200 results with their folder path. Items in trashed folders have no path
to the root and stay hidden. Choosing a result opens its folder (or the
folder itself) and highlights the file.

The index holds names in memory for the session only. Content search is not
part of the browser client.

## Crypto provenance

The browser crypto files in `crates/psh-web/src/crypto/` are trimmed from
`proton-sdk-rs/crates/proton-sdk/src/crypto/` at
`07f2f5abff6c65a255bec2309dcf166ac36cb906`. The SDK license is included
alongside them. Browser adjustments use rPGP's Wasm feature, a browser clock
fallback, zeroizing passphrase buffers, and in-memory reuse of newly generated
keys. The local subset can be removed
when the SDK has an independent browser-compatible crypto crate or transport.

### Move and copy

In My files, open an item's actions and choose **Move to…** or **Make a
copy…**, or drag items onto a folder or breadcrumb. Navigate to the
destination, then select **Move here** or **Copy here**. A copy in the same
folder is named "Copy of …". Copies include folder descendants.
The client rewraps the name and node passphrase locally and submits the
existing Drive mutation. File content stays on the server.
