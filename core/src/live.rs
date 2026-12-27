//! What a user interface shows about a running monitor: the current state of each target, and when
//! it was up and down in the last 24 hours.

use std::path::Path;

use anyhow::Result;
use chrono::{DateTime, Local, TimeDelta};
use serde::Serialize;

use crate::recorder::{Event, EventKind};
use crate::report::{self, DateRange};
use crate::sample::Sample;
use crate::target::Target;

const HISTORY: TimeDelta = TimeDelta::hours(24);

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TargetState {
    pub name: String,
    pub address: String,
    pub status: Status,
    /// Of the latest probe; `None` if it was lost.
    pub latency_ms: Option<f64>,
    /// Start of the outage, in Unix milliseconds.
    pub down_since: Option<i64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    /// No result yet.
    Waiting,
    Up,
    /// In an outage: a few lost probes alone don't count.
    Down,
}

/// Times are Unix milliseconds.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct TargetHistory {
    /// Periods with samples. Outside them nothing is known, not even that the target was up.
    pub monitored: Vec<(i64, i64)>,
    /// Start and end; no end while it is going on.
    pub outages: Vec<(i64, Option<i64>)>,
}

impl TargetHistory {
    fn drop_before(&mut self, cutoff: i64) {
        self.monitored.drain(..self.monitored.partition_point(|&(_, end)| end < cutoff));
        self.outages.drain(..self.outages.partition_point(|&(_, end)| end.is_some_and(|end| end < cutoff)));
    }
}

pub struct Live {
    pub states: Vec<TargetState>,
    pub history: Vec<TargetHistory>,
    /// Per target: whether this run has a sample yet. The first one starts a new period.
    started: Vec<bool>,
}

impl Live {
    pub fn new(targets: &[Target]) -> Self {
        let state = |t: &Target| TargetState {
            name: t.name.clone(),
            address: t.endpoint(),
            status: Status::Waiting,
            latency_ms: None,
            down_since: None,
        };
        Self {
            states: targets.iter().map(state).collect(),
            history: vec![TargetHistory::default(); targets.len()],
            started: vec![false; targets.len()],
        }
    }

    /// Applies a sample and the events that recording it caused.
    pub fn update(&mut self, sample: &Sample, events: &[Event]) {
        let time = sample.time.timestamp_millis();
        let state = &mut self.states[sample.target];
        let history = &mut self.history[sample.target];
        let first = !std::mem::replace(&mut self.started[sample.target], true);
        state.latency_ms = sample.outcome.rtt().map(|rtt| rtt.as_secs_f64() * 1e3);

        let mut gap = false;
        for event in events {
            let event_time = event.time.timestamp_millis();
            match event.kind {
                EventKind::OutageStarted => {
                    state.down_since = Some(event_time);
                    history.outages.push((event_time, None));
                }
                EventKind::OutageEnded => {
                    state.down_since = None;
                    if let Some((_, end)) = history.outages.last_mut() {
                        *end = Some(event_time);
                    }
                }
                EventKind::Gap => gap = true,
                _ => {}
            }
        }
        state.status = match state.down_since {
            Some(_) => Status::Down,
            // The first probes may be lost without being an outage yet.
            None if state.status == Status::Waiting && sample.outcome.is_loss() => Status::Waiting,
            None => Status::Up,
        };

        match history.monitored.last_mut() {
            Some((_, end)) if !gap && !first => *end = time,
            _ => history.monitored.push((time, time)),
        }
        history.drop_before(time - HISTORY.num_milliseconds());
    }

    /// Puts what earlier runs recorded in front of what this one has seen.
    pub fn add_past(&mut self, past: Vec<TargetHistory>) {
        for (history, mut past) in self.history.iter_mut().zip(past) {
            past.monitored.append(&mut history.monitored);
            past.outages.append(&mut history.outages);
            *history = past;
        }
    }
}

/// What earlier runs recorded in the last 24 hours before `until`, the start of this run.
pub fn load_past(dir: &Path, targets: &[Target], until: DateTime<Local>) -> Result<Vec<TargetHistory>> {
    load_history(dir, targets, until - HISTORY, until)
}

/// The history between two times from the files in `dir`. Targets are recognised by name and address.
pub fn load_history(
    dir: &Path,
    targets: &[Target],
    from: DateTime<Local>,
    until: DateTime<Local>,
) -> Result<Vec<TargetHistory>> {
    let ds = report::load(dir, DateRange { from: Some(from.date_naive()), to: Some(until.date_naive()) })?;
    let until = until.timestamp_millis();
    let history = |target: &Target| {
        let Some(idx) = ds.targets.iter().position(|t| t.name == target.name && t.address == target.endpoint()) else {
            return TargetHistory::default();
        };
        // The files hold whole days, and the current run may be writing to them already.
        let before = |start: i64, end: i64| (start < until).then(|| (start, end.min(until)));
        let mut history = TargetHistory {
            monitored: ds.monitored[idx].iter().filter_map(|&(start, end)| before(start, end)).collect(),
            outages: ds
                .outages
                .iter()
                .filter(|o| o.target == idx)
                .filter_map(|o| before(o.start, o.end).map(|(start, end)| (start, Some(end))))
                .collect(),
        };
        history.drop_before(from.timestamp_millis());
        history
    };
    Ok(targets.iter().map(history).collect())
}

