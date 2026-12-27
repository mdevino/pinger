//! Writes samples and events to disk and derives events (outages, gaps) from samples.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use chrono::{DateTime, Local, SecondsFormat, TimeDelta};
use serde::Serialize;

use crate::outage::{OutageDetector, OutageEvent};
use crate::runner::Schedule;
use crate::sample::Sample;
use crate::storage::DailyCsv;
use crate::target::{ProbeKind, Target};
use crate::util::{abs_duration, format_duration};

pub const SAMPLES_PREFIX: &str = "samples";
pub const EVENTS_PREFIX: &str = "events";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum EventKind {
    MonitorStarted,
    MonitorStopped,
    OutageStarted,
    OutageEnded,
    /// No samples for much longer than expected (sleep, clock change, stall).
    Gap,
}

#[derive(Debug, Clone)]
pub struct Event {
    pub time: DateTime<Local>,
    pub kind: EventKind,
    pub target: Option<usize>,
    pub duration: Option<TimeDelta>,
    pub lost: Option<u64>,
    pub details: String,
}

#[derive(Serialize)]
struct SampleRow<'a> {
    timestamp: String,
    target: &'a str,
    address: String,
    probe: ProbeKind,
    seq: u16,
    status: &'static str,
    rtt_ms: Option<f64>,
    error: Option<&'a str>,
}

#[derive(Serialize)]
struct EventRow<'a> {
    timestamp: String,
    event: EventKind,
    target: &'a str,
    address: String,
    duration_s: Option<f64>,
    lost: Option<u64>,
    details: &'a str,
}

pub struct Recorder {
    dir: PathBuf,
    targets: Vec<Target>,
    detectors: Vec<OutageDetector>,
    last_seen: Vec<Option<DateTime<Local>>>,
    /// Longer than this between two samples of one target is a gap.
    max_spacing: TimeDelta,
    samples: DailyCsv,
    events: DailyCsv,
}

/// RFC 3339 with milliseconds and the UTC offset, e.g. `2026-12-27T14:32:05.123-03:00`.
pub fn timestamp(time: &DateTime<Local>) -> String {
    time.to_rfc3339_opts(SecondsFormat::Millis, false)
}

