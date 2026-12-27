# pinger

Monitors your internet connection and records every outage as evidence you can show to your ISP. Tested on Windows and
Linux.

> [!WARNING]
> Using it on WSL is not recommended, as WSL has its own network layer before reaching your gateway, which may have its
> own problems.

## Build

```sh
cargo build --release
```

This creates `pinger` (`pinger.exe` on Windows) in `target/release`. Run it from there, or copy it to any folder.

## Use

Start monitoring, and stop with Ctrl+C:

```sh
./pinger monitor
```

It prints an address where you can watch the results live.

The first run tries to find your router and your ISP, and saves the setup to `pinger.toml`.

Create an HTML report of what it recorded:

```sh
./pinger report
```

See the [guide](docs/guide.md) for choosing targets, settings, how to read the report, and troubleshooting.
