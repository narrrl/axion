# Axion administration

## Dashboard

Enable the dashboard and restart `psh serve`.

```toml
[metrics]
listen = "127.0.0.1:9464"
dashboard = true
```

Open `http://127.0.0.1:9464/admin/` in your browser; the listener's root
redirects there. The dashboard listens
on loopback and accepts only loopback Host values. For a remote native
deployment, forward the port over SSH with
`ssh -N -L 9464:127.0.0.1:9464 host`.

In a container, loopback is the container's own, and the host cannot reach
it. Set `PSH_METRICS__LISTEN=127.0.0.1:9464` and
`PSH_METRICS__DASHBOARD=true`, then tunnel into the container's network
namespace from your machine (needs `socat` locally and Docker on the host):

```sh
socat TCP-LISTEN:9464,bind=127.0.0.1,reuseaddr,fork \
  'EXEC:"ssh -T host docker run --rm -i --network container:<psh container> busybox:1.37.0 nc 127.0.0.1 9464"'
```

Then open `http://127.0.0.1:9464/`. Get the token with
`docker exec <psh container> psh admin token`.

Everything except the overview's traffic and counters needs the operator
token. Run `psh admin token` on the server and paste the token into the
page. The tab keeps it until it closes or you select **Lock**.

### On the API port

Containers usually expose only the Drive port. To reach the dashboard
there, turn on:

```toml
[metrics]
dashboard_public = true
```

The dashboard is then also served at `https://drive.example.org/admin/`.
On that port every route, traffic and counters included, needs the operator
token. The token travels in an `Authorization` header, which other sites
cannot make a browser send, and cross-site requests are refused. Serve the
API over HTTPS before turning this on, and treat the token like a root
password. The option is off by default.

### Sections

- **Overview** samples live traffic every five seconds: request rate,
  average time to response headers, the share of HTTP 5xx answers, and
  traffic from `Content-Length` headers. The chart covers the last two
  minutes and starts when the page opens. **API routes** lists requests,
  bucketed p95 latency and 5xx counts per route template since startup.
  **Health** shows whether the database answers and how fast, the block
  storage, outbound email, mail intake, and the last run of each background
  job. **System snapshot** shows database counters and aggregate quotas;
  **Download** saves it as JSON.
- **Accounts** lists every account with its usage, quota and status. Search
  by name or address, filter by status, and sort by name, usage or age.
  Select an account for its details: signed-in sessions, which you can end
  one at a time, and every action. **Change quota** takes sizes such as
  `100GiB` or `0`. **Disable** blocks sign-in and ends every session.
  **Sign out everywhere** ends every session but leaves the account usable.
  **Remove two-factor** helps someone who lost their authenticator; verify
  who is asking first. **Delete** removes the account and everything it
  owns, and asks for the username again.