#[cfg(test)]
mod tests {
    use std::io::Write;
    use std::sync::LazyLock;
    use std::time::Duration;

    use super::*;
    use crate::recorder::Recorder;
    use crate::runner::Schedule;
    use crate::sample::Outcome;
    use crate::target::TargetSpec;

    /// Close to now, because events are filed under the current date.
    static START: LazyLock<i64> = LazyLock::new(|| Local::now().timestamp() - 700);
    type Periods = (Vec<(i64, i64)>, Vec<(i64, Option<i64>)>);

    fn time(secs: i64) -> DateTime<Local> {
        DateTime::from_timestamp(*START + secs, 0).unwrap().with_timezone(&Local)
    }

    fn targets() -> Vec<Target> {
        vec!["isp=1.1.1.1".parse::<TargetSpec>().unwrap().resolve().unwrap()]
    }

    fn recorder(dir: &Path) -> Recorder {
        let schedule = Schedule { interval: Duration::from_secs(1), timeout: Duration::from_secs(1) };
        Recorder::new(dir, targets(), schedule, 3).unwrap()
    }

    fn probe(recorder: &mut Recorder, live: &mut Live, secs: i64, ok: bool) {
        let outcome = if ok { Outcome::Reply { rtt: Duration::from_micros(12_500) } } else { Outcome::Timeout };
        let sample = Sample { target: 0, time: time(secs), seq: secs as u16, outcome };
        let events = recorder.record(&sample).unwrap();
        live.update(&sample, &events);
    }

    /// Seconds after START.
    fn secs(history: &TargetHistory) -> Periods {
        let secs = |ms: i64| ms / 1000 - *START;
        (
            history.monitored.iter().map(|&(start, end)| (secs(start), secs(end))).collect(),
            history.outages.iter().map(|&(start, end)| (secs(start), end.map(secs))).collect(),
        )
    }

    #[test]
    fn follows_samples_and_outages() {
        let dir = tempfile::tempdir().unwrap();
        let (mut recorder, mut live) = (recorder(dir.path()), Live::new(&targets()));
        let mut check = |s: i64, ok: bool, status: Status, down_since: Option<i64>| {
            probe(&mut recorder, &mut live, s, ok);
            let state = &live.states[0];
            let expected = (status, ok.then_some(12.5), down_since.map(|s| (*START + s) * 1000));
            assert_eq!((state.status, state.latency_ms, state.down_since), expected, "at {s}");
        };
        check(0, false, Status::Waiting, None);
        check(1, true, Status::Up, None);
        check(2, false, Status::Up, None);
        check(3, false, Status::Up, None);
        check(4, false, Status::Down, Some(2));
        check(5, true, Status::Up, None);
    }

    #[test]
    fn history_survives_restarts_and_gaps() {
        let dir = tempfile::tempdir().unwrap();
        let mut live = Live::new(&targets());
        let mut first = recorder(dir.path());
        for s in (0..20).chain(500..520) {
            // Down from 5 to 10, and still down when the first part ends.
            probe(&mut first, &mut live, s, !(5..10).contains(&s) && !(15..20).contains(&s));
        }
        // The gap ends the outage at its last lost probe.
        let expected = (vec![(0, 19), (500, 519)], vec![(5, Some(10)), (15, Some(19))]);
        assert_eq!(secs(&live.history[0]), expected);

        let past = load_past(dir.path(), &targets(), time(600)).unwrap();
        assert_eq!(secs(&past[0]), expected, "the files say the same");

        // The next run writes to the same files before the past is loaded.
        let mut live = Live::new(&targets());
        let events = dir.path().join(format!("events-{}.csv", Local::now().format("%Y-%m-%d")));
        let started = format!("{},monitor_started,,,,,\n", time(600).to_rfc3339());
        std::fs::OpenOptions::new().append(true).open(events).unwrap().write_all(started.as_bytes()).unwrap();
        let mut second = recorder(dir.path());
        for s in 600..605 {
            probe(&mut second, &mut live, s, false);
        }
        live.add_past(load_past(dir.path(), &targets(), time(600)).unwrap());
        let (monitored, outages) = secs(&live.history[0]);
        assert_eq!(monitored, [(0, 19), (500, 519), (600, 604)]);
        assert_eq!(outages, [(5, Some(10)), (15, Some(19)), (600, None)]);

        // A day later the first part is dropped.
        probe(&mut second, &mut live, 86_400 + 300, true);
        assert_eq!(secs(&live.history[0]).0, [(500, 519), (600, 604), (86_700, 86_700)]);
        let other = vec!["isp=8.8.8.8".parse::<TargetSpec>().unwrap().resolve().unwrap()];
        assert_eq!(load_past(dir.path(), &other, time(600)).unwrap(), [TargetHistory::default()]);
    }
}
