# Drive administration

## Dashboard

Enable the dashboard and restart `psh serve`.

```toml
[metrics]
listen = "127.0.0.1:9464"
dashboard = true
```

Open `http://127.0.0.1:9464/admin/` directly in your browser. The dashboard
listens on loopback and accepts loopback Host values. It shows
instance-wide traffic and storage, and, once unlocked with the operator
token, lists accounts and changes them. For a remote native deployment,
forward the port over SSH with `ssh -N -L 9464:127.0.0.1:9464 host`.
Container deployments need access to the listener in the container's network
namespace. The default Compose configuration exposes the public Drive port
through Caddy. It provides shell access for the operator commands below.

- **Live traffic** samples every five seconds while the page is open. It
  reports request rate, average time to response headers, HTTP 5xx share, and
  traffic measured from available Content-Length headers. The two-minute
  chart starts collecting when the page opens. Pause freezes the sample. Resume
  fetches a fresh baseline.
- **API routes** shows cumulative requests, bucketed p95 response latency,
  and HTTP 5xx counts per route template since startup. A p95 beyond the last
  histogram bucket appears as `> 10 s`. Filter by route or 5xx and sort by
  request count, latency or errors. Filters apply only to the route table.
- **System snapshot** shows the database version, schema, sessions, pending
  blob cleanup, and aggregate account quotas. Refresh runs a new database
  snapshot. Download saves the redacted snapshot as JSON. These reads use
  the database counters and skip object-store enumeration.

- **Accounts** needs the operator token. Run `psh admin token` on the server
  and paste the token into the page; the tab keeps it until it closes or you
  press Lock. The table lists each account's usage, quota and status.
  **Set quota** takes sizes such as `100GiB` or `0`. **Disable** blocks
  sign-in and ends every session; **Enable** lifts that. **Sign out** ends
  every session but leaves the account usable.

The operator token is stored only as a SHA-256 hash in `admin-token` in the
data directory. Running `psh admin token` again replaces it, and the running
server accepts only the new token from then on. `psh admin revoke` deletes
it and turns the account actions off. Without a token the actions answer
`403`, so a dashboard that is only watched never needs one. Every action
still requires a loopback Host and a same-origin request, so another site
open in the same browser cannot reach them.

The dashboard is opt-in. Prometheus continues to scrape `/metrics` for
long-term history, and configured OpenTelemetry exporters can capture traces.

## Invites

```sh
psh invite create --quota "100 GiB" --expires 7days
psh invite list
psh invite revoke <id>
```

`psh invite create` prints a link of the form
`https://drive.example.org/signup#<token>`. It is shown once and works
once. Whoever opens it picks a username and password; the browser makes
the account's keys and SRP verifier, so the server never sees the
password, then signs in and creates the photos volume. The address is
`<username>@<instance.domain>`, the quota is the invite's (default
`instance.default_quota`). Only the token's SHA-256 is stored. A used
invite stays in the list with the account it made; `revoke` removes it, or
closes an open one. Wrong tokens count toward the same throttle as wrong
passwords. Links use `server.public_url`, or `https://<instance.domain>/`
when it is unset.

## Receiving mail

The server stores mail for its addresses (`<username>@<instance.domain>`),
encrypted to each recipient on arrival. It does not talk to the internet
itself: run a mail transfer agent such as Postfix or Stalwart for the
domain (MX record, TLS, spam filtering) and have it deliver over LMTP.

```toml
[mail]
lmtp_listen = "127.0.0.1:2424"   # only the transfer agent may reach this
max_message_size = "32 MiB"
```

Postfix, for example:

```
virtual_mailbox_domains = drive.example.org
virtual_transport = lmtp:inet:127.0.0.1:2424
```

Unknown recipients are refused before the message is sent, a full account
answers `552 5.2.2`, and the agent bounces or retries as usual. Mail
counts against the account's quota. Apps read it through `x/v1/mail`.

## Accounts and quotas

```sh
psh user list
psh user quota alice "100 GiB"
psh diagnose --output report.json
```

Quota changes affect the next upload reservation. Lowering a quota below
current use preserves the account's data and blocks additional reservations
until usage drops or the quota goes up. Set `0 B` to block new storage.
`psh user list` shows each account's usage and limit. The dashboard totals
include disabled accounts and use encrypted storage accounting. Totals
saturate at the maximum signed 64-bit byte count.

