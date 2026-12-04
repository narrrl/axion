# proton-drive-selfhosted

A self-hosted server that speaks the Proton Drive API, so apps built on
[proton-sdk-rs](https://github.com/narrrl/proton-sdk-rs)
([proton-drive-linux](https://github.com/narrrl/proton-drive-linux),
[Proton Gallery](https://github.com/narrrl/proton-gallery),
[Proton Stream](https://github.com/narrrl/proton-stream)) can run against
your own hardware.

> [!NOTE]
> Unofficial and not affiliated with or endorsed by Proton. It does not
> connect to Proton in any way.

Why:

- **Diagnostics.** Every request is logged server-side with route, status,
  Proton code, latency and session, so client bugs become visible.
- **Performance work.** A controllable server on the LAN instead of a remote
  one, with fault-injection profiles, Prometheus metrics and OpenTelemetry
  traces.
- **Mail.** A mail transfer agent delivers over LMTP; each message is
  encrypted to its recipient on arrival and read through `x/v1/mail`.
- **Search and other extras** under an `x/v1/` extension namespace that apps
  detect at runtime.
- **Self-hosting.** Your data stays end-to-end encrypted: the server stores
  ciphertext and never sees a password or passphrase.

## Web Drive and Account

Open `/web/` on the instance to sign in with a provisioned account. The
browser can browse, upload, download and preview encrypted files, play
supported media progressively, manage folders and Trash, and edit the
account display name. Docker builds and
installs the browser assets. For source builds, see [web setup](docs/WEB.md).


## Status

Milestones 1 to 5 of the [plan](docs/ARCHITECTURE.md) are done: sign-in
(SRP, TOTP, refresh, logout), account endpoints, the drive folder tree with
its event stream, files (block and single-request small uploads,
downloads, revisions, thumbnails, copies, folder sizes, quota), the trash
and devices. Photos are in progress: each account gets a photos volume,
and photo uploads, the timeline, related photos, duplicate detection,
tags, favorites and albums work. Sharing is in progress: users share
nodes with each other, invite, accept, manage members and read what is
shared with them, and editors change what is shared. Albums can be
shared and listed by their members; the server also takes photos saved
from a shared album, which the SDK cannot open yet. Public links and
bookmarks work too. All pass the conformance suite against the
published `proton-sdk` and `proton-drive-rs` crates. proton-drive-linux
signs in with `pdfs login --server <url>` (or the login page's Advanced
section) and mounts My Files from a self-hosted instance. See
[docs/API_COVERAGE.md](docs/API_COVERAGE.md).

## Quick start

```sh
cargo run -- user create alice          # prompts for a password
cargo run -- serve                      # http://127.0.0.1:8080/
```

Point a client at it:

```rust
let config = ProtonClientConfiguration::new("external-drive-myapp@1.0.0")
    .with_base_url("http://127.0.0.1:8080/");
```

Plain HTTP is fine on localhost. For anything else, put it behind TLS with
a publicly trusted certificate (clients use the webpki root store, so
self-signed certificates are rejected): see `deploy/compose.yaml`, which
runs it behind Caddy.

## Commands

| Command | |
|---|---|
| `psh serve` | Run the server |
| `psh config` | Print the effective configuration |
| `psh healthcheck` | Exit 0 when the server on `server.listen` answers `/healthz` (the container image's `HEALTHCHECK`) |
| `psh serve` with `metrics.listen` set | Also serve Prometheus metrics at `/metrics` on that address |
| `metrics.dashboard = true` | Open the operator dashboard at `/admin/` on the loopback metrics listener ([setup](docs/ADMIN.md)) |
| `psh diagnose [--output report.json]` | Print a report to attach to a bug report (counts and versions, no names or IDs) |
| `psh user create <name> [--email] [--quota "100 GiB"] [--password-stdin]` | Provision an account and its photos volume |
| `psh user photos <name> [--password-stdin]` | Give an older account a photos volume (needs its password) |
| `psh user list` | List accounts and their storage usage |
| `psh invite create [--quota "100 GiB"] [--expires 7days]` | Print a one-time sign-up link; the person chooses their username and password in the browser |
| `psh invite list`, `psh invite revoke <id>` | Show invites and who used them; remove one |
| `psh user quota alice "100 GiB"` | Change an existing account’s storage quota |
| `psh user delete <name> [--yes]` | Delete an account and its data |
| `psh user disable/enable <name>` | Block or allow sign-ins |
| `psh user sign-out <name>` | End all sessions |
| `psh user totp enable/disable <name>` | Manage two-factor authentication |

Configuration: `deploy/psh.example.toml`, or `PSH_<SECTION>__<KEY>`
environment variables.

## Development

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

`cargo test -p psh-conformance` starts real servers and drives them with the
SDK. Run it after every SDK bump.

Metadata lives in SQLite by default and in PostgreSQL with
`storage.database_url`. To run the store and conformance tests on
PostgreSQL as well, point `PSH_TEST_POSTGRES_URL` at a server whose user
may create databases; each test gets a new `psh_test_…` database:

```sh
docker run -d --rm --name psh-pg -e POSTGRES_USER=psh -e POSTGRES_PASSWORD=psh \
    -p 127.0.0.1:5432:5432 postgres:17-alpine
PSH_TEST_POSTGRES_URL=postgres://psh:psh@127.0.0.1/psh cargo test --workspace
```

## License

MIT
