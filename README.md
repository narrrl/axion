# Axion

A self-hosted, end-to-end encrypted drive. Axion is a server and a web app:
files, photos, sharing and public links, encrypted in the browser, so the
server only ever stores ciphertext.

The server speaks the Proton Drive API, so apps built on
[proton-sdk-rs](https://github.com/narrrl/proton-sdk-rs)
([proton-drive-linux](https://github.com/narrrl/proton-drive-linux),
[Proton Gallery](https://github.com/narrrl/proton-gallery),
[Proton Stream](https://github.com/narrrl/proton-stream)) run against your own
hardware too. The repository and crates keep the working name
`proton-drive-selfhosted`; the command is `psh`.

> [!NOTE]
> Unofficial and not affiliated with or endorsed by Proton AG. It does not
> connect to Proton in any way. "Proton" names the API it is compatible
> with.

## Install with Docker

You need a machine with Docker and a public hostname pointing at it.

```sh
git clone https://github.com/narrrl/proton-selfhosted && cd proton-selfhosted
PSH_DOMAIN=drive.example.org docker compose -f deploy/compose.yaml up -d
docker compose -f deploy/compose.yaml exec psh psh invite create
```

Caddy obtains a certificate for `PSH_DOMAIN`. Open the invite link, choose
a username and password, and you are in `https://drive.example.org/web/`.
Use `psh user create <name>` instead to make an account from the command
line.

Next steps, all in [docs/ADMIN.md](docs/ADMIN.md): the operator dashboard,
emailing invites, backups, PostgreSQL or S3 storage, and upgrades.

## What works

- **Files:** upload (folders too), download, previews of images, PDFs,
  text, audio and video (video plays and seeks before it is downloaded),
  versions, move, copy, Trash, search by name, live updates between tabs and
  devices.
- **Photos:** timeline, albums, favorites, uploads from the browser.
- **Sharing:** with other users on the instance (viewer or editor), and
  public links with a password, an expiry or upload rights.
- **Accounts:** invite-only sign-up, two-factor with recovery codes,
  sessions, password change, quotas.
- **Operations:** dashboard, audit log, scheduled backups, Prometheus
  metrics, OpenTelemetry traces, `psh diagnose` for bug reports.
- **Proton apps:** the published `proton-sdk` and `proton-drive-rs` crates
  pass the conformance suite; proton-drive-linux mounts My Files with
  `pdfs login --server <url>`. See [docs/API_COVERAGE.md](docs/API_COVERAGE.md).

## Not yet

This is a first release by one person. Back up your data (`psh backup`, or
`backup.interval`) and expect rough edges.

- Photos saved from someone else's shared album are stored, but the SDK
  cannot open them yet.
- Listings show a file's encrypted size, slightly larger than the original.
- No official Proton app (Android, iOS, Windows, macOS) can sign in: they
  only talk to Proton's servers.
- Video playback needs a browser with service workers (all current ones);
  without one, a video downloads in full before it plays.
- Mail is received and stored encrypted, but there is no mail client in the
  web app.

Report security problems privately: see [SECURITY.md](SECURITY.md). Changes
are listed in [CHANGELOG.md](CHANGELOG.md).

## Run from source

```sh
cargo run -- user create alice          # prompts for a password
cargo run -- serve                      # http://127.0.0.1:8080/
```

For the web app, build its assets first: see [web setup](docs/WEB.md).
Point an SDK client at it:

```rust
let config = ProtonClientConfiguration::new("external-drive-myapp@1.0.0")
    .with_base_url("http://127.0.0.1:8080/");
```

Plain HTTP is fine on localhost. For anything else, put it behind TLS with
a publicly trusted certificate (clients use the webpki root store, so
self-signed certificates are rejected): `deploy/compose.yaml` runs it behind
Caddy.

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

MIT, see [LICENSE](LICENSE).