`psh diagnose` includes the database counters, redacted configuration, and a
physical inventory of the blob backend. Run it explicitly when you need that
inventory. Account creation, login controls, session revocation, and TOTP
enrollment are available through `psh user --help`; quota, disabling and
signing out are also on the dashboard. For Compose, run these
commands with `docker compose -f deploy/compose.yaml exec psh psh` in place
of `psh`.

## Backup and restore

```sh
psh backup /srv/backups/psh
psh restore /srv/backups/psh      # into an empty data_dir, server stopped
```

`psh backup` writes `psh.sqlite`, a consistent snapshot taken with SQLite's
`VACUUM INTO`, then copies `blocks/`, then writes `backup.json`. The server
may keep running. Blocks never change once written, so backing up into the
same directory again copies only new blocks; blocks deleted since an earlier
backup stay in the directory, which is harmless. To keep several
generations, back up into a fresh directory or snapshot the backup directory
with your filesystem or backup tool.

The snapshot is taken before the blocks are copied, so every block it refers
to is in the backup, unless it was deleted while the backup ran, and then
it belonged to a file that was already gone.

`psh restore` refuses a data directory that already holds a database. Stop
the server, move the old `data_dir` aside, restore, then start the server.

With PostgreSQL (`storage.database_url`), back up the database with
`pg_dump` first and run `psh backup` after it for the blocks; restore with
`pg_restore`, then `psh restore` for the blocks. With S3 block storage, back
up the bucket with its own tooling (versioning, replication, `rclone`); the
backup then holds only the database.

With Compose, mount a host directory and run
`docker compose -f deploy/compose.yaml exec psh psh backup /backup`.

Backups hold the same end-to-end encrypted data as the server: names and
contents stay encrypted, but account metadata, sizes and the session table
do not. Store them as carefully as the server's disk.

### Email an invitation

Configure the external provider’s SMTP submission service in the configuration
used by the CLI. IMAP reads an existing mailbox. The inbound LMTP listener
and the outgoing SMTP settings operate independently.

```toml
[server]
public_url = "https://drive.example.org"

[smtp]
host = "smtp.example.org"
port = 587
tls = "starttls"
from = "Drive <drive@example.org>"
username = "drive@example.org"
password_file = "/run/secrets/psh_smtp_password"
```

With implicit TLS use port 465 and `tls = "implicit"`. Supply the provider’s
SMTP credential or app password as the contents of the password file.
For Docker Compose, mount the configuration and secret into the psh service,
set `PSH_CONFIG` to the mounted TOML file and grant the container user read
access. All settings also accept environment overrides such as
`PSH_SMTP__HOST` and `PSH_SMTP__PASSWORD_FILE`.

For example, this Compose override uses environment settings and a mounted
secret, with the password stored in a private file outside the repository:

```yaml
services:
  psh:
    environment:
      PSH_SMTP__HOST: smtp.example.org
      PSH_SMTP__PORT: "587"
      PSH_SMTP__TLS: starttls
      PSH_SMTP__FROM: drive@example.org
      PSH_SMTP__USERNAME: drive@example.org
      PSH_SMTP__PASSWORD_FILE: /run/secrets/psh_smtp_password
    secrets:
      - psh_smtp_password
secrets:
  psh_smtp_password:
    file: /path/on/host/to/smtp-password
```

Recreate the service with the override, then run:

```sh
docker compose exec -T psh psh invite create --email person@example.org --expires 24h
```

The command submits the one-time signup link over authenticated TLS.
A delivery error revokes the newly created invite. SMTP acceptance confirms
submission to the provider. Account password recovery additionally needs a
verified recovery address and a way to unlock the user's encrypted keys.

### Unlock through a loopback relay

Leave the relay running, open `http://127.0.0.1:9464/admin/`, then paste
the token into **Accounts → Operator token** and select **Unlock**. If the
browser denies clipboard access, focus the field and use the standard paste
shortcut. **Lock** reveals the field again. The relay terminal carries HTTP
traffic and needs no keyboard input. Generate tokens in the running psh
container with its active configuration and data volume. Each issuance
replaces the preceding token.
