//! Core of pinger: probing targets, detecting outages and recording the
//! evidence to CSV files. The CLI (and any future UI) is a thin layer on top.

pub mod detect;
pub mod icmp;
pub mod live;
pub mod outage;
pub mod probe;
pub mod recorder;
pub mod report;
pub mod runner;
pub mod sample;
pub mod stats;
pub mod storage;
pub mod target;
pub mod util;