- **Invites** makes sign-up links like `psh invite create` (see
  [Invites](#invites)), with a quota and an expiry of up to 90 days. The
  link is shown once. With `[smtp]` configured, the dashboard can email it
  instead (see [Email an invitation](#email-an-invitation)). Open invites
  can be revoked, and used or expired ones removed from the list.
- **Audit log** records every account, invite, settings and plugin
  change made from the dashboard, and account and invite changes made
  with the `psh` command: when, what, which account or invite, who
  (dashboard or command) and whether it worked. Accounts created through
  an invite link appear as "Signed up with invite". It never holds tokens,
  passwords, keys or file names. Entries are kept for 400 days. **Export
  CSV** downloads the log.
- **Plugins** is the plugin store (see [docs/PLUGINS.md](PLUGINS.md)).
  **Browse** lists what the repositories offer, with the file types each
  plugin previews and the themes it brings. **Install** shows where the
  package comes from and the permissions it asks for, then installs in the
  background: the card shows the download, the check against the signed
  index and the unpacking as they happen, and a failed install says why
  and leaves the installed version alone. **Installed** turns plugins on
  or off for everyone and removes them; an **Update** button appears when
  a repository offers a newer version. **Repositories** adds a repository
  by address and public key (its index must verify) and removes added
  ones. A repository that cannot be read is named above the list. A
  plugin with settings has a **Settings** button (also `psh plugin config
  <id> --set key=value`). A plugin that runs on the server and fails five
  times in a row is turned off, with the reason on its card; turning it on
  again retries it. Every change is in the audit log as `plugin.*`.
- **Settings** changes the instance at runtime, without a restart: the
  **name** users see (in titles and on the sign-in page, replacing the
  Axion wordmark), an **announcement** shown above every page of the web
  app, the **default quota** for new accounts and invites, and **trash
  retention** in days (`0` keeps items until the user deletes them). A
  blank field falls back to the configuration file (`instance.name`,
  `instance.default_quota`, `trash.retention`). Every change is in the
  audit log as `settings.update`. Expired trash is deleted hourly
  (`jobs.trash_interval`); the web app tells users how long items stay.
- **Configuration** shows the effective configuration with passwords, keys
  and database URLs redacted, as `psh config` prints it.

The operator token is stored only as a SHA-256 hash in `admin-token` in the
data directory. Running `psh admin token` again replaces it, and the running
server accepts only the new token from then on. `psh admin revoke` deletes
it and turns the protected routes off; they then answer `403`, so a
dashboard that is only watched never needs a token.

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
when it is unset. The dashboard's **Invites** section does the same.

## Email an invitation

Configure your mail provider's SMTP submission service. The server sends
invite links through it from the dashboard and from
`psh invite create --email`. It is independent of the LMTP listener that
receives mail.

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
For Docker Compose, `deploy/compose.yaml` already mounts `deploy/psh.toml`
as the configuration (`PSH_CONFIG=/etc/psh/psh.toml`); add settings there,
mount the secret into the psh service and grant the container user read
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
counts against the account's quota. Apps read it through `axion/v1/mail`.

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
enrollment are available through `psh user --help`; quota, disabling,
signing out, removing two-factor and deletion are also on the dashboard. For Compose, run these
commands with `docker compose -f deploy/compose.yaml exec psh psh` in place
of `psh`.

Old versions of files count against the quota until they are deleted.
Set `[versions] keep = 10` to keep at most ten old versions per file, and
`[versions] retention = "90days"` to delete versions older than that; the
current version always stays. Both are checked as often as the trash
(`jobs.trash_interval`).

## Upgrades

Back up first (`psh backup`, or check the dashboard's last scheduled run).
Then pull and rebuild:

```sh
git pull
docker compose -f deploy/compose.yaml up -d --build
```

The server migrates the database on start; migrations only add, so the
backup restores into the old version if you need to go back. Read the
[changelog](../CHANGELOG.md) for steps a release needs. Native installs:
stop `psh serve`, replace the binary and web assets, start it again.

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

### Scheduled backups

Set `backup.interval` (for example `"1day"`) and the server backs up by
itself, as `psh backup` does, into `backup.dir` (`backups/` under the data
directory when unset). Each run copies only new blocks and replaces
`psh.sqlite`; the previous snapshot moves to
`history/psh-<unix seconds>.sqlite`, and only the newest `backup.keep`
(default 7) stay. Blocks are never removed from the backup, so every kept
snapshot restores: copy it over `psh.sqlite` in the backup, then run
`psh restore`. The backup grows with everything ever uploaded; start a
fresh directory now and then to drop deleted files' blocks. The
dashboard's overview shows the last run. The shipped `deploy/compose.yaml`
writes them to the `psh-backups` volume; back that volume up to another
disk. With PostgreSQL or S3 the same caveats as above apply.

Backups hold the same end-to-end encrypted data as the server: names and
contents stay encrypted, but account metadata, sizes and the session table
do not. Store them as carefully as the server's disk.
