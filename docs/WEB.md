# Web Drive and Account

The first release covers accounts provisioned by this instance and their
personal My Files volume. It uses Proton's violet palette and the copper-backed
Drive for Linux mark.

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
as native clients. Reloading the page starts a fresh browser session.

## Implementation plan

1. **Browser runtime.** Build a Rust/WebAssembly client with a dedicated worker.
   Reuse the SDK's crypto routines and the server's existing wire protocol.
   Hold credentials and unlocked keys in worker memory for the session.
2. **Personal Drive.** Bootstrap My Files, paginate folder contents, and decrypt
   names locally. Support folder creation, rename, encrypted upload and
   download, and Trash with restore and permanent deletion. Upload reads files
   in 4 MiB blocks. Downloads pin the revision manifest before fetching payloads, then check
   each block against its pinned hash before decryption (see
   [Downloads](#downloads)).
3. **Account.** Add a profile and storage view with authenticator status,
   display-name editing, password change and sign-out. The operator CLI
   provisions accounts and manages authenticator enrollment.
4. **Public links.** Make, show and remove a view-only link on any item
   (see [Public links](#public-links)); open any link in the browser.
5. **Search.** Find items anywhere in My files by name (see
   [Search](#search)).
6. **Next milestones.** Move browser transport support and shared crypto
   into the SDK, then add sharing with other users, custom link passwords
   and expiry, Photos and devices. Account security work still needs
   authenticator enrollment and session management in the browser.

The browser client currently uses the normal block upload path for every
file, including empty files. The filter field narrows the current listing;
the search field in the top bar searches the whole drive. Sharing with other users and Photos have separate SDK/API flows.

## Previews

Select a supported file name in Drive or on a public link to open its preview.
Raster images, PDFs and text open after download. Text previews show up to
1 MiB. Audio and video use native browser controls. Supported WebM and
fragmented MP4 files can play while downloading. Other playable formats open
after the full transfer. Owner-signed public media also waits for the full
transfer. PDF pages render locally with PDF.js and include page navigation and a text view. The item’s
Download action is always available.

To run the Chromium streaming regression test, build the debug server and
web assets, make the Playwright Node package and ffmpeg available locally,
and run `node --test scripts/test-web-stream.cjs`. Set `CHROMIUM` to use an
installed Chromium executable. The test provisions a disposable instance
on loopback and exercises manifest rejection, block corruption, grant
renewal and playback with the final block held back.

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

An item's menu has **Create public link**. The worker shares the item
(a standard share whose passphrase is encrypted to the node and the
owner's address key) and adds a view-only link with a random 12-character
password, sealed the way the SDK's `create_public_link` seals it: the
share's session key wrapped under the bcrypt-derived password, the
password encrypted to the owner's address key, and an SRP verifier. The
URL is `<instance>/urls/{token}#{password}`. Items with a link carry a
**Link** badge; **Public link** shows the URL again, read back from the
stored password, and **Remove link** deletes the link and the share, unless
members added from another client still use it.

The link opens `/urls/{token}`, a page of its own. It reads the password
from the URL fragment, which the browser never sends, runs the SRP
handshake on `drive/urls/{token}`, unlocks the share key and lists the
shared folder or file through `drive/unauth/`. Downloads use the same
sinks as the app. As in the SDK's public link client, a visitor cannot
look up the owner's public keys, so block hashes are checked but the
manifest signature only when the file was uploaded anonymously. The
anonymous session lasts an hour; reload the page to continue after that.
Links with a custom password are listed but cannot be opened on this page
yet, and the page cannot upload to an editable link.

Links made here open in the SDK, and links made through the SDK open
here.

## Sign-up

`/signup#<token>` opens the sign-in page in sign-up mode. The token stays in
the fragment, so it reaches the server only in the API calls, never in a
request line. The page checks the invite (`x/v1/signup/check`) and shows
the address domain and quota. On submit the worker checks the modulus
signature, derives the user key passphrase from the password and a new
key salt, generates the user key and the address key (Ed25519 with an
X25519 subkey, as `psh user create` does), encrypts the address key's
passphrase to the user key and signs it, makes the SRP verifier and posts
everything to `x/v1/signup`. It then signs in as usual and creates the
photos volume, which the photo apps need and cannot make.

## Password change

**Change password** on the Account view asks for the current password (and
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

## Search

The server never sees names, so the worker builds the search index itself.
The first search walks My files from the root, decrypting every name, and
records each item's parent, name, folder flag, modify time and media type,
plus the volume's latest event ID read before the walk. Later searches in
the session pull the volume events since that cursor and re-read only the
links they name, unlocking a parent's key through its ancestors when the
walk did not see it. A cursor past event retention, or `Refresh`, rebuilds
the index.

The index is stored on the server through `x/v1/search-indexes` as two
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

In My files, open an item's actions and choose **Move to…** or **Copy to…**.
Navigate to the destination using folders and breadcrumbs, select **Move here**
or **Copy here**, and confirm the name. Copies include folder descendants.
The client rewraps the name and node passphrase locally and submits the
existing Drive mutation. File content stays on the server.
