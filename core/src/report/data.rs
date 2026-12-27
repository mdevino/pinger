//! Loads the CSV files written by the monitor into per-minute buckets.

use std::collections::{BTreeMap, HashMap};
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use chrono::{DateTime, FixedOffset, NaiveDate};
use serde::Deserialize;

use crate::recorder::{EVENTS_PREFIX, SAMPLES_PREFIX};

pub const MINUTE_MS: i64 = 60_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TargetInfo {
    pub name: String,
    pub address: String,
    pub probe: String,
    /// A private address (router, home network) rather than an internet host.
    pub local: bool,
}

/// Probes of one target within a time span. RTTs (ms) are in probe order.
#[derive(Debug, Default, Clone)]
pub struct Bucket {
    pub sent: u32,
    pub lost: u32,
    pub rtts: Vec<f32>,
}

impl Bucket {
    pub fn merge(&mut self, other: &Bucket) {
        self.sent += other.sent;
        self.lost += other.lost;
        self.rtts.extend_from_slice(&other.rtts);
    }

    pub fn loss_pct(&self) -> Option<f64> {
        (self.sent > 0).then(|| f64::from(self.lost) * 100.0 / f64::from(self.sent))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OutageEnd {
    Recovered,
    /// Tracking stopped while the target was still down (monitor stopped, gap).
    Interrupted(String),
    /// No end recorded: still going on, or its end lies outside the selected dates.
    Ongoing,
}

/// One target's outage, as recorded by the monitor. Times are Unix milliseconds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outage {
    pub target: usize,
    pub start: i64,
    pub end: i64,
    pub lost: u64,
    pub end_kind: OutageEnd,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Session {
    pub start: i64,
    pub details: String,
}

/// Inclusive range of days (by data file name) to load.
#[derive(Debug, Clone, Copy, Default)]
pub struct DateRange {
    pub from: Option<NaiveDate>,
    pub to: Option<NaiveDate>,
}

pub struct Dataset {
    pub targets: Vec<TargetInfo>,
    /// Per target: buckets keyed by minute (Unix ms / 60000).
    pub minutes: Vec<BTreeMap<i64, Bucket>>,
    pub outages: Vec<Outage>,
    pub sessions: Vec<Session>,
    /// First and last sample, Unix ms.
    pub first: i64,
    pub last: i64,
    /// UTC offset of the most recent sample; the report shows all times in it.
    pub offset: FixedOffset,
    pub skipped_rows: u64,
    pub sample_files: usize,
}

impl Dataset {
    pub fn time(&self, ms: i64) -> DateTime<FixedOffset> {
        DateTime::from_timestamp_millis(ms).unwrap_or_default().with_timezone(&self.offset)
    }

    /// Whether `target` has any samples in the minutes spanning `start..=end`.
    pub fn has_data(&self, target: usize, start: i64, end: i64) -> bool {
        self.minutes[target].range(start.div_euclid(MINUTE_MS)..=end.div_euclid(MINUTE_MS)).any(|(_, b)| b.sent > 0)
    }
}

#[derive(Deserialize)]
struct SampleRow {
    timestamp: String,
    target: String,
    address: String,
    probe: String,
    status: String,
    rtt_ms: Option<f64>,
}

#[derive(Deserialize)]
struct EventRow {
    timestamp: String,
    event: String,
    target: String,
    address: String,
    duration_s: Option<f64>,
    lost: Option<u64>,
    details: String,
}

pub fn load(dir: &Path, range: DateRange) -> Result<Dataset> {
    let sample_files = data_files(dir, SAMPLES_PREFIX, range)?;
    if sample_files.is_empty() {
        bail!("no {SAMPLES_PREFIX}-YYYY-MM-DD.csv files for the selected dates in {}", dir.display());
    }
    let mut builder = Builder::default();
    for path in &sample_files {
        builder.read_samples(path)?;
    }
    for path in data_files(dir, EVENTS_PREFIX, range)? {
        builder.read_events(&path)?;
    }
    builder.finish(sample_files.len())
}

fn data_files(dir: &Path, prefix: &str, range: DateRange) -> Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    for entry in std::fs::read_dir(dir).with_context(|| format!("cannot read {}", dir.display()))? {
        let path = entry?.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else { continue };
        let Some(date) =
            name.strip_prefix(prefix).and_then(|r| r.strip_prefix('-')).and_then(|r| r.strip_suffix(".csv"))
        else {
            continue;
        };
        let Ok(date) = NaiveDate::parse_from_str(date, "%Y-%m-%d") else { continue };
        if range.from.is_some_and(|from| date < from) || range.to.is_some_and(|to| date > to) {
            continue;
        }
        files.push((date, path));
    }
    files.sort();
    Ok(files.into_iter().map(|(_, path)| path).collect())
}

#[derive(Default)]
struct Builder {
    targets: Vec<TargetInfo>,
    index: HashMap<(String, String), usize>,
    minutes: Vec<BTreeMap<i64, Bucket>>,
    last_seen: Vec<i64>,
    first: Option<i64>,
    last: Option<(i64, FixedOffset)>,
    starts: Vec<(usize, i64, u64)>,
    outages: Vec<Outage>,
    sessions: Vec<Session>,
    skipped: u64,
}

impl Builder {
    fn target(&mut self, name: &str, address: &str, probe: &str) -> usize {
        let key = (name.to_owned(), address.to_owned());
        if let Some(&idx) = self.index.get(&key) {
            if self.targets[idx].probe.is_empty() {
                self.targets[idx].probe = probe.to_owned();
            }
            return idx;
        }
        let idx = self.targets.len();
        self.targets.push(TargetInfo {
            name: name.to_owned(),
            address: address.to_owned(),
            probe: probe.to_owned(),
            local: is_local(address),
        });
        self.minutes.push(BTreeMap::new());
        self.last_seen.push(i64::MIN);
        self.index.insert(key, idx);
        idx
    }

