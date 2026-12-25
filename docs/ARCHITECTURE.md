# Architecture

Axion (`psh`) is a server that speaks the Proton Drive API wire protocol,
plus its own API under `/axion/v1/`. Clients built on [proton-sdk-rs](https://github.com/narrrl/proton-sdk-rs)
point their base URL at it and work unchanged.

## Principles

1. **The SDK is the contract.** Correctness means "the published `proton-sdk`
   and `proton-drive-rs` crates work against this server". The
   `psh-conformance` suite drives a real server with them over HTTP.
2. **The server is an opaque store.** Drive is end-to-end encrypted. Keys,
   names, extended attributes, passphrases, signatures and block contents
   arrive encrypted and leave unchanged. The server never holds a passphrase.
   It computes only what Proton's servers compute: SRP, sessions, name-hash
   uniqueness, block verification, quota and events.
3. **Hexagonal layering.** Wire types, use cases and storage are separate
   crates with one-way dependencies, so each one is testable alone and
   storage backends (SQLite, PostgreSQL) slot in behind the same traits.

## Crates

```mermaid
graph TD
    SERVER["psh-server (bin psh)"]
    API["psh-api: HTTP routes"]
    STORE["psh-store: SQL"]
    BLOBS["psh-blobs: blocks"]
    PROV["psh-provision: new accounts"]
    MAIL["psh-mail"]
    DOMAIN["psh-domain: use cases and ports"]
    SRP["psh-srp"]
    WIRE["psh-wire: request and response types"]
    WEB["psh-web: browser client (WebAssembly)"]
    CONF["psh-conformance: tests with the SDK"]

    CONF --> SERVER
    SERVER --> API & STORE & BLOBS & PROV & MAIL
    API --> DOMAIN & WIRE
    STORE --> DOMAIN
    BLOBS --> DOMAIN
    PROV --> DOMAIN
    MAIL --> DOMAIN
    DOMAIN --> SRP
    WEB -.->|"HTTP, served at /web/"| SERVER
```

An arrow means "depends on". `psh-api`, `psh-provision` and `psh-server` use `psh-srp` directly too.

| Crate | Role | Depends on |
|---|---|---|
| `psh-wire` | Serde types for every request and response, the `{"Code": …}` envelope, response codes. No logic. | serde |
| `psh-srp` | Server side of Proton's SRP-6a variant; Proton's signed modulus and safe primes for an own one. | num-bigint, sha2 |
| `psh-domain` | Entities, **ports** (storage and clock traits) and **services** (use cases). Knows nothing about HTTP or SQL. | psh-srp |
| `psh-store` | SQL adapter for the ports over SQLite or PostgreSQL (sqlx `Any`; migrations in `migrations/` and `migrations-postgres/`). | psh-domain |
| `psh-blobs` | Block payload storage: files on disk (one per block, atomic rename), objects in an S3-compatible bucket (`object_store`), or memory for tests. | psh-domain |
| `psh-provision` | Generates a new account's key material locally with rPGP and the SDK's own derivation functions. | proton-sdk |
| `psh-mail` | Mail adapters: the OpenPGP sealer that encrypts received mail to its recipient, and the LMTP listener. | psh-domain, rPGP, mail-parser |
| `psh-api` | axum routers: extract, call one service, map to `psh-wire`. Error mapping and request logging. | psh-domain, psh-wire |
| `psh-server` | Config (TOML + `PSH_*` env), wiring, graceful shutdown, the `psh` CLI. | all of the above |
| `psh-web` | The browser client, compiled to WebAssembly and run in a Web Worker. | web-sys, rPGP |
| `psh-conformance` | Starts real servers and drives them with the SDK. | proton-sdk, psh-server |

Apps reach the server's own API through [`axion-client`](https://crates.io/crates/axion-client), a
crate of its own: it probes `axion/v1/capabilities`, follows `axion/v1/events/stream` and syncs
search indexes over a `proton-sdk` session.

## Metadata storage

All metadata sits in one SQL database: SQLite by default
(`<data_dir>/psh.sqlite`, WAL mode), or PostgreSQL with
`storage.database_url`. Both run the same statements through sqlx's `Any`
driver. They are written in the SQL that both read alike, with SQLite's
`?` placeholders, which `psh-store`'s `sql` module rewrites to `$N` once
per statement. Booleans are stored as integers 0/1 in both, and sums are
cast to `BIGINT`, so every value decodes the same way from either backend.

Each backend has its own migration directory, kept version for version:
`migrations/` for SQLite and `migrations-postgres/` for PostgreSQL. The
PostgreSQL schema adds an identity column named `rowid` to the tables that
SQLite lists in insertion order, and its triggers are PL/pgSQL functions.
A schema change adds one file to each.

A write is one transaction that takes its locks at the start, so a check
and the write that depends on it (is the name free? is the parent a
folder? does it fit the quota?) never interleave with a conflicting
writer; reads stay concurrent. On SQLite every write holds the database's
single write lock (`BEGIN IMMEDIATE`). On PostgreSQL writes inside volumes
(folders, uploads, renames, moves, trash, tags, albums) hold a
transaction-scoped advisory lock per owning account, plus the instance lock
in shared mode, so different accounts write in parallel. Writes that span
accounts or the instance (accounts, sharing, invitations, public links,
adding to albums, photo transfers, event pruning) take the instance lock
exclusively. Per-account locks are taken in key order, so writers cannot
deadlock. The store's tests run on SQLite, and on PostgreSQL too
when `PSH_TEST_POSTGRES_URL` names a server; the conformance suite does
the same.

## Request flow

```
HTTP ─► log_requests (request ID, one log line per request)
     ─► require_app_version (x-pm-appversion, as Proton)
     ─► route ─► extractors (WireJson, Client, Authed)
              ─► service method (psh-domain)
              ─► port (psh-store)
     ◄─ psh-wire response, or ApiError ─► Proton envelope
```

Every error is turned into a Proton envelope in one place
(`psh-api/src/error.rs`). Unknown endpoints return a Proton-shaped 404 and a
`warn` log line, so a client exercising an unimplemented endpoint shows up in
the logs immediately.

## Authentication

Proton clients accept an SRP modulus that is clear-signed by Proton's
hard-coded `proton@srp.modulus` key, or, from proton-sdk 0.13 on, by a key the
app was configured to trust (`with_trusted_modulus_key`). By default the
server serves one of Proton's published signed moduli verbatim, which every
app accepts. The modulus is a public parameter; the per-user verifier, which
never leaves the server, is what protects the account.

An instance can use its own group instead. `psh modulus generate` finds a
2048-bit safe prime `N ≡ 3 (mod 8)` on every core (seconds to a few minutes),
clear-signs it with a fresh Ed25519 key, writes the signed modulus and the
public key, and drops the secret key, so no one can sign a second modulus
that apps trusting this key would accept. `auth.srp_modulus` and
`auth.srp_modulus_key` point the server at the two files; `psh modulus key`
prints the key to give to apps.

Each verifier records the modulus it was made over (`users.srp_modulus_id`,
`share_urls.srp_modulus_id`). New accounts and link passwords use the current
modulus; Proton's stays known, so accounts and links made before the switch
keep working. The ID of an own modulus is derived from `N`. At startup the
server checks the group the way clients do (size, `N mod 8`, `2` generating
it); `psh user create` derives the verifier with the SDK, which checks the
signature against the configured key.

- `auth/v4/info` opens a single-use handshake (5 min). Unknown usernames get
  a decoy handshake with a stable fake salt, so probing cannot tell which
  accounts exist.
- `auth/v4` checks `M1` in constant time, returns `M2`, and creates a session.
  Tokens are random 256-bit values stored only as SHA-256 hashes.
- The `locked` scope (needed for `core/v4/keys/salts`) lasts 10 minutes after
  a password sign-in and ends at the first refresh, as on Proton.
- `auth/v4/refresh` rotates both tokens with a compare-and-swap, so two
  clients racing with the same refresh token cannot both win.
- TOTP: RFC 6238, ±1 step, replays rejected by recording the last used step.
  A wrong code ends the half-made session.

### Throttling

`psh_domain::throttle` counts failed password and TOTP checks in fixed
windows, in memory, for one process:

- per target (`account:{login}` or `link:{token}`): 30 per 15 minutes;
- per client address: 30 per 15 minutes;
- per target and address: 10 per 15 minutes, cleared by a success;
- handshakes (`auth/v4/info`, `urls/{t}/info`) per address: 120 a minute.

A refused attempt answers HTTP 429, code 429, with `Retry-After`, before the
proof is checked, so the right password waits too. Unknown accounts count
like real ones, so throttling reveals nothing. The table holds at most
100,000 keys; it drops expired ones first. `auth.throttle = false` turns it
off (load tests only).

The client address is the TCP peer, unless the peer is in
`server.trusted_proxies` (loopback by default): then `X-Forwarded-For` is
read from the right, skipping trusted proxies, and the first other address
is the client. Addresses are never stored.

## Accounts

There is no sign-up endpoint in the client SDKs, and the server should never
see a password. The operator provisions accounts with `psh user create`,
which generates locally:

- the SRP salt and verifier;
- a user key locked with `bcrypt(password, key_salt)`, the derivation clients
  use (`proton_sdk::crypto::derive_key_passphrase`);
- an address key locked with a random passphrase, encrypted to and signed by
  the user key (`Token`, `Signature`);
- a photos volume: share and root folder keys locked to the address key.
  Clients cannot create one (the SDK only reads photos volumes), so the
  tool makes it while it holds the unlocked address key. `psh user photos`
  unlocks an existing account's keys with its password to do the same.

The password is zeroised afterwards. Accounts are single-password
(`PasswordMode = 1`).

## Browser client

`psh-server` serves the workspace at `/web/` on the API origin.
`psh-web` compiles to WebAssembly and runs in a dedicated Web Worker.
SRP, key unlocking, name decryption and file transfers use the browser's
fetch and randomness APIs and the existing Proton endpoints. The worker
keeps tokens and unlocked keys in memory and is discarded on sign-out.
The page receives only the data it needs to render and verified download
blobs. See [the web plan and setup](WEB.md).

## Drive tree

A user has one active regular volume. Clients create it themselves on first
use (`POST drive/volumes` after `v2/shares/my-files` answers `2501`), with
the root share key, root folder key and name all made client-side. The
server stores:

- `volumes` → `shares` (the root share, key locked to an address key) →
  `links`, the folders and files. A link holds its encrypted name, node key
  and passphrase as the client sent them, plus `name_hash`, the HMAC of the
  name under the parent's hash key.
- Uniqueness of names is a partial unique index on `(parent_id, name_hash)`
  over drafts and active links, so trashed links free their name.
- Listing order is the internal `seq` (rowid); clients only see random IDs,
  and `AnchorID` paging resumes after a link's `seq`.

Writes are `BEGIN IMMEDIATE` transactions: the checks a change depends on
(parent is an active folder, name is free, a move does not create a cycle,
`OriginalHash` still matches) and the change cannot interleave with another
writer.

### Events

Every change appends a row to `volume_events` in the same transaction, so
the stream cannot miss or invent a change. Event IDs are random; `seq` gives
the order. `GET v2/volumes/{vid}/events/{cursor}` returns up to 150 events
after the cursor with `More`; an unknown cursor returns `Refresh: true` and
the latest ID, which clients answer with a full resync.

The purge loop deletes events older than `storage.event_retention` (30 days)
in batches of 5,000, but always keeps each volume's newest, so `events/latest`
stays answerable. A client whose cursor was pruned gets `Refresh: true`.

Members of a share read the owner's stream through the same endpoints,
filtered to what they reach (`VolumeAccess::visible_events`). Their cursor
is the owner's, so it also moves past the events they do not see.

## Files

A file link is a draft (state `0`) until its first revision is sealed.
Drafts hold their name but appear in no listing and make no event, so other
clients never see half-uploaded files. Revisions are `0` draft, `1` active,
`2` obsolete; partial unique indexes allow one draft and one active
revision per file.

An upload is a conversation:

```
POST v2/volumes/{vid}/files           draft link + draft revision
GET  …/revisions/{rid}/verification   the code for verifier tokens
POST blocks                           declare each block: size, SHA-256,
                                      verifier token → one grant per block
POST <BareURL> (pm-storage-token)     payload, checked against the declaration
PUT  …/files/{lid}/revisions/{rid}    seal: all blocks stored, indices 1..n
```

Small files (about 119 KiB with thumbnails) skip all that:
`files/small` and `revisions/small` carry metadata and payloads in one
multipart request; payloads are written first, and the database
transaction then creates, records and seals at once.

The server cannot decrypt anything, but it checks integrity: each payload
matches its declared size and SHA-256, and a content block's first bytes
XOR the verification code (the last 32 bytes of the content key packet)
must equal its verifier token, proving the uploader encrypted it with that
file's content key.

### Block storage

Metadata lives in the database (`blocks`); payloads live in the blob store under
`blob_id`, in `<data_dir>/blocks/<aa>/<sha256(id)>`, or with
`[storage.s3]` as objects `<prefix>/<aa>/<sha256(id)>` in an S3-compatible
bucket (AWS, MinIO, Garage, SeaweedFS). An uploaded block's blob is its own
ID; a copied file's blocks share the original's blobs.

The S3 store checks at startup that it can list the bucket, so a wrong
endpoint, bucket or key stops the server instead of failing the first
upload. Requests time out after `timeout` (30 s) and transient failures
are retried with backoff for up to a minute. An S3 `PUT` replaces an
object whole, so an interrupted upload never leaves a partial block. S3
deletes do not report whether the object existed, so the store asks with a
`HEAD` first. Credentials fall back to the `AWS_*` environment variables
and are never printed. `s3.rs` in the conformance suite runs an SDK
upload, download and delete against a real bucket when one is configured
(ignored otherwise).

Storage URLs are `<base>/storage/blocks/{id}`, served outside `drive/`
with no session: the `pm-storage-token` is an HMAC grant
(`expires.mac(op, id, expires)`) bound to one block and one operation for
an hour, checked without a database lookup. Expired grants answer HTTP
404, the signal the SDK uses to fetch fresh ones. `server.public_url` sets
the base; unset, it follows `Host` and `X-Forwarded-Proto`.

Payloads are deleted asynchronously. A trigger on `blocks` queues a blob in
`orphan_blobs` when its last block row goes, whichever way it went (revision,
link or user deleted), and a background task deletes queued payloads every
minute. Blob IDs are never reused, so a queued blob cannot come back.

### Quota

`users.used_space` and `volumes.used_space` move with sealed content, in
the same transaction as the seal, revision delete or copy. `POST blocks`
and small uploads fail with `200001` when sealed content plus all of the
user's draft blocks would exceed `max_space`. Received mail counts too: a
message's encrypted body is added to `users.used_space` when it is stored
and removed when it is deleted.

## Trash

Trashing sets one link's state to `2` and its `trashed_at`; the partial
unique index on names only covers drafts and active links, so the name is
free at once. Descendants are left alone: they stay reachable under their
trashed folder and come back unchanged when it is restored, which needs the
name to be free again. Deleting from the trash removes the link row and
lets foreign keys cascade through the subtree, its revisions and blocks;
the orphan trigger queues payloads, and used space drops by the subtree's
sealed revisions in the same transaction. Events: trash and restore are
Update (`IsTrashed` tells them apart), delete is Delete.

## Devices

A device (a computer a desktop client backs up) is exactly a volume's root
share and root folder, made by the client, in the user's regular volume:
`devices` → share of type `3` → a parentless folder whose encrypted name is
the device's name. Clients rename a device by renaming that root with no
name hash, since a root has no siblings. `links/{lid}/context` walks up to
the parentless root to find which share a link belongs to, and the trash
listing groups by that share. Deleting a device deletes its tree like the
trash does, then its share (and with it the device row).

## Sharing

A standard share (type `2`) is a share whose root is a node below a
volume's root, with its own key locked to the owner's address and the
node's key. Members are users of the instance who accepted an invitation;
each holds a key packet for the share passphrase addressed to one of their
addresses. `services::access::VolumeAccess` decides who reads a volume: the
owner reads everything, a member reads the nodes below the shares they
belong to (an ancestor walk per link), and everyone else sees nothing.
Editors and admins may also change what is below a shared node, but not
the node itself; quota is always the volume owner's.

A public link opens a standard share to anyone holding its URL. The URL's
fragment is a password the server never sees: the client seals the share
passphrase's session key with it and hands over an SRP verifier, so
`services::public_links` runs the same SRP-6a as sign-in on that verifier
and hands visitors a session of their own (`public_sessions`, no refresh).
`VolumeAccess::visitor` then serves them the shared subtree read-only
through the `drive/unauth/` routes, which reuse the member read paths.
The same type shapes what a member reads: key packets spliced into the
share passphrase and the shared node's passphrase and name
(`psh_domain::pgp`, framing only), and no parent above the shared node.

## Observability

- One structured log line per request: method, route template, status,
  Proton code, latency, session UID, app version, request ID. Paths are
  logged as route templates and unmatched paths are redacted, so IDs, tokens
  and bodies never reach logs.
- `x-request-id` is accepted from clients and echoed, so app logs and server
  logs can be joined.
- `GET /healthz` checks the database; `GET /axion/v1/capabilities` tells clients
  they talk to a self-hosted instance and which features it has.
- `log.format = "json"` for log collectors.
- `psh diagnose` prints a JSON report to attach to a bug report: versions,
  the settings that change client behaviour, database and blob store sizes,
  and counters such as `links.file.active` or `orphan_blobs`, all taken
  from one database snapshot. It leaves out usernames, emails, the
  instance's domain and address, IDs, tokens and keys.

- Prometheus metrics at `/metrics` on a separate listener
  (`metrics.listen`, off by default; never the API port, since the
  counters describe the whole instance). The request log records each
  request into `psh_api::metrics::Metrics`: `psh_http_requests_total` by
  method, route template, status and Proton code;
  `psh_http_request_duration_seconds` per route; request and response
  bytes per route from `Content-Length`. Requests that match no route are
  counted under `unmatched`. Each scrape also reads the `psh diagnose`
  counters as `psh_instance_objects{counter=…}`. The registry is a mutex
  over ordered maps: label sets are bounded by the route table, and the
  lock is held for a few map updates per request.

- Requests whose client hangs up are dropped by hyper mid-handler; a guard
  in the request log still logs and counts them, as status 499.
- Fault injection (`[faults]`, off by default) sits between the request
  log and the handlers (`psh_api::faults`): latency presets (`lan`, `wifi`,
  `mobile`, or a base and jitter), `503` and `429` with `Retry-After`,
  `401` on authenticated requests (never on `auth/v4/refresh`), a `stall`
  that answers late after the handler ran, and `drop_response`, which
  applies the change and breaks the response. Each fires at a random
  `rate` (reproducible with `seed`) or on the first eligible request and
  every `every`th after it. The request log names the fault and
  `psh_faults_injected_total` counts it. `Services::faults` can replace the
  profile while the server runs, which the conformance tests use to sign in
  cleanly first.
- With `metrics.dashboard = true`, the loopback metrics listener serves a
  operator dashboard at `/admin/`. Traffic samples read the in-memory
  request registry. System snapshots reuse the diagnostics store and read
  aggregate quota from the same database snapshot. Account actions
  (`/admin/accounts…`: list, quota, disable, sign out) call `AdminService`,
  as the CLI does, and need the operator token from `psh admin token`
  (`psh-server/src/admin_token.rs`; only its SHA-256 is stored, in the data
  directory, and re-read per request). Quota writes take the storage write
  lock shared with block reservations. See [operator setup](ADMIN.md).

- With `metrics.fault_control = true`, the metrics listener also serves
  `/faults` (`psh-server/src/ops.rs`): `GET` shows the profile in force as
  a `[faults]` table in JSON, `PUT` replaces it (keys left out take their
  defaults; a bad profile is a `400` and changes nothing), and `DELETE`
  turns every fault off. Replacing the profile restarts the `every`
  counters and the seeded sequence. The routes have no authentication, so
  they are off by default and only for a metrics address nobody else can
  reach.

- With `[telemetry] otlp_endpoint` set, `psh serve` exports traces over
  OTLP/HTTP (`psh-server/src/telemetry.rs`). Each request's span becomes a
  server span named `METHOD /route/{template}` that continues a W3C
  `traceparent` from the client or a reverse proxy, with
  `http.request.method`, `http.route`, `http.response.status_code`,
  `proton.code`, `proton.session`, `proton.app_version`, `psh.fault` and the
  request `id` of its log line. 5xx marks a span as an error. Sampling is
  parent-based with `sample_ratio` for new traces. Batches leave on the
  exporter's own thread, so a slow or absent collector never holds up a
  request, and the last batch is flushed on shutdown. Without an endpoint,
  `psh_api::export_traces` stays off and request spans carry no
  OpenTelemetry fields.

## Extensions

Endpoints Proton does not have live under `/axion/v1/`. Real Proton answers them
with an error, so apps can probe `axion/v1/capabilities` and switch features on
only against a self-hosted instance.

### Event push

`GET axion/v1/events/stream?Volumes=a,b` is a server-sent event stream that
tells clients when to pull, so they need not poll `events/latest`. It sends
one `event: volume` frame per volume on connect, then one whenever a
volume's latest event ID changes, with data `{"VolumeID", "EventID"}`. The
frames carry no event content: clients read events through the Proton
endpoints, with the usual access checks.

A stream checks its volumes when a write request on this process succeeds
(a generation counter in a `watch` channel, so no wake-up is lost while a
check runs; writes within 200 ms share one check), and at least every 15 s,
for writes made by another process on the same database. Each check
re-authenticates the session and re-checks access, so the stream ends at
sign-out, token expiry or a removed share; it also ends after an hour.
Clients reconnect with their current token. A stream watches at most 32
volumes.

### Search

The server never sees plaintext names or content, so it cannot index them
without breaking end-to-end encryption. The design is a client-built index:
apps index locally, encrypt the index with a key only they hold, and sync it
through `axion/v1/search-indexes`, so search works across devices without
trusting the server. A server-side indexer holding an unlocked key would be
an explicit per-account opt-in, never a default.

`SearchIndexService` keeps each index as one blob in the blob store and a
`search_indexes` row with its name, size and revision. A write stores the
new blob first, under a fresh ID, then moves the row to it in one
transaction that checks the revision the client read; a refused write
deletes its blob again. Triggers queue a replaced or deleted index's blob
in `orphan_blobs`, so the same sweep that removes deleted blocks removes
it, including when the user is deleted. Which key encrypts an index, and
how it is split or merged, is up to the apps. The web client keeps one name index per
volume this way (see [WEB.md](WEB.md#search)).

### Mail

Mail reaches the server in plain text, so the rule is to encrypt it on
arrival and never keep the plain text, as Proton does. The server needs no
private key for that: it encrypts to the recipient address's public key.

A mail transfer agent (Postfix, Stalwart, ...) receives mail from the
internet and delivers it over LMTP to `mail.lmtp_listen` (`psh-mail`). The
listener refuses unknown or disabled recipients at `RCPT TO`, before the
data, and answers once per recipient after it, so the agent keeps
responsibility for retries and bounces. LMTP has no authentication: bind it
to loopback or a network only the agent reaches.

`MailService::deliver` seals the message with `PgpSealer` on the blocking
pool: the complete RFC 5322 message becomes a binary OpenPGP message in the
blob store, and a JSON header summary (senders, recipients, subject, date,
message ID, a 160-character snippet, attachment count) becomes an armored
OpenPGP message in the `mail_messages` row. Both go to the address's
primary key. The row also holds what the server needs to file and count
messages: mailbox, seen and flagged flags, arrival time and size. As with
search indexes, the body is stored first under a fresh ID and deleted again
if the row is refused, and a trigger queues a deleted message's body for
the orphan sweep.

Reading is `axion/v1/mail`. Clients decrypt with the address keys they already
unlock for Drive. Not built yet: import from IMAP or POP3 accounts (a
`MailSource` adapter that fetches, seals and stores the same way), sending
(client-encrypted, through a configured relay), and a local IMAP bridge for
ordinary mail apps, which has to run on the user's device because only
there are the keys unlocked.