impl Recorder {
    pub fn new(dir: &Path, targets: Vec<Target>, schedule: Schedule, threshold: u32) -> Result<Self> {
        std::fs::create_dir_all(dir).with_context(|| format!("cannot create {}", dir.display()))?;
        let slack = schedule.interval + schedule.timeout + std::time::Duration::from_secs(5);
        Ok(Self {
            dir: dir.to_owned(),
            detectors: targets.iter().map(|_| OutageDetector::new(threshold)).collect(),
            last_seen: vec![None; targets.len()],
            max_spacing: TimeDelta::from_std(slack).unwrap_or(TimeDelta::MAX),
            targets,
            samples: DailyCsv::new(dir, SAMPLES_PREFIX),
            events: DailyCsv::new(dir, EVENTS_PREFIX),
        })
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn targets(&self) -> &[Target] {
        &self.targets
    }

    pub fn start(&mut self, details: String) -> Result<Event> {
        self.emit(Event {
            time: Local::now(),
            kind: EventKind::MonitorStarted,
            target: None,
            duration: None,
            lost: None,
            details,
        })
    }

    /// Stores a sample and returns the events it caused.
    pub fn record(&mut self, sample: &Sample) -> Result<Vec<Event>> {
        let idx = sample.target;
        let mut events = Vec::new();

        if let Some(last) = self.last_seen[idx] {
            let delta = sample.time - last;
            if delta > self.max_spacing || delta < TimeDelta::seconds(-2) {
                if let Some(ended) = self.detectors[idx].interrupt() {
                    events.push(outage_event(idx, ended, "monitoring gap"));
                }
                let details = if delta < TimeDelta::zero() {
                    format!(
                        "system clock moved back by {}; outage tracking restarted",
                        format_duration(abs_duration(delta))
                    )
                } else {
                    format!(
                        "no samples for {} (computer asleep, clock change or stalled process); not counted as an outage",
                        format_duration(abs_duration(delta))
                    )
                };
                events.push(Event {
                    time: last,
                    kind: EventKind::Gap,
                    target: Some(idx),
                    duration: Some(delta),
                    lost: None,
                    details,
                });
            }
        }
        self.last_seen[idx] = Some(sample.time);

        let target = &self.targets[idx];
        let row = SampleRow {
            timestamp: timestamp(&sample.time),
            target: &target.name,
            address: target.endpoint(),
            probe: target.kind,
            seq: sample.seq,
            status: sample.outcome.status(),
            rtt_ms: sample.outcome.rtt().map(|rtt| (rtt.as_secs_f64() * 1e6).round() / 1e3),
            error: sample.outcome.error(),
        };
        self.samples.write(sample.time.date_naive(), &row)?;

        if let Some(event) = self.detectors[idx].observe(sample.time, sample.outcome.is_loss()) {
            events.push(outage_event(idx, event, ""));
        }
        events.into_iter().map(|e| self.emit(e)).collect()
    }

    /// Closes open outages and writes the stop marker.
    pub fn stop(&mut self) -> Result<Vec<Event>> {
        let mut events: Vec<Event> = (0..self.targets.len())
            .filter_map(|idx| self.detectors[idx].interrupt().map(|e| outage_event(idx, e, "monitor stopped")))
            .collect();
        events.push(Event {
            time: Local::now(),
            kind: EventKind::MonitorStopped,
            target: None,
            duration: None,
            lost: None,
            details: String::new(),
        });
        events.into_iter().map(|e| self.emit(e)).collect()
    }

    fn emit(&mut self, event: Event) -> Result<Event> {
        let target = event.target.map(|idx| &self.targets[idx]);
        let row = EventRow {
            timestamp: timestamp(&event.time),
            event: event.kind,
            target: target.map_or("", |t| &t.name),
            address: target.map(Target::endpoint).unwrap_or_default(),
            duration_s: event.duration.map(|d| (d.as_seconds_f64() * 1e3).round() / 1e3),
            lost: event.lost,
            details: &event.details,
        };
        // Rotate on the current date so events land in today's file even when
        // they describe something that began before midnight.
        self.events.write(Local::now().date_naive(), &row)?;
        Ok(event)
    }
}

fn outage_event(target: usize, event: OutageEvent, interrupted_by: &str) -> Event {
    match event {
        OutageEvent::Started { since, lost } => Event {
            time: since,
            kind: EventKind::OutageStarted,
            target: Some(target),
            duration: None,
            lost: Some(lost),
            details: String::new(),
        },
        OutageEvent::Ended { since, until, lost, interrupted } => Event {
            time: until,
            kind: EventKind::OutageEnded,
            target: Some(target),
            duration: Some(until - since),
            lost: Some(lost),
            details: if interrupted {
                format!("{interrupted_by} while still down; the outage may have lasted longer")
            } else {
                String::new()
            },
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sample::Outcome;
    use std::time::Duration;

    fn at(secs: i64) -> DateTime<Local> {
        DateTime::from_timestamp(1_800_000_000 + secs, 0).unwrap().with_timezone(&Local)
    }

    fn sample(secs: i64, ok: bool) -> Sample {
        let outcome = if ok { Outcome::Reply { rtt: Duration::from_millis(12) } } else { Outcome::Timeout };
        Sample { target: 0, time: at(secs), seq: secs as u16, outcome }
    }

    fn recorder(dir: &Path) -> Recorder {
        let target = "cloudflare=1.1.1.1".parse::<crate::target::TargetSpec>().unwrap().resolve().unwrap();
        let schedule = Schedule { interval: Duration::from_secs(1), timeout: Duration::from_secs(1) };
        Recorder::new(dir, vec![target], schedule, 2).unwrap()
    }

    fn kinds(events: &[Event]) -> Vec<EventKind> {
        events.iter().map(|e| e.kind).collect()
    }

    #[test]
    fn records_outage_lifecycle() {
        let dir = tempfile::tempdir().unwrap();
        let mut r = recorder(dir.path());
        assert!(r.record(&sample(0, true)).unwrap().is_empty());
        assert!(r.record(&sample(1, false)).unwrap().is_empty());
        assert_eq!(kinds(&r.record(&sample(2, false)).unwrap()), [EventKind::OutageStarted]);
        let ended = r.record(&sample(3, true)).unwrap();
        assert_eq!(kinds(&ended), [EventKind::OutageEnded]);
        assert_eq!(ended[0].duration, Some(TimeDelta::seconds(2)));
        assert_eq!(ended[0].lost, Some(2));

        let samples = std::fs::read_to_string(r.samples.path_for(at(0).date_naive())).unwrap();
        let mut lines = samples.lines();
        assert_eq!(lines.next(), Some("timestamp,target,address,probe,seq,status,rtt_ms,error"));
        assert!(lines.next().unwrap().ends_with(",cloudflare,1.1.1.1,icmp,0,ok,12.0,"));
        assert!(lines.next().unwrap().ends_with(",cloudflare,1.1.1.1,icmp,1,timeout,,"));
    }

    #[test]
    fn gap_interrupts_outage_instead_of_stretching_it() {
        let dir = tempfile::tempdir().unwrap();
        let mut r = recorder(dir.path());
        r.record(&sample(0, false)).unwrap();
        r.record(&sample(1, false)).unwrap();
        let events = r.record(&sample(3600, false)).unwrap();
        assert_eq!(kinds(&events), [EventKind::OutageEnded, EventKind::Gap]);
        assert_eq!(events[0].duration, Some(TimeDelta::seconds(1)));
        assert_eq!(events[1].duration, Some(TimeDelta::seconds(3599)));
    }

    #[test]
    fn stop_closes_open_outages() {
        let dir = tempfile::tempdir().unwrap();
        let mut r = recorder(dir.path());
        r.record(&sample(0, false)).unwrap();
        r.record(&sample(1, false)).unwrap();
        assert_eq!(kinds(&r.stop().unwrap()), [EventKind::OutageEnded, EventKind::MonitorStopped]);
    }
}
