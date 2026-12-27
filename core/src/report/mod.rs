//! The HTML report built from the monitor's CSV files.

pub mod analysis;
pub mod data;
mod fmt;
mod html;
mod svg;

pub use data::{DateRange, load};
pub use html::render;

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::time::Duration;

    use chrono::{Local, TimeZone};

    use super::analysis::{Scope, analyze, timeline};
    use super::*;
    use crate::recorder::Recorder;
    use crate::runner::Schedule;
    use crate::sample::{Outcome, Sample};
    use crate::target::TargetSpec;

    /// Records a scripted scenario through the real recorder: gateway + two internet targets.
    fn record(dir: &Path) {
        let targets = ["gateway=192.168.0.1", "a=1.1.1.1", "b=8.8.8.8"]
            .iter()
            .map(|s| s.parse::<TargetSpec>().unwrap().resolve().unwrap())
            .collect();
        let schedule = Schedule { interval: Duration::from_secs(1), timeout: Duration::from_secs(1) };
        let mut recorder = Recorder::new(dir, targets, schedule, 3).unwrap();
        recorder.start("test".into()).unwrap();
        let down = |s: i64, t: usize| match s {
            100..130 => t > 0,  // internet outage, router fine
            200..220 => true,   // everything down: home network
            300..310 => t == 1, // one target only
            _ => false,
        };
        // Samples 0..400, a gap until 1000 (computer asleep), then 1000..1100.
        for s in (0..400).chain(1000..1100) {
            let time = Local.timestamp_opt(1_800_000_000 + s, 0).unwrap();
            for t in 0..3 {
                let outcome = if down(s, t) {
                    Outcome::Timeout
                } else {
                    Outcome::Reply { rtt: Duration::from_millis(10 + t as u64) }
                };
                recorder.record(&Sample { target: t, time, seq: s as u16, outcome }).unwrap();
            }
        }
        recorder.stop().unwrap();
    }

    #[test]
    fn classifies_incidents_and_gaps() {
        let dir = tempfile::tempdir().unwrap();
        record(dir.path());
        let ds = load(dir.path(), DateRange::default()).unwrap();
        assert_eq!(
            ds.targets.iter().map(|t| (t.name.as_str(), t.local)).collect::<Vec<_>>(),
            [("gateway", true), ("a", false), ("b", false)]
        );
        let a = analyze(&ds);

        let scopes: Vec<Scope> = a.incidents.iter().map(|i| i.scope).collect();
        assert_eq!(scopes, [Scope::Internet, Scope::HomeNetwork, Scope::Partial]);
        let internet = &a.incidents[0];
        assert_eq!(
            (internet.duration(), internet.down.as_slice(), internet.up.as_slice()),
            (30_000, &[1, 2][..], &[0][..])
        );
        assert_eq!(internet.lost, 60);
        assert!(!internet.open_ended);

        assert_eq!(a.gaps.len(), 1, "the sleep gap is found and not counted as an outage");
        assert_eq!(a.summaries[0].sent, 500);
        assert_eq!(a.summaries[0].lost, 20);
        assert_eq!(a.internet_targets, [1, 2]);
        let (best, loss) = a.lowest_internet_loss().unwrap();
        assert_eq!(best, 2);
        assert!((loss - 50.0 / 500.0 * 100.0).abs() < 1e-9);

        let tl = timeline(&ds, 288);
        assert!(tl.bucket_ms >= 60_000 && tl.len() as i64 <= 288);
        assert!(tl.series[0].iter().any(Option::is_none), "the gap shows as buckets without data");
    }

    #[test]
    fn renders_summary_and_escapes_names() {
        let dir = tempfile::tempdir().unwrap();
        record(dir.path());
        let ds = load(dir.path(), DateRange::default()).unwrap();
        let html = render(&ds, Local::now());
        assert!(html.starts_with("<!DOCTYPE html>"));
        assert!(html.contains("The internet connection was lost 1 time, for 30s in total."), "{html}");
        assert!(html.contains("During it the router (gateway) kept answering"));
        assert!(html.contains("1 other outage also made the router unreachable"));
        assert!(html.contains("1 interruption that affected only some targets"));
        assert!(!html.contains("http://") && !html.contains("https://"), "the report must not load anything");
    }

    #[test]
    fn date_range_selects_files() {
        let dir = tempfile::tempdir().unwrap();
        record(dir.path());
        let day = Local.timestamp_opt(1_800_000_000, 0).unwrap().date_naive();
        assert!(load(dir.path(), DateRange { from: Some(day), to: Some(day) }).is_ok());
        let later = day.succ_opt().unwrap().succ_opt().unwrap();
        let err = load(dir.path(), DateRange { from: Some(later), to: None }).err().unwrap();
        assert!(err.to_string().contains("no samples-YYYY-MM-DD.csv files"), "{err}");
    }
}
