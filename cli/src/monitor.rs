use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use pinger_core::probe;
use pinger_core::recorder::{EVENTS_PREFIX, Recorder, SAMPLES_PREFIX};
use pinger_core::runner::{Schedule, StopSignal, spawn_probe_loop};
use pinger_core::stats::Stats;
use pinger_core::target::{Target, TargetSpec};
use pinger_core::util::format_duration;

use crate::duration::parse_duration;
use crate::term::Printer;

#[derive(clap::Args, Debug)]
pub struct MonitorArgs {
    /// Targets to probe: [NAME=]HOST for ICMP ping, or [NAME=]tcp://HOST:PORT for
    /// TCP connect time. Defaults to cloudflare=1.1.1.1 and google=8.8.8.8.
    #[arg(value_name = "TARGET")]
    targets: Vec<TargetSpec>,

    /// Time between probes of each target
    #[arg(short, long, default_value = "1s", value_parser = parse_duration)]
    interval: Duration,

    /// How long to wait for each reply before counting it as lost
    #[arg(short = 'w', long, default_value = "1s", value_parser = parse_duration)]
    timeout: Duration,

    /// Consecutive lost probes that make an outage
    #[arg(long, default_value_t = 3, value_parser = clap::value_parser!(u32).range(1..))]
    threshold: u32,

    /// Directory for the daily samples-*.csv and events-*.csv files
    #[arg(short, long, default_value = "pinger-data")]
    out_dir: PathBuf,

    /// How often to print a per-target summary (0 disables)
    #[arg(long, default_value = "1m", value_parser = parse_duration)]
    summary_every: Duration,

    /// Stop after this long (default: run until Ctrl+C)
    #[arg(long, value_parser = parse_duration)]
    duration: Option<Duration>,

    /// Print only lost probes, outages and summaries
    #[arg(short, long)]
    quiet: bool,
}

const DEFAULT_TARGETS: [&str; 2] = ["cloudflare=1.1.1.1", "google=8.8.8.8"];

pub fn run(args: MonitorArgs) -> Result<()> {
    if args.interval < Duration::from_millis(100) {
        bail!("--interval must be at least 100ms");
    }
    if args.timeout.is_zero() {
        bail!("--timeout must be greater than zero");
    }

    let using_defaults = args.targets.is_empty();
    let specs: Vec<TargetSpec> = if using_defaults {
        DEFAULT_TARGETS.iter().map(|s| s.parse().expect("valid default target")).collect()
    } else {
        args.targets.clone()
    };
    let mut names = HashSet::new();
    if let Some(dup) = specs.iter().find(|s| !names.insert(s.name.as_str())) {
        bail!("two targets are named '{}'; give them distinct names, e.g. a={} b=...", dup.name, dup.host);
    }

    let targets: Vec<Target> = specs.iter().map(TargetSpec::resolve).collect::<Result<_>>()?;
    let probers = targets
        .iter()
        .map(|t| probe::create(t).with_context(|| format!("cannot probe {} ({})", t.name, t.endpoint())))
        .collect::<Result<Vec<_>>>()?;

    let schedule = Schedule { interval: args.interval, timeout: args.timeout };
    let mut recorder = Recorder::new(&args.out_dir, targets.clone(), schedule, args.threshold)?;
    let out = Printer::new(&targets, args.quiet);
    print_banner(&out, &args, &targets, &recorder, using_defaults);
    recorder.start(describe_run(&args, &targets))?;

    let stop = StopSignal::new();
    {
        let stop = stop.clone();
        // A second Ctrl+C exits at once instead of waiting for in-flight probes.
        ctrlc::set_handler(move || {
            if stop.is_stopped() {
                std::process::exit(130);
            }
            stop.stop();
        })
        .context("cannot install the Ctrl+C handler")?;
    }

    let (tx, rx) = mpsc::channel();
    let handles = probers
        .into_iter()
        .enumerate()
        .map(|(idx, prober)| spawn_probe_loop(idx, prober, schedule, stop.clone(), tx.clone()))
        .collect::<std::io::Result<Vec<_>>>()
        .context("cannot start probe threads")?;
    drop(tx);

    let mut window = vec![Stats::default(); targets.len()];
    let mut total = vec![Stats::default(); targets.len()];
    let started = Instant::now();
    let mut last_summary = Instant::now();
    let mut result = Ok(());

    // Runs until every probe thread has exited, which happens soon after `stop`.
    loop {
        match rx.recv_timeout(Duration::from_millis(200)) {
            Ok(sample) => {
                window[sample.target].add(&sample.outcome);
                total[sample.target].add(&sample.outcome);
                out.sample(&sample);
                match recorder.record(&sample) {
                    Ok(events) => events.iter().for_each(|e| out.event(e)),
                    Err(e) => {
                        if result.is_ok() {
                            result = Err(e);
                        }
                        stop.stop();
                    }
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
        if args.duration.is_some_and(|d| started.elapsed() >= d) {
            stop.stop();
        }
        if !args.summary_every.is_zero() && last_summary.elapsed() >= args.summary_every && !stop.is_stopped() {
            out.summary(&format!("last {}", format_duration(last_summary.elapsed())), &window);
            window.iter_mut().for_each(|s| *s = Stats::default());
            last_summary = Instant::now();
        }
    }
    for handle in handles {
        let _ = handle.join();
    }

    recorder.stop()?.iter().for_each(|e| out.event(e));
    out.summary(&format!("session total ({})", format_duration(started.elapsed())), &total);
    result
}

fn print_banner(out: &Printer, args: &MonitorArgs, targets: &[Target], recorder: &Recorder, using_defaults: bool) {
    let mut lines = vec![format!(
        "pinger {} - probing {} target(s) every {} (timeout {}, outage after {} lost in a row)",
        env!("CARGO_PKG_VERSION"),
        targets.len(),
        format_duration(args.interval),
        format_duration(args.timeout),
        args.threshold,
    )];
    let name_width = targets.iter().map(|t| t.name.chars().count()).max().unwrap_or(0);
    for t in targets {
        let host = if t.host == t.addr.to_string() { String::new() } else { format!("  ({})", t.host) };
        lines.push(format!("  {:<name_width$}  {:<4}  {}{host}", t.name, t.kind, t.endpoint()));
    }
    let dir = std::path::absolute(recorder.dir()).unwrap_or_else(|_| recorder.dir().to_owned());
    lines.push(format!(
        "Writing {SAMPLES_PREFIX}-YYYY-MM-DD.csv and {EVENTS_PREFIX}-YYYY-MM-DD.csv to {}",
        dir.display()
    ));
    lines.push("Press Ctrl+C to stop.".into());
    out.banner(&lines);
    if using_defaults {
        out.note(
            "Tip: also probe your router (e.g. gateway=192.168.0.1) and your ISP's first hop (the first public \
             address in `tracert 1.1.1.1` / `traceroute 1.1.1.1`) to show where the failure happens.",
        );
    }
}

/// Stored with the `monitor_started` event so each data file explains how it was collected.
fn describe_run(args: &MonitorArgs, targets: &[Target]) -> String {
    let targets: Vec<String> = targets.iter().map(|t| format!("{}={} {}", t.name, t.kind, t.endpoint())).collect();
    format!(
        "pinger {} on {}/{}; interval {}; timeout {}; threshold {}; targets: {}",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH,
        format_duration(args.interval),
        format_duration(args.timeout),
        args.threshold,
        targets.join(", "),
    )
}
