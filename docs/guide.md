# pinger guide

- [Collecting good evidence](#collecting-good-evidence)
- [Targets](#targets)
- [Settings](#settings)
- [Dashboard](#dashboard)
- [Report](#report)
- [CSV files](#csv-files)
- [Platform notes and troubleshooting](#platform-notes-and-troubleshooting)
- [Development](#development)

## Collecting good evidence

- Use a wired connection if you can, so Wi-Fi can't be blamed.
- Let it run for days, and note the times you noticed problems yourself.
- Optionally, disable sleep on the machine while monitoring.

While it runs, pinger prints every probe and outage:

```
2026-12-27 14:32:05.123  gateway     192.168.0.1  seq=842      0.61 ms
2026-12-27 14:32:05.123  isp         200.1.2.3    seq=842          timeout
2026-12-27 14:32:05.123  cloudflare  1.1.1.1      seq=842          timeout
2026-12-27 14:32:03.120  OUTAGE     isp (200.1.2.3): no replies since 14:32:03 (3 lost)
...
2026-12-27 14:33:41.120  RECOVERED  isp (200.1.2.3): outage lasted 1m38s, 98 probes lost
```

## Targets

pinger probes several places at once, so the data shows **where** the problem is:

- **Your router** (`gateway`): if this fails too, the problem is in your home network.
- **Your ISP's first router** (`isp`): the first equipment beyond your home.
- **One or two public hosts**: `1.1.1.1` (Cloudflare's DNS) and `8.8.8.8` (Google's DNS).

The pattern that points at the ISP is a router that stays clean while the ISP's
router and everything beyond it fail at the same moments.

### Automatic detection

The first `pinger monitor` in a folder detects your router and your ISP's first
router, adds the two public hosts, and saves them to `pinger.toml`. This normally
takes a few seconds, but during an outage it keeps trying for about a minute.

If something can't be detected, pinger still monitors the rest and records the results, but doesn't create
`pinger.toml`, so the next run tries to detect everything again.

> [!WARNING]
> If you're using a VPN, turn it off first, or its network may be taken for your ISP's.

Saved addresses are never updated on their own. Delete `pinger.toml` to detect
them again, for example if your ISP changes its network.

### Choosing targets yourself

Give the targets on the first run, which saves them the same way:

```sh
pinger monitor gateway=192.168.0.1 isp=200.1.2.3 cloudflare=1.1.1.1 google=8.8.8.8
```

This creates a config file (`pinger.toml`) in the current folder, with the following structure:

```toml
interval = "1s"
timeout = "1s"
threshold = 3
out_dir = "pinger-data"
summary_every = "1m"
quiet = false
dashboard = true

[targets]
gateway = "192.168.0.1"
isp = "200.1.2.3"
cloudflare = "1.1.1.1"
google = "8.8.8.8"
```

To find your ISP's first router, look for the first public address in
`tracert 1.1.1.1` (Windows) or `traceroute 1.1.1.1` (Linux).

Each target is one of:

- `[NAME=]HOST`: ICMP ping.
- `[NAME=]tcp://HOST:PORT`: TCP connect time, useful when ICMP is filtered or deprioritised.

### Changing the setup

Later runs in the same folder use `pinger.toml`, whether its targets were detected or chosen by you.

- To change the setup, edit the file, or delete it and run again, with or without targets.
- Options given while the file exists apply to that run only and don't change it. Targets on the command line
  replace the file's list; `--quiet=false` turns off a saved `quiet = true`.
- A mistake in the file is an error, so pinger never silently monitors the wrong thing.
- `pinger report` doesn't read this file: if you changed `out_dir`, pass the folder to it.

## Settings

These are the options of `pinger monitor`. All except `--duration` are saved in
[`pinger.toml`](#changing-the-setup) when it is created.

| Option | Default | |
|---|---|---|
| `-i, --interval` | `1s` | time between probes of each target |
| `-w, --timeout` | `1s` | wait this long before counting a probe as lost |
| `--threshold` | `3` | consecutive losses that make an outage |
| `-o, --out-dir` | `pinger-data` | where the CSV files go |
| `--summary-every` | `1m` | per-target summary in the terminal (`0` disables) |
| `--duration` | until Ctrl+C | e.g. `24h`, `7d` |
| `-q, --quiet` | | print only losses, outages and summaries |
| `--no-dashboard` | | don't serve the live [dashboard](#dashboard) |

## Dashboard

While it runs, `pinger monitor` also serves a live page and prints its address, normally `http://127.0.0.1:7464`. If that
port is taken, it uses another one. Only your own computer can open it, and it stops when the monitor does.

The page lists the targets with their latest latency, and a green circle, or a red one during an outage. The bar next to
each target shows the last 1, 6, 12 or 24 hours, or a period of up to 31 days that you choose with "Custom":

- thin green: online;
- tall red: down, in a stronger red the longer it was down in that part of the bar;
- thin grey: no data, because pinger wasn't running or the computer was asleep.

Move over the bar to see the exact times. After a restart, the history is read from the CSV files.

To turn it off, use `--no-dashboard` for one run, or set `dashboard = false` in `pinger.toml`, above `[targets]`.

## Report

```sh
pinger report                      # reads pinger-data/, writes pinger-report.html
pinger report pinger-data -o december.html --from 2026-12-01 --to 2026-12-31
```

The report is one self-contained HTML file: it loads nothing from the internet, works offline, and can be
attached to an email or printed to PDF from the browser. It contains:

- a plain-language summary and key figures (time monitored, internet outages, total and longest downtime, packet loss);
- the outages, counting only the time when every internet target was down at once;
- latency and packet-loss charts per target over time, and packet loss by day and hour;
- per-target statistics, an hourly data table, the monitoring settings and the periods without data.

Each outage is classified as:

- **internet connection**: every internet target was down while the router answered;
- **home network**: the router was down too;
- **some targets only**: the other targets kept answering. These are listed separately and don't count as outages.

Targets with private addresses (e.g. `192.168.0.1`) count as the home network, all others as the internet.
Headline loss figures use the internet target with the *lowest* loss, so a router that merely ignores some pings
cannot inflate them.

## CSV files

Each local day gets two CSV files in `pinger-data`, written and flushed line by line:

- `samples-YYYY-MM-DD.csv`: every probe.
  `timestamp,target,address,probe,seq,status,rtt_ms,error`, where status is `ok`, `timeout` or `error`.
- `events-YYYY-MM-DD.csv`: `monitor_started` (with the full configuration),
  `outage_started`, `outage_ended` (with `duration_s` and `lost`), `gap` and `monitor_stopped`.

Timestamps are RFC 3339 with milliseconds and UTC offset (`2026-12-27T14:32:05.123-03:00`).

A `gap` means no samples arrived for much longer than expected (the computer
slept, the clock changed, or the process stalled). An outage in progress is
closed at the last observed loss rather than stretched across the gap, so the
figures stay defensible.

## Platform notes and troubleshooting

- **Windows**: no administrator rights are needed.
- **WSL**: run the Windows binary natively instead. WSL adds its own NAT layer to every measurement.
- **Linux permission error**: allow unprivileged pings with
  `sudo sysctl -w net.ipv4.ping_group_range="0 2147483647"` (persist it in `/etc/sysctl.d/`),
  or run as root, or use `tcp://` targets.
- **IPv6**: pinging IPv6 addresses is not supported yet; use `tcp://[addr]:443`.

## Development

- `core/`: library with probers (ICMP for Linux and Windows, TCP), target detection, outage detection, stats,
  CSV storage and the HTML report.
- `cli/`: the `pinger` binary.

To cross-compile the Windows binary from Linux or WSL:

```sh
cargo xwin build --release --target x86_64-pc-windows-msvc
```
