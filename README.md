# haze

Latency and loss monitoring with smoke graphs, in the spirit of SmokePing. Every step sends a
number of probes spread across the interval, keeps every round trip time, and stores the whole
distribution so a graph of last year shows the same smoke as a graph of the last hour.

![The haze dashboard: a target with its smoke graph](docs/screenshots/target.png)

## Status

Early. It runs ICMP, UDP echo, TCP connect, HTTP/HTTPS and DNS probes, stores every
step with hourly and daily rollups, evaluates alert rules, sends webhook and ntfy notifications
and serves a web dashboard from the same binary. The server side of agent mode (allowlisted signed
agents, assignment and step upload) is in; the `haze agent` command is not yet, `docs/design.md`
has the plan.

## Use

```
haze ping 1.1.1.1 -c 20
haze ping https://example.com/ --probe http -c 5
haze ping example.com --probe tcp -p 443
haze ping 8.8.8.8 --probe dns --name example.com --record AAAA
haze check haze.toml
haze run haze.toml
haze show data --last 1h
haze log tail data
haze log export data
haze log level
```

`ping` prints one smoke line: the shaded cells show where the replies fell on a 0 to scale ms
axis, `|` is the median.

```
1.1.1.1 10 pings over 5.0s, scale 0-20.0 ms
[         ░|░      ░       ░             ] loss   0% min 4.52 med 5.31 p90 9.44 max 13.4 jit 1.32 ms
```

ICMP uses unprivileged datagram sockets, so it needs no root. On Linux your group must be inside
`net.ipv4.ping_group_range` (most distributions allow every group); macOS allows it by default.
When that is refused haze falls back to a raw socket if it holds `CAP_NET_RAW`, and when it has
neither the error says which setting to change.

`haze run` and `haze check` read `haze.toml` unless given a path or `HAZE_CONFIG`. `HAZE_DATA`
overrides the data directory and `HAZE_LISTEN` the dashboard address. `haze check` parses the
config file strictly, unknown keys are an error naming the key, and `--json` prints the
effective settings as json with notify tokens redacted.

## Logging

`haze run` writes a rotating log in the data directory and echoes to stderr. The library is
picked from three maintained candidates for the file part: rotation by size with a kept count,
a non blocking writer, a level set at start, and Linux, macOS and Windows.

| Crate | Licence | Last release | Platforms | What it adds |
| --- | --- | --- | --- | --- |
| flexi_logger | MIT OR Apache-2.0 | 0.32.1, 2026-12-09 | Linux, macOS, Windows | size rotation with `KeepLogFiles`, `WriteMode::Async`, a format function per sink, a spec string per module |
| log4rs | MIT OR Apache-2.0 | 1.4.0, 2025-09-05 | Linux, macOS, Windows | size and time rotation with delete roller, but a YAML or TOML config and a heavier dependency tree |
| fern | MIT OR Apache-2.0 | 0.7.1, 2023-05-28 | any | tiny, but the level is fixed at init and it has no rotation |

The pick is flexi_logger: it is the only one of the three that rotates by size with a kept
count, writes from a background thread and formats each line through a function, which is where
redaction happens. `crates/cli/src/logging.rs` keeps only what no library gives: the panic hook,
the redaction wrapper, the startup block and the `log` commands.

`haze run` writes `haze_rCURRENT.log` in the data directory and echoes to stderr. The level is
set at start with `--log-level` or `HAZE_LOG` (off, error, warn, info, debug, trace) and the
console with `--log-console` or `HAZE_LOG_CONSOLE`. Every error carries its cause, a panic
writes its location and backtrace, and the startup block records the version, the data directory
and every configured probe. Notify tokens are redacted from log lines. `haze log
path|tail|export|level` reads the log from another shell: `path` prints where it is, `tail -n N`
the last lines, `export` the whole file, `level` the level in use.

The rotation size is measured, the retention window is a setting. A run of two targets (loopback
ICMP every 10 s and 1.1.1.1 every 60 s) writes 878 bytes a minute, a run with a failing probe
1073, so the shipped rate is the larger of the two. One file covers one day (the span of a store
day file) at that rate, rounded up to the log directory's `st_blksize` read at run time, which is
1548288 bytes on a 4096 block file system. `[storage] log_retention` (a duration such as `30d`)
sets how far back the log reaches. haze keeps the window over one file's span, rounded up, as
rotated files, plus the file being written, so a rotation never cuts into the window. The default
is `7d`, a default to change rather than a measurement: a week covers a failure noticed after a
weekend, which is the longest gap we expect between a fault and someone reading the log. `haze
check` prints the window, the file size and the kept count. Repeat the rate measurement with

