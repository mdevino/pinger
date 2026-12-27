use std::collections::HashSet;
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use pinger_core::detect::{self, Detected};
use pinger_core::probe;
use pinger_core::recorder::{EVENTS_PREFIX, Recorder, SAMPLES_PREFIX};
use pinger_core::runner::{Schedule, StopSignal, spawn_probe_loop};
use pinger_core::stats::Stats;
use pinger_core::target::{Target, TargetSpec};
use pinger_core::util::format_duration;

use crate::config::{self, Config};
use crate::dashboard::Dashboard;
use crate::duration::parse_duration;
use crate::term::Printer;

/// The first run saves its settings, with the given or detected targets, to pinger.toml in the
/// current folder; after that, plain `pinger monitor` uses them. Options given
/// while the file exists apply to that run only.
#[derive(clap::Args, Debug)]
pub struct MonitorArgs {
    /// Targets to probe: [NAME=]HOST for ICMP ping, or [NAME=]tcp://HOST:PORT for
    /// TCP connect time. Defaults to those in
    /// pinger.toml. Without that file: cloudflare=1.1.1.1, google=8.8.8.8,
    /// your gateway and your ISP's first router, detected automatically.
    #[arg(value_name = "TARGET")]
    targets: Vec<TargetSpec>,

    /// Time between probes of each target [default: 1s]
    #[arg(short, long, value_parser = parse_duration)]
    interval: Option<Duration>,

    /// How long to wait for each reply before counting it as lost [default: 1s]
    #[arg(short = 'w', long, value_parser = parse_duration)]
    timeout: Option<Duration>,

    /// Consecutive lost probes that make an outage [default: 3]
    #[arg(long)]
    threshold: Option<NonZeroU32>,

    /// Directory for the daily samples-*.csv and events-*.csv files [default: pinger-data]
    #[arg(short, long)]
    out_dir: Option<PathBuf>,

    /// How often to print a per-target summary (0 disables) [default: 1m]
    #[arg(long, value_parser = parse_duration)]
    summary_every: Option<Duration>,

    /// Stop after this long (default: run until Ctrl+C)
    #[arg(long, value_parser = parse_duration)]
    duration: Option<Duration>,

    /// Print only lost probes, outages and summaries (--quiet=false overrides pinger.toml)
    #[arg(short, long, value_name = "BOOL", num_args = 0..=1, require_equals = true, default_missing_value = "true")]
    quiet: Option<bool>,

    /// Don't serve the live dashboard, which only this computer can open
    #[arg(long)]
    no_dashboard: bool,
}

const DEFAULT_TARGETS: [&str; 2] = ["cloudflare=1.1.1.1", "google=8.8.8.8"];

const MANUAL_TIP: &str = "Tip: also probe your router (e.g. gateway=192.168.0.1) and your ISP's first hop (the first public \
     address in `tracert 1.1.1.1` / `traceroute 1.1.1.1`) to show where the failure happens. Run once with your own \
     targets to save them to pinger.toml.";

/// What this run uses: command line first, then pinger.toml, then the defaults.
struct Settings {
    interval: Duration,
    timeout: Duration,
    threshold: NonZeroU32,
    out_dir: PathBuf,
    summary_every: Duration,
    quiet: bool,
    dashboard: bool,
    /// Empty if neither the command line nor pinger.toml has any.
    targets: Vec<TargetSpec>,
    duration: Option<Duration>,
}

impl Settings {
    fn new(args: MonitorArgs, file: Config) -> Self {
        Self {
            interval: args.interval.or(file.interval).unwrap_or(Duration::from_secs(1)),
            timeout: args.timeout.or(file.timeout).unwrap_or(Duration::from_secs(1)),
            threshold: args.threshold.or(file.threshold).unwrap_or(const { NonZeroU32::new(3).unwrap() }),
            out_dir: args.out_dir.or(file.out_dir).unwrap_or_else(|| "pinger-data".into()),
            summary_every: args.summary_every.or(file.summary_every).unwrap_or(Duration::from_secs(60)),
            quiet: args.quiet.or(file.quiet).unwrap_or(false),
            dashboard: !args.no_dashboard && file.dashboard.unwrap_or(true),
            targets: if args.targets.is_empty() { file.targets } else { args.targets },
            duration: args.duration,
        }
    }

    /// Everything but `duration`, so that a timed test doesn't limit every later run.
    fn to_config(&self) -> Config {
        Config {
            interval: Some(self.interval),
            timeout: Some(self.timeout),
            threshold: Some(self.threshold),
            out_dir: Some(self.out_dir.clone()),
            summary_every: Some(self.summary_every),
            quiet: Some(self.quiet),
            dashboard: Some(self.dashboard),
            targets: self.targets.clone(),
        }
    }
}

impl MonitorArgs {
    fn overrides_config(&self) -> bool {
        !self.targets.is_empty()
            || self.interval.is_some()
            || self.timeout.is_some()
            || self.threshold.is_some()
            || self.out_dir.is_some()
            || self.summary_every.is_some()
            || self.quiet.is_some()
            || self.no_dashboard
    }
}