    fn read_samples(&mut self, path: &Path) -> Result<()> {
        let mut reader = csv::Reader::from_path(path).with_context(|| format!("cannot read {}", path.display()))?;
        for row in reader.deserialize::<SampleRow>() {
            let Some((row, time)) = row.ok().and_then(|r| parse_time(&r.timestamp).map(|t| (r, t))) else {
                self.skipped += 1;
                continue;
            };
            let ms = time.timestamp_millis();
            let target = self.target(&row.target, &row.address, &row.probe);
            let bucket = self.minutes[target].entry(ms.div_euclid(MINUTE_MS)).or_default();
            bucket.sent += 1;
            match (row.status.as_str(), row.rtt_ms) {
                ("ok", Some(rtt)) => bucket.rtts.push(rtt as f32),
                _ => bucket.lost += 1,
            }
            self.first = Some(self.first.map_or(ms, |first| first.min(ms)));
            if self.last.is_none_or(|(last, _)| ms >= last) {
                self.last = Some((ms, *time.offset()));
            }
            self.last_seen[target] = self.last_seen[target].max(ms);
        }
        Ok(())
    }

    fn read_events(&mut self, path: &Path) -> Result<()> {
        let mut reader = csv::Reader::from_path(path).with_context(|| format!("cannot read {}", path.display()))?;
        for row in reader.deserialize::<EventRow>() {
            let Some((row, time)) = row.ok().and_then(|r| parse_time(&r.timestamp).map(|t| (r, t))) else {
                self.skipped += 1;
                continue;
            };
            let ms = time.timestamp_millis();
            match row.event.as_str() {
                "monitor_started" => self.sessions.push(Session { start: ms, details: row.details }),
                "outage_started" => {
                    let target = self.target(&row.target, &row.address, "");
                    self.starts.push((target, ms, row.lost.unwrap_or(0)));
                }
                "outage_ended" => {
                    let Some(duration_s) = row.duration_s else {
                        self.skipped += 1;
                        continue;
                    };
                    let target = self.target(&row.target, &row.address, "");
                    self.outages.push(Outage {
                        target,
                        start: ms - (duration_s * 1000.0).round() as i64,
                        end: ms,
                        lost: row.lost.unwrap_or(0),
                        end_kind: if row.details.is_empty() {
                            OutageEnd::Recovered
                        } else {
                            OutageEnd::Interrupted(row.details)
                        },
                    });
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn finish(mut self, sample_files: usize) -> Result<Dataset> {
        let (Some(first), Some((last, offset))) = (self.first, self.last) else {
            bail!("the data files contain no valid samples");
        };
        for (target, start, lost) in std::mem::take(&mut self.starts) {
            let ended = self.outages.iter().any(|o| o.target == target && (o.start - start).abs() <= 1500);
            if !ended {
                let end = self.last_seen[target].max(start);
                self.outages.push(Outage { target, start, end, lost, end_kind: OutageEnd::Ongoing });
            }
        }
        self.outages.sort_by_key(|o| (o.start, o.target));
        self.sessions.sort_by_key(|s| s.start);
        Ok(Dataset {
            targets: self.targets,
            minutes: self.minutes,
            outages: self.outages,
            sessions: self.sessions,
            first,
            last,
            offset,
            skipped_rows: self.skipped,
            sample_files,
        })
    }
}

fn parse_time(s: &str) -> Option<DateTime<FixedOffset>> {
    DateTime::parse_from_rfc3339(s).ok()
}

/// Private, loopback and link-local addresses belong to the home network.
pub fn is_local(address: &str) -> bool {
    let ip = address.parse::<IpAddr>().or_else(|_| address.parse::<SocketAddr>().map(|s| s.ip()));
    match ip {
        Ok(IpAddr::V4(ip)) => ip.is_private() || ip.is_loopback() || ip.is_link_local(),
        Ok(IpAddr::V6(ip)) => {
            let first = ip.segments()[0];
            ip.is_loopback() || first & 0xfe00 == 0xfc00 || first & 0xffc0 == 0xfe80
        }
        Err(_) => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_local_addresses() {
        for local in ["192.168.0.1", "10.0.0.1", "172.16.5.4", "127.0.0.1", "[fe80::1]:443", "fd00::1"] {
            assert!(is_local(local), "{local}");
        }
        // 100.64.0.0/10 (carrier-grade NAT) is the ISP's network, not the home's.
        for internet in ["1.1.1.1", "1.1.1.1:443", "201.17.10.9", "100.64.0.1", "2606:4700::1111", "garbage"] {
            assert!(!is_local(internet), "{internet}");
        }
    }
}
