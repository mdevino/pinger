//! The current state of each target, for showing in a user interface.

use serde::Serialize;

use crate::recorder::{Event, EventKind};
use crate::sample::Sample;
use crate::target::Target;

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

pub fn initial(targets: &[Target]) -> Vec<TargetState> {
    let state = |t: &Target| TargetState {
        name: t.name.clone(),
        address: t.endpoint(),
        status: Status::Waiting,
        latency_ms: None,
        down_since: None,
    };
    targets.iter().map(state).collect()
}

/// Applies a sample and the events that recording it caused.
pub fn update(states: &mut [TargetState], sample: &Sample, events: &[Event]) {
    let state = &mut states[sample.target];
    state.latency_ms = sample.outcome.rtt().map(|rtt| rtt.as_secs_f64() * 1e3);
    for event in events {
        match event.kind {
            EventKind::OutageStarted => state.down_since = Some(event.time.timestamp_millis()),
            EventKind::OutageEnded => state.down_since = None,
            _ => {}
        }
    }
    state.status = match state.down_since {
        Some(_) => Status::Down,
        // The first probes may be lost without being an outage yet.
        None if state.status == Status::Waiting && sample.outcome.is_loss() => Status::Waiting,
        None => Status::Up,
    };
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use chrono::{DateTime, Local};

    use super::*;
    use crate::recorder::Recorder;
    use crate::runner::Schedule;
    use crate::sample::Outcome;
    use crate::target::TargetSpec;

    #[test]
    fn follows_samples_and_outages() {
        let dir = tempfile::tempdir().unwrap();
        let targets = vec!["isp=1.1.1.1".parse::<TargetSpec>().unwrap().resolve().unwrap()];
        let schedule = Schedule { interval: Duration::from_secs(1), timeout: Duration::from_secs(1) };
        let mut states = initial(&targets);
        let mut recorder = Recorder::new(dir.path(), targets, schedule, 3).unwrap();
        let start = 1_800_000_000;
        let mut probe = |s: i64, ok: bool| {
            let time = DateTime::from_timestamp(start + s, 0).unwrap().with_timezone(&Local);
            let outcome = if ok { Outcome::Reply { rtt: Duration::from_micros(12_500) } } else { Outcome::Timeout };
            let sample = Sample { target: 0, time, seq: s as u16, outcome };
            let events = recorder.record(&sample).unwrap();
            update(&mut states, &sample, &events);
            (states[0].status, states[0].latency_ms, states[0].down_since)
        };
        assert_eq!(probe(0, false), (Status::Waiting, None, None));
        assert_eq!(probe(1, true), (Status::Up, Some(12.5), None));
        assert_eq!(probe(2, false), (Status::Up, None, None));
        assert_eq!(probe(3, false), (Status::Up, None, None));
        assert_eq!(probe(4, false), (Status::Down, None, Some((start + 2) * 1000)));
        assert_eq!(probe(5, true), (Status::Up, Some(12.5), None));
    }
}
