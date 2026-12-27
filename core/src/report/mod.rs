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
        let monitored: Vec<i64> = ds.monitored[0].iter().map(|(start, end)| (end - start) / 1000).collect();
        assert_eq!(monitored, [399, 99], "the sleep gap splits the monitored time");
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

    /// Writes the files of a monitor probing a gateway and two internet targets every second.
    /// `down` lists (target, first loss, first reply); no reply means the outage has no recorded end.
    fn write_files(dir: &Path, sessions: &[std::ops::Range<i64>], down: &[(usize, i64, Option<i64>)]) {
        let targets = ["gateway,192.168.0.1", "a,1.1.1.1", "b,8.8.8.8"];
        let time = |s: i64| format!("2026-12-27T12:{:02}:{:02}.000-03:00", s / 60, s % 60);
        let mut samples = "timestamp,target,address,probe,seq,status,rtt_ms,error\n".to_owned();
        let mut events = "timestamp,event,target,address,duration_s,lost,details\n".to_owned();
        for session in sessions {
            events += &format!("{},monitor_started,,,,,test\n", time(session.start));
            for s in session.clone() {
                for (t, target) in targets.iter().enumerate() {
                    let lost = down.iter().any(|&(d, start, end)| {
                        d == t && session.contains(&start) && s >= start && end.is_none_or(|end| s < end)
                    });
                    let result = if lost { "timeout,," } else { "ok,10.0," };
                    samples += &format!("{},{target},icmp,{s},{result}\n", time(s));
                }
            }
        }
        for &(t, start, end) in down {
            events += &format!("{},outage_started,{},,3,\n", time(start), targets[t]);
            if let Some(end) = end {
                // A millisecond off, as rounding can make it.
                let duration = (end - start) as f64 - 0.001;
                events += &format!("{},outage_ended,{},{duration:.3},{},\n", time(end), targets[t], end - start);
            }
        }
        std::fs::write(dir.join("samples-2026-12-27.csv"), samples).unwrap();
        std::fs::write(dir.join("events-2026-12-27.csv"), events).unwrap();
    }

    /// Scope, start, end (seconds after 12:00), lost probes and "end not observed" of each incident.
    fn incidents(dir: &Path) -> Vec<(Scope, i64, i64, u64, bool)> {
        let ds = load(dir, DateRange::default()).unwrap();
        let noon = chrono::DateTime::parse_from_rfc3339("2026-12-27T12:00:00-03:00").unwrap().timestamp_millis();
        let secs = |ms: i64| (ms - noon) / 1000;
        analyze(&ds).incidents.iter().map(|i| (i.scope, secs(i.start), secs(i.end), i.lost, i.open_ended)).collect()
    }

    #[test]
    fn counts_only_the_time_when_all_internet_targets_are_down() {
        let dir = tempfile::tempdir().unwrap();
        let down = [
            // Both down for 15 s, then only `a` for minutes, then both again for 3 s.
            (1, 60, Some(300)),
            (2, 60, Some(75)),
            (2, 297, Some(300)),
            // Detected a second apart: one outage, without partial ones at its edges.
            (1, 400, Some(420)),
            (2, 401, Some(421)),
            // The router fails a bit later than the rest: still the home network.
            (1, 500, Some(530)),
            (2, 500, Some(530)),
            (0, 503, Some(530)),
        ];
        write_files(dir.path(), &[0..350, 350..600], &down);
        assert_eq!(
            incidents(dir.path()),
            [
                (Scope::Internet, 60, 75, 30, false),
                (Scope::Partial, 75, 297, 222, false),
                (Scope::Internet, 297, 300, 6, false),
                (Scope::Internet, 401, 420, 38, false),
                (Scope::HomeNetwork, 500, 530, 87, false),
            ]
        );
    }

    #[test]
    fn outage_without_an_end_stops_with_its_session() {
        let dir = tempfile::tempdir().unwrap();
        // The monitor is killed at 100 while both are down, and restarted within the same minute.
        write_files(dir.path(), &[0..100, 110..600], &[(1, 60, None), (2, 60, None)]);
        assert_eq!(incidents(dir.path()), [(Scope::Internet, 60, 99, 80, true)]);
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
