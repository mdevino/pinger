# pinger

A long-running latency and packet-loss monitor for Windows and Linux. It keeps
timestamped evidence of intermittent connection problems that you can show to
your ISP.

```
2026-12-27 14:32:05.123  gateway     192.168.0.1  seq=842      0.61 ms
2026-12-27 14:32:05.123  isp         200.1.2.3    seq=842          timeout
2026-12-27 14:32:05.123  cloudflare  1.1.1.1      seq=842          timeout
2026-12-27 14:32:03.120  OUTAGE     isp (200.1.2.3): no replies since 14:32:03 (3 lost)
...
2026-12-27 14:33:41.120  RECOVERED  isp (200.1.2.3): outage lasted 1m38s, 98 probes lost
```

## Build

```sh
cargo build --release          # target/release/pinger(.exe)
```

To cross-compile the Windows binary from Linux/WSL: `cargo xwin build --release --target x86_64-pc-windows-msvc`.

## Usage

```sh
pinger monitor
```

On Windows, the first run detects your router and your ISP's first router, adds `1.1.1.1` (Cloudflare's DNS) and `8.8.8.8` (Google's DNS), and saves
the setup to `pinger.toml` in the current folder. Later runs in that folder continue with the same setup. If
something can't be detected, it monitors the rest, saves nothing and tries again on the next run. This normally takes a few seconds, but during an outage it keeps
trying for about a minute.

On Linux there is no detection yet: without targets it probes only `1.1.1.1` and `8.8.8.8`, and saves nothing.

To choose the targets yourself, give them on the first run, which saves them the same way:

```sh
pinger monitor gateway=192.168.0.1 isp=200.1.2.3 cloudflare=1.1.1.1 google=8.8.8.8
```

Targets are `[NAME=]HOST` (ICMP ping) or `[NAME=]tcp://HOST:PORT` (TCP connect
time, useful when ICMP is filtered or deprioritised).

| Option | Default | |
|---|---|---|
| `-i, --interval` | `1s` | time between probes of each target |
| `-w, --timeout` | `1s` | wait this long before counting a probe as lost |
| `--threshold` | `3` | consecutive losses that make an outage |
| `-o, --out-dir` | `pinger-data` | where the CSV files go |
| `--summary-every` | `1m` | per-target summary in the terminal (`0` disables) |
| `--duration` | until Ctrl+C | e.g. `24h`, `7d` |
| `-q, --quiet` | | print only losses, outages and summaries |

### Settings file

```toml
interval = "1s"
timeout = "1s"
threshold = 3
out_dir = "pinger-data"
summary_every = "1m"
quiet = false

[targets]
gateway = "192.168.0.1"
cloudflare = "tcp://1.1.1.1:443"
```

- To change the setup, edit `pinger.toml`, or delete it and run again, with or without targets.
- Options given while the file exists apply to that run only and don't change it. Targets on the command line
  replace the file's list; `--quiet=false` turns off a saved `quiet = true`.
- `--duration` is never saved.
- Detected addresses are never updated on their own. Delete the file to detect them again, for example if your ISP
  changes its network. Turn off any VPN first, or its network may be taken for your ISP's.
- A mistake in the file is an error, so pinger never silently monitors the wrong thing.
- `pinger report` doesn't read this file: if you changed `out_dir`, pass the folder to it.

### Choosing targets

Probe several hops at once so the data shows **where** the problem is:

- **Your router** (`gateway=192.168.0.1`): if this fails too, the problem is in your home network.
- **The ISP's first hop**: the first public address in `tracert 1.1.1.1` (Windows) or
  `traceroute 1.1.1.1` (Linux).
- **One or two public hosts** (`1.1.1.1`, `8.8.8.8`).

The pattern that points at the ISP is a router that stays clean while their hop
and everything beyond it fail at the same moments.

## Report

```sh
pinger report                      # reads pinger-data/, writes pinger-report.html
pinger report pinger-data -o december.html --from 2026-12-01 --to 2026-12-31
```

The report is one self-contained HTML file: it loads nothing from the internet, works offline, and can be
attached to an email or printed to PDF from the browser. It contains:

- a plain-language summary and key figures (time monitored, internet outages, total and longest downtime, packet loss);
- the outages, with overlapping outages of different targets grouped into one row and classified as
  **internet connection** (every internet target down while the router answered), **home network** (the router
  was down too) or **some targets only**;
- latency and packet-loss charts per target over time, and packet loss by day and hour;
- per-target statistics, an hourly data table, the monitoring settings and the periods without data.

Targets with private addresses (e.g. `192.168.0.1`) count as the home network, all others as the internet.
Headline loss figures use the internet target with the *lowest* loss, so a router that merely ignores some pings
cannot inflate them.

## Output

Each local day gets two CSV files, written and flushed line by line:

- `samples-YYYY-MM-DD.csv`: every probe.
  `timestamp,target,address,probe,seq,status,rtt_ms,error`, where status is `ok`, `timeout` or `error`.
- `events-YYYY-MM-DD.csv`: `monitor_started` (with the full configuration),
  `outage_started`, `outage_ended` (with `duration_s` and `lost`), `gap` and `monitor_stopped`.

Timestamps are RFC 3339 with milliseconds and UTC offset (`2026-12-27T14:32:05.123-03:00`).

A `gap` means no samples arrived for much longer than expected (the computer
slept, the clock changed, or the process stalled). An outage in progress is
closed at the last observed loss rather than stretched across the gap, so the
figures stay defensible.

## Platform notes

- **Windows**: uses the `IcmpSendEcho` API, so no administrator rights are needed.
  Run the Windows binary natively, not inside WSL: WSL adds its own NAT layer to every measurement.
- **Linux**: uses unprivileged ICMP "ping" sockets. If you get a permission error, allow them with
  `sudo sysctl -w net.ipv4.ping_group_range="0 2147483647"` (persist it in `/etc/sysctl.d/`),
  or run as root, or use `tcp://` targets.
- ICMP to IPv6 addresses is not supported yet; use `tcp://[addr]:443`.

## Tips for collecting evidence

- Use a wired connection if you can, so Wi-Fi can't be blamed.
- Disable sleep on the machine while monitoring.
- Let it run for days, and note the times you noticed problems yourself.

## Layout

- `core/`: library with probers (ICMP for Linux and Windows, TCP), outage detection, stats and CSV storage.
- `cli/`: the `pinger` binary.

## Roadmap

- Live dashboard on localhost, reusing the report page.
- Gateway and ISP detection on Linux, traceroute snapshot when an outage starts, IPv6 ICMP.
