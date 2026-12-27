//! Terminal output. anstream strips colours when output is redirected and
//! handles older Windows consoles.

use anstream::println;
use anstyle::{AnsiColor, Style};
use pinger_core::recorder::{Event, EventKind};
use pinger_core::sample::{Outcome, Sample};
use pinger_core::stats::Stats;
use pinger_core::target::Target;
use pinger_core::util::{abs_duration, format_duration};

const RED: Style = Style::new().fg_color(Some(anstyle::Color::Ansi(AnsiColor::Red))).bold();
const GREEN: Style = Style::new().fg_color(Some(anstyle::Color::Ansi(AnsiColor::Green))).bold();
const YELLOW: Style = Style::new().fg_color(Some(anstyle::Color::Ansi(AnsiColor::Yellow)));
const BOLD: Style = Style::new().bold();
const DIM: Style = Style::new().dimmed();

pub struct Printer {
    names: Vec<String>,
    endpoints: Vec<String>,
    name_width: usize,
    endpoint_width: usize,
    quiet: bool,
}

impl Printer {
    pub fn new(targets: &[Target], quiet: bool) -> Self {
        let names: Vec<String> = targets.iter().map(|t| t.name.clone()).collect();
        let endpoints: Vec<String> = targets.iter().map(Target::endpoint).collect();
        Self {
            name_width: names.iter().map(|n| n.chars().count()).max().unwrap_or(0),
            endpoint_width: endpoints.iter().map(String::len).max().unwrap_or(0),
            names,
            endpoints,
            quiet,
        }
    }

    pub fn sample(&self, s: &Sample) {
        if self.quiet && !s.outcome.is_loss() {
            return;
        }
        let ts = s.time.format("%Y-%m-%d %H:%M:%S%.3f");
        let (name, endpoint) = (&self.names[s.target], &self.endpoints[s.target]);
        let (nw, ew) = (self.name_width, self.endpoint_width);
        let prefix = format!("{ts}  {name:<nw$}  {endpoint:<ew$}  seq={:<5}", s.seq);
        match &s.outcome {
            Outcome::Reply { rtt } => println!("{prefix}  {:>8} ms", format_rtt(rtt.as_secs_f64() * 1000.0)),
            Outcome::Timeout => println!("{prefix}  {RED}{:>11}{RED:#}", "timeout"),
            Outcome::Error(e) => println!("{prefix}  {RED}error: {e}{RED:#}"),
        }
    }

    pub fn event(&self, e: &Event) {
        let Some(idx) = e.target else { return };
        let ts = e.time.format("%Y-%m-%d %H:%M:%S%.3f");
        let who = format!("{} ({})", self.names[idx], self.endpoints[idx]);
        let lost = e.lost.unwrap_or(0);
        let duration = e.duration.map(|d| format_duration(abs_duration(d))).unwrap_or_default();
        match e.kind {
            EventKind::OutageStarted => {
                println!(
                    "{RED}{ts}  OUTAGE     {who}: no replies since {} ({lost} lost){RED:#}",
                    e.time.format("%H:%M:%S")
                );
            }
            EventKind::OutageEnded if e.details.is_empty() => {
                println!("{GREEN}{ts}  RECOVERED  {who}: outage lasted {duration}, {lost} probes lost{GREEN:#}");
            }
            EventKind::OutageEnded => {
                println!(
                    "{YELLOW}{ts}  UNRESOLVED {who}: down for at least {duration} ({lost} probes lost); {}{YELLOW:#}",
                    e.details
                );
            }
            EventKind::Gap => println!("{YELLOW}{ts}  GAP        {who}: {}{YELLOW:#}", e.details),
            EventKind::MonitorStarted | EventKind::MonitorStopped => {}
        }
    }

    pub fn summary(&self, title: &str, stats: &[Stats]) {
        println!("{DIM}-- {title} {}{DIM:#}", "-".repeat(60usize.saturating_sub(title.len())));
        for (idx, s) in stats.iter().enumerate() {
            let sum = s.summary();
            let loss = format!("lost {:>5} ({:>5.1}%)", sum.lost, sum.loss_pct);
            let loss = if sum.lost > 0 { format!("{RED}{loss}{RED:#}") } else { loss };
            let rtt = match sum.rtt {
                Some(r) => format!(
                    "rtt min/avg/p95/max {}/{}/{}/{} ms  jitter {} ms",
                    format_rtt(r.min),
                    format_rtt(r.avg),
                    format_rtt(r.p95),
                    format_rtt(r.max),
                    r.jitter.map_or("-".into(), format_rtt),
                ),
                None => "no replies".into(),
            };
            println!("  {:<w$}  sent {:>6}  {loss}  {rtt}", self.names[idx], sum.sent, w = self.name_width);
        }
    }

    pub fn banner(&self, lines: &[String]) {
        for (i, line) in lines.iter().enumerate() {
            if i == 0 {
                println!("{BOLD}{line}{BOLD:#}");
            } else {
                println!("{line}");
            }
        }
    }

    pub fn note(&self, text: &str) {
        println!("{YELLOW}{text}{YELLOW:#}");
    }
}

fn format_rtt(ms: f64) -> String {
    if ms < 10.0 { format!("{ms:.2}") } else { format!("{ms:.1}") }
}