pub fn run(args: MonitorArgs) -> Result<()> {
    let config_path = Path::new(config::FILE_NAME);
    let file = Config::load(config_path)?;
    let has_file = file.is_some();
    let has_overrides = args.overrides_config();
    let mut args = Settings::new(args, file.unwrap_or_default());

    if args.interval < Duration::from_millis(100) {
        bail!("the interval must be at least 100ms");
    }
    if args.timeout.is_zero() {
        bail!("the timeout must be greater than zero");
    }

    let detected = args.targets.is_empty().then(|| {
        if detect::SUPPORTED {
            anstream::println!("Looking for your gateway and your ISP's first router (a few seconds, or over a minute if the connection is down)...");
        }
        detect::detect()
    });
    if let Some(detected) = &detected {
        args.targets = automatic_targets(detected);
    }
    let specs = &args.targets;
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
    let mut recorder = Recorder::new(&args.out_dir, targets.clone(), schedule, args.threshold.get())?;
    let out = Printer::new(&targets, args.quiet);
    print_banner(&out, &args, &targets, &recorder);
    let config_display = std::path::absolute(config_path).unwrap_or_else(|_| config_path.to_owned());
    let config_display = config_display.display();
    if has_file {
        let suffix =
            if has_overrides { ", with command-line changes for this run only (file not changed)" } else { "" };
        out.note(&format!("Using settings from {config_display}{suffix}"));
    } else if let Some(problem) = detected.as_ref().and_then(detection_problem) {
        // Not saved, so that one bad moment doesn't lock in an incomplete setup.
        out.note(&problem);
    } else {
        if detected.is_some() {
            out.note(
                "The gateway and ISP addresses were detected automatically. If they look wrong (a VPN can cause \
                 that), edit pinger.toml, or delete it to detect them again.",
            );
        }
        // Only now, when the targets are known to be usable.
        match args.to_config().save_new(config_path) {
            Ok(()) => {
                out.note(&format!("Settings saved to {config_display}; next time just run `pinger monitor` here."));
            }
            Err(e) => out.note(&format!("Warning: could not save settings to {config_display}: {e:#}")),
        }
    }
    recorder.start(describe_run(&args, &targets))?;
    let dashboard =
        args.dashboard.then(|| Dashboard::start(&targets, args.out_dir.clone())).and_then(|started| match started {
            Ok(dashboard) => {
                out.note(&format!("Dashboard: {}", dashboard.url));
                Some(dashboard)
            }
            // Recording the results matters more than showing them.
            Err(e) => {
                out.note(&format!("Warning: could not start the dashboard: {e:#}"));
                None
            }
        });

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
                    Ok(events) => {
                        events.iter().for_each(|e| out.event(e));
                        if let Some(dashboard) = &dashboard {
                            dashboard.update(&sample, &events);
                        }
                    }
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

/// The targets of a run without any on the command line or in pinger.toml.
fn automatic_targets(detected: &Detected) -> Vec<TargetSpec> {
    let found = [("gateway", detected.gateway), ("isp", detected.isp)];
    let found = found.iter().filter_map(|(name, ip)| ip.map(|ip| format!("{name}={ip}")));
    found.chain(DEFAULT_TARGETS.map(str::to_owned)).map(|spec| spec.parse().expect("valid automatic target")).collect()
}

/// What to tell the user if detection didn't find everything.
fn detection_problem(detected: &Detected) -> Option<String> {
    if !detect::SUPPORTED {
        return Some(MANUAL_TIP.to_owned());
    }
    let missing = match (detected.gateway, detected.isp) {
        (Some(_), Some(_)) => return None,
        (None, Some(_)) => "your gateway",
        (Some(_), None) => "your ISP's first router",
        (None, None) => "your gateway or your ISP's first router",
    };
    Some(format!(
        "Could not detect {missing}, so these settings were not saved; the next run will try again. The connection may be down or \
         losing many packets right now.\n{MANUAL_TIP}"
    ))
}

fn print_banner(out: &Printer, args: &Settings, targets: &[Target], recorder: &Recorder) {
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
}

/// Stored with the `monitor_started` event so each data file explains how it was collected.
fn describe_run(args: &Settings, targets: &[Target]) -> String {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn automatic_targets_include_what_was_detected() {
        let names = |d: &Detected| automatic_targets(d).into_iter().map(|t| t.name).collect::<Vec<_>>();
        let all = Detected { gateway: Some([192, 168, 0, 1].into()), isp: Some([201, 17, 10, 9].into()) };
        assert_eq!(names(&all), ["gateway", "isp", "cloudflare", "google"]);
        assert_eq!(automatic_targets(&all)[1].host, "201.17.10.9");
        assert_eq!(names(&Detected { isp: None, ..all }), ["gateway", "cloudflare", "google"]);
        assert_eq!(names(&Detected::default()), ["cloudflare", "google"]);
    }

    #[test]
    fn incomplete_detection_is_a_problem() {
        let ip = Some([192, 168, 0, 1].into());
        assert_eq!(detection_problem(&Detected { gateway: ip, isp: ip }).is_none(), detect::SUPPORTED);
        assert!(detection_problem(&Detected { gateway: ip, isp: None }).is_some());
        assert!(detection_problem(&Detected::default()).is_some());
    }
}
