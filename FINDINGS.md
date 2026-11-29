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

Possible SDK change: a `trusted_modulus_key` option on
`ProtonClientConfiguration` so an instance can use its own modulus.

### TLS accepts only publicly trusted certificates

The SDK uses reqwest with rustls and `webpki-roots`, with no pinning. Plain
`http://` works; self-signed certificates are rejected. Deployments need a
public certificate (the compose file puts Caddy in front).

Possible SDK change: an extra root CA or the platform verifier.

### No sign-up endpoint

The SDK has no account creation call, so accounts are provisioned by the
operator (`psh user create`), which generates keys with the SDK's own
derivation functions.

### Public-link URLs hard-code `drive.proton.me`

`proton-drive-rs` builds public share URLs with a fixed host. This must become
configurable before sharing works against a self-hosted instance (M7).

### Apps have nowhere to store the server

`StoredSession` in `proton-auth-rs` has no server field. Wiring an app to a
self-hosted instance (M5) needs one, with a serde default of Proton so stored
sessions keep working.

### The SDK creates the volume itself

For a new account, `v2/shares/my-files` answers 2501. The SDK then builds all
key material and calls `POST volumes`, and reads `my-files` again. The server
never creates the volume on its own.

### Error codes the SDK reacts to

- `2500` with `Details.ConflictLinkID`: name taken. `get_available_name`
  relies on `checkAvailableHashes` instead.
- `2000` on a stale `OriginalHash`: the SDK re-reads the node and retries the
  rename or move once.
- `2511`: incompatible state, for example a move into its own subtree.
- `2501` with HTTP 422: does not exist. Used for other users' resources too,
  so IDs cannot be probed.
- `move-multiple` answers `Code: 1001` with one `Response` per link.

## Performance

### Folder creation costs about 0.4 s in the client

Seen in M2 (debug build). `ProtonDriveClient::create_folder` spends about
0.4 s in client-side crypto; the server handles the request in 2–3 ms.
Creating 160 folders through the SDK took 82 s. The likely cost is node key
generation.

Worth profiling in `proton-drive-rs`, in release as well as debug, before
blaming the network for slow bulk folder creation in the apps.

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
