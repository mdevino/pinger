use std::time::Duration;

use chrono::{DateTime, Local};

/// What happened to a single probe.
#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    Reply {
        rtt: Duration,
    },
    Timeout,
    /// The probe failed for another reason (unreachable, refused, ...).
    Error(String),
}

impl Outcome {
    pub fn is_loss(&self) -> bool {
        !matches!(self, Outcome::Reply { .. })
    }

    pub fn rtt(&self) -> Option<Duration> {
        match self {
            Outcome::Reply { rtt } => Some(*rtt),
            _ => None,
        }
    }

    pub fn status(&self) -> &'static str {
        match self {
            Outcome::Reply { .. } => "ok",
            Outcome::Timeout => "timeout",
            Outcome::Error(_) => "error",
        }
    }

    pub fn error(&self) -> Option<&str> {
        match self {
            Outcome::Error(message) => Some(message),
            _ => None,
        }
    }
}

/// One probe of one target. `target` indexes the monitor's target list.
#[derive(Debug, Clone)]
pub struct Sample {
    pub target: usize,
    /// When the probe was sent.
    pub time: DateTime<Local>,
    pub seq: u16,
    pub outcome: Outcome,
}