```
for i in 1 2 3; do rm -rf /tmp/haze-measure/d$i; timeout 70 haze run haze.toml --no-web --data /tmp/haze-measure/d$i --for 60s; stat -c %s /tmp/haze-measure/d$i/haze_rCURRENT.log; done
```

and the test `kept_logs_hold_the_window_plus_the_current_file` fails when the shipped rate falls
outside the observed spread or the kept files no longer hold a day, a month or the default
window plus the current file.

## Dashboard

`haze run` serves the dashboard on `http://127.0.0.1:8480`. Change it with `--listen` or
`[web] listen`, turn it off with `--no-web`. Everything is inside the binary: no CDN, no Node or
Bun at run time. The client is Preact and TypeScript in `crates/web/ui` (see its README); the
built `dist/index.html` is committed, so building haze needs only cargo.

- **Targets** (`docs/screenshots/tree.png`): the tree with a status dot per target and group, tag
  filters, the last median and loss, and a small smoke graph per row.
- **Target page** (`docs/screenshots/target.png`): the smoke graph, with min to max, p10 to p90
  and p25 to p75 shaded and the median coloured by loss as SmokePing does it. Ranges 3h, 1d, 7d,
  30d and 400d, buttons to pan and zoom, drag to pan, ctrl or alt and the wheel to zoom,
  double click to reset. Hovering shows min, median, p90, max and loss for the step. Links to the
  SVG, a PNG and a share link with the range fixed.
- **Compare** (`docs/screenshots/compare.png`): up to 6 targets overlaid on one axis.
- **Incidents** (`docs/screenshots/incidents.png`): raises and clears paired into incidents, and
  the alert log.
- Dark by default with a light switch, and a layout for phones
  (`docs/screenshots/mobile-tree.png`, `docs/screenshots/mobile-target.png`).
- Graphs on one page share a time axis, and the page updates as each step finishes.

The API it uses is open for scripts and embedding:

| Endpoint | Returns |
| --- | --- |
| `/api/targets` | Targets with tags, status, active alerts and the last step |
| `/api/series/<target>?from=&to=&step=` | Merged buckets: loss, min, p10, p25, median, p75, p90, max |
| `/api/graph/<target>.svg?from=&to=&w=&h=&theme=` | The smoke graph as SVG; `.png` for a PNG |
| `/api/compare/graph.svg?targets=a,b` | The overlay graph, also as `.png` |
| `/api/alerts?target=` | Incidents and the alert log |
| `/api/events` | Server-sent events, one per finished step and per alert |
| `/metrics` | OpenMetrics: pings sent and received, an RTT histogram, last step loss and quantiles, active alerts |

Times are Unix milliseconds. The dashboard listens on localhost by default and has no login; put
it behind a reverse proxy with authentication before exposing it, or read "Public dashboards"
below.

## Public dashboards

Every target's host or url is shown on the dashboard and in `/api/targets`. To publish a
dashboard without giving away your internal addressing, set

```toml
[web]
show_addresses = "public"
```

| `show_addresses` | Shown |
| --- | --- |
| `all` (default) | Every address |
| `public` | Only addresses outside private (10/8, 172.16/12, 192.168/16), loopback, link-local, CGNAT (100.64/10), ULA (fc00::/7) and the like. A hostname is hidden when every address it resolves to is private, or when it does not resolve. A url is judged by its host |
| `none` | No address |

A target or group can also set `hide_address = true`, which its children inherit, to hide one
address whatever the global setting. Hostnames are resolved once when haze starts.

A hidden address is left out of `/api/targets` (no `address` field) and the dashboard shows
just the probe. Paths and titles are always shown, so name targets with that in mind. Nothing
else the web server sends carries an address: series, graphs, `/api/alerts`, `/api/events` and
`/metrics` are keyed by target path. Webhook and ntfy notifications carry the path too, never
the address, so they need no setting. `haze check` still prints every address, since only the
operator runs it.

## Release archives

Each `v*` tag publishes `haze-<tag>-linux-x86_64.tar.gz` and `haze-<tag>-linux-aarch64.tar.gz`
(static musl binary, LICENSE, README, systemd unit) with a `.sha256` file, built by
`.github/workflows/release.yml`. Use the binary as an agent on any Linux host with no libc.

## Agents

A remote vantage point is an agent the server allowlists by Ed25519 public key. Its steps are
stored in `<storage dir>/<target path>@<agent>/` and drawn as one more series on the target's
graph. A target with no agents is unchanged.

On the remote host: `haze agent keygen --out agent.key` prints the public key for the allowlist,
then `haze agent run --server http://HOST:8480 --name NAME --key agent.key --data agent-data`
fetches the assignment, probes, stores steps locally and pushes them. After an outage it back
fills from the server's acknowledged cursor.

