# Drive administration

## Dashboard

Enable the dashboard and restart `psh serve`.

```toml
[metrics]
listen = "127.0.0.1:9464"
dashboard = true
```

Open `http://127.0.0.1:9464/admin/` directly in your browser. The dashboard
listens on loopback and accepts loopback Host values. It includes a read-only
view of instance-wide traffic and storage. For a remote native deployment,
forward the port over SSH with `ssh -N -L 9464:127.0.0.1:9464 host`.
Container deployments need access to the listener in the container's network
namespace. The default Compose configuration exposes the public Drive port
through Caddy. It provides shell access for the operator commands below.

- **Live traffic** samples every five seconds while the page is open. It
  reports request rate, average time to response headers, HTTP 5xx share, and
  traffic measured from available Content-Length headers. The two-minute
  chart starts collecting when the page opens.
- **API routes** shows cumulative requests, bucketed p95 response latency,
  and HTTP 5xx counts per route template since startup. A p95 beyond the last
  histogram bucket appears as `> 10 s`.
- **System snapshot** shows the database version, schema, sessions, pending
  blob cleanup, and aggregate account quotas. Refresh runs a new database
  snapshot. Download saves the redacted snapshot as JSON. These reads use
  the database counters and skip object-store enumeration.

The dashboard is opt-in. Prometheus continues to scrape `/metrics` for
long-term history, and configured OpenTelemetry exporters can capture traces.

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
enrollment are available through `psh user --help`. For Compose, run these
commands with `docker compose -f deploy/compose.yaml exec psh psh` in place
of `psh`.
