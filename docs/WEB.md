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
   in 4 MiB blocks. Downloads use browser Blob storage with a 512 MiB limit
   and check block hashes and the revision's signed manifest before saving.
3. **Account.** Add a profile and storage view with authenticator status,
   display-name editing, and sign-out. The operator CLI provisions accounts
   and manages authenticator enrollment.
4. **Next milestones.** Move browser transport support and shared crypto
   into the SDK, then add large streaming downloads, shared items and links,
   Photos and devices. Account security work needs SDK and API design for
   password changes that preserve keys, authenticator enrollment, and session
   management.

The browser client currently uses the normal block upload path for every
file, including empty files. The browser searches the current listing by
name. Public links, sharing, and Photos have separate SDK/API flows.

## Crypto provenance

The browser crypto files in `crates/psh-web/src/crypto/` are trimmed from
`proton-sdk-rs/crates/proton-sdk/src/crypto/` at
`07f2f5abff6c65a255bec2309dcf166ac36cb906`. The SDK license is included
alongside them. Browser adjustments use rPGP's Wasm feature, a browser clock
fallback, zeroizing passphrase buffers, and in-memory reuse of newly generated
keys. The local subset can be removed
when the SDK has an independent browser-compatible crypto crate or transport.