```toml
[agents]
max_batch_steps = 1000
skew = "300s"

[[agents.list]]
name = "edge"
public_key = "haze:base64 of the 32 byte public key"
tags = ["dns"]
```

Unknown keys are an error. `max_batch_steps` and `skew` are optional, the values shown are the
defaults: a batch holds at most 1000 steps, and a request whose timestamp is more than 300 s from
the server clock is refused (300 s is the clock skew Kerberos and AWS request signing allow).
`haze check` lists each agent with a short key fingerprint, never the key.

An agent is assigned every target that shares at least one tag with it. Requests go to the
dashboard listener and carry `x-haze-agent`, `x-haze-timestamp` (unix ms), `x-haze-nonce` and
`x-haze-signature` (base64 Ed25519 over a version byte, method, path, timestamp, nonce and the
SHA-256 of the body). A nonce is accepted once per agent inside the skew window.

- `GET /agent/v1/assignment` returns `{agent, targets}` with each target's probe settings.
- `POST /agent/v1/steps` takes `{target, cursor: {from, to}, steps: [{start_ms, step_ms,
  rtts_us, duplicates, reordered, refused}]}` and answers with the highest cursor stored. A
  repeated batch changes nothing.

Refusals: 400 malformed headers, 401 unknown agent or no signature, 403 bad signature or stale
timestamp, and a batch for a target the agent is not assigned, 409 replayed nonce. Each is logged with its
reason and never with the signature or key bytes.

Signing uses `ring`, which `haze-core`, `rustls` and `rustls-webpki` already pull in (`cargo tree -i ring`), so the build gained no crate. Candidates, read from crates.io on 2026-12-17:

| Candidate | Licence | Version | Last release |
|---|---|---|---|
| ring | Apache-2.0 AND ISC | 0.17.14 | 2025-03-11 |
| ed25519-dalek | BSD-3-Clause | 3.0.0 | 2026-07-06 |
| ed25519-compact | MIT | 2.6.1 | 2026-11-07 |

## Config

One TOML file. A table with `host` or `url` is a target; any other table is a group whose
settings its children inherit. Tags and alerts add up down the tree.

```toml
[defaults]
step = "60s"
timeout = "2s"

[storage]
dir = "/var/lib/haze"
log_retention = "7d"

[web]
listen = "127.0.0.1:8480"

[[notify]]
kind = "ntfy"
url = "https://ntfy.sh/my-haze-alerts"

[[notify]]
kind = "webhook"
url = "https://example.net/hooks/haze"
token = "sent as a bearer token"
tags = ["dns"]

[alerts.loss]
when = "loss >= 10% for 3 steps"
comment = "sustained packet loss"

[alerts.slow]
when = "median > 2x baseline 3 of 5"

[alerts.refused]
when = "refused >= 1 for 3 steps"

[targets.ping]
tags = ["icmp"]
alerts = ["loss", "slow"]

[targets.ping.cloudflare]
host = "1.1.1.1"

[targets.ping.google]
host = "8.8.8.8"

[targets.dns]
tags = ["dns"]
alerts = ["loss", "slow"]
probe = "dns"
name = "example.com"
record = "A"

[targets.dns.cloudflare]
host = "1.1.1.1"

[targets.dns.google]
host = "8.8.8.8"

[targets.web.example]
url = "https://example.com/"

[targets.mail.mx]
host = "mx.example.com"
probe = "smtp"
```

Per target settings: `probe` (`icmp`, `tcp`, `udp`, `http`, `dns`, `smtp`), `step` (at
least 5 s), `pings` (1 to 20), `timeout`, `family` (4 or 6), `source`, `size`, `tos`, `port`,
`method` (`HEAD` or `GET` for http), `allow_aggressive`, `hide_address`, `tags`, `alerts`,
`depends`. A `url`
starting with `https://` or `http://` picks the http probe.

- The **http** probe sends `HEAD` unless `method` is set, and switches to `GET` for good if the
  server answers `HEAD` with 405 or 501. 429 and 503 are recorded as `refused`, not loss.
- The **dns** probe asks the server in `host` (port 53 unless `port` is set) for `name` with
  `record` (`A`, `AAAA`, `NS`, `MX`, `TXT`, `SOA` or `CNAME`; `A` by default) and times the
  answer. NXDOMAIN counts as an answer; SERVFAIL and REFUSED count as lost.
- The **smtp** probe connects (port 25 unless `port` is set), reads the `220` banner, sends
  `QUIT` and times connect to banner, so the mail server logs an ordinary session instead of a
  dropped connect. A `421` or `554` banner counts as a refusal and makes haze back off.

## Being a good neighbour

Every tcp, http or smtp ping is a full connection, and a service that sees too many from
one address will rate limit or ban it (fail2ban, Stalwart's auto-ban, Cloudflare).
So haze keeps its connection rate low by default:

| Probe | Default when `pings` is not set |
| --- | --- |
| icmp, udp | 20 per step (60 s) |
| dns | 5 per step |
| tcp | 3 per step |
| http, smtp | 1 per step |

- **A cap per host.** All connection targets that share one host and port share one budget of
  6 connections a minute. `haze check` and `haze run` refuse a config that would go over it, and
  name the target and the rate. Set `allow_aggressive = true` on a target you own to lift the
  cap; the budget then grows to what the config asks for.
- **One limiter per host.** While running, the pings of every target on one host and port go
  through one queue that spaces them at least 10 s apart (60 s / 6), so five http targets on one
  site do not add up to five times the traffic.
- **Backing off.** A 429 or 503, a refused WebSocket upgrade, a TCP reset, a TLS alert or an
  SMTP 421 doubles that target's step, up to an hour. A `Retry-After` in seconds is honoured
  when it is longer. Three clean steps in a row bring the step back. The dashboard and the run
  log show "backing off" with the reason and when the next step is due.
- **Polite connections.** Requests carry `User-Agent: haze/<version> (+https://github.com/v0l/haze)`.
  Connections are closed with a FIN after the answer, never a reset, and connection pings are
  placed at a random point in their slot of the step so they never arrive in step with the
  clock.
- `haze check` warns when a plain tcp probe targets port 22, 25 or 587, and points to icmp or
  the smtp probe.

Alert rules: a metric (`loss`, `min`, `median`, `mean`, `max`, `p10` to `p99`, `jitter`,
`smoke`), a comparison and a threshold in ms, % or `Nx baseline`, then an optional window
(`for 3 steps`, `3 of 5`). SmokePing patterns work too: `loss pattern ==0%,==0%,>20%,>20%`.
`refused` counts the pings a server turned away in a step and takes a plain count:
`refused >= 1 for 3 steps`.

Notifications go to every `[[notify]]` route whose `tags` match the target, or to every route
with no `tags`. `webhook` posts JSON (`target`, `alert`, `event`, `at_ms`, `text`, `comment`,
`loss`, `median_ms`); `ntfy` posts the text with a title, priority and tags. Server errors are
retried twice.

## Docker

Images for linux/amd64 and linux/arm64 are at `ghcr.io/v0l/haze`: `latest` and `sha-<commit>`
follow main, and release tags publish `0.1.0` and `0.1`. The image is a static binary on
`scratch`, runs as user 65532 and keeps its data in the `/data` volume.

```
docker pull ghcr.io/v0l/haze:latest
docker run -d --name haze --restart unless-stopped \
  --sysctl net.ipv4.ping_group_range="0 2147483647" \
  -v $PWD/haze.toml:/haze.toml:ro -v haze-data:/data \
  -p 8480:8480 ghcr.io/v0l/haze:latest
```

ICMP inside a container needs one of two things. `--sysctl net.ipv4.ping_group_range="0 2147483647"`
allows unprivileged ping sockets in the container's network namespace, which is the preferred way.
Otherwise haze uses a raw socket, which needs `CAP_NET_RAW`: Docker grants it by default, but
with `--cap-drop ALL` or a runtime that drops it add `--cap-add NET_RAW`. With neither, ICMP
targets fail with an error naming both flags. The other probes need nothing.

The config's `[web] listen` and `[storage] dir` are overridden in the image by `HAZE_LISTEN`
(`0.0.0.0:8480`) and `HAZE_DATA` (`/data`). For Compose, copy
[`docker-compose.example.yml`](docker-compose.example.yml) next to your `haze.toml`:

```yaml
services:
  haze:
    image: ghcr.io/v0l/haze:latest
    restart: unless-stopped
    ports:
      - "8480:8480"
    volumes:
      - ./haze.toml:/haze.toml:ro
      - haze-data:/data
    sysctls:
      net.ipv4.ping_group_range: "0 2147483647"

volumes:
  haze-data:
```

## Build

```
cargo build --release
cargo test
cd crates/web/ui && bun install && bun run check
```

After changing the dashboard, `bun run build` in `crates/web/ui` and commit `dist/index.html`;
`cargo test` fails while it is stale.

## License

GPL-3.0-or-later. The embedded DejaVu Sans Mono font is under the Bitstream Vera license
(`crates/web/assets/DejaVuSansMono.LICENSE`).
