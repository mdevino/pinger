//! Turns a dataset into the figures the report shows.

use std::collections::{BTreeMap, BTreeSet};

use chrono::{NaiveDate, Timelike};

use super::data::{Bucket, Dataset, MINUTE_MS, OutageEnd};
use crate::stats::{RttSummary, percentile};

/// Partial outages closer than this are one incident, and shorter ones at the edge of a full
/// outage are part of it: each target detects the same failure a probe or two apart.
const MERGE_SLACK_MS: i64 = 5_000;
/// Targets are probed at the same moment, but their recorded times can differ by a millisecond or so.
/// One failing just as another recovers is not a shared outage.
const TIME_JITTER_MS: i64 = 50;
/// Periods without any samples longer than this are listed as gaps.
const MIN_GAP_MS: i64 = 5 * MINUTE_MS;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    /// Every internet target was down while the router (if monitored) answered.
    Internet,
    /// The router and the internet targets were all down.
    HomeNetwork,
    /// Only some targets were down.
    Partial,
}

#[derive(Debug, Clone)]
pub struct Incident {
    pub start: i64,
    pub end: i64,
    pub down: Vec<usize>,
    /// Targets with data during the incident that were not down.
    pub up: Vec<usize>,
    pub scope: Scope,
    pub lost: u64,
    /// The end was not observed (ongoing, or interrupted).
    pub open_ended: bool,
}

impl Incident {
    pub fn duration(&self) -> i64 {
        self.end - self.start
    }
}

#[derive(Debug, Clone)]
pub struct TargetSummary {
    pub sent: u64,
    pub lost: u64,
    pub rtt: Option<RttSummary>,
    pub outages: usize,
    pub downtime: i64,
    pub longest: i64,
}

impl TargetSummary {
    pub fn loss_pct(&self) -> Option<f64> {
        (self.sent > 0).then_some(self.lost as f64 * 100.0 / self.sent as f64)
    }
}

pub struct Analysis {
    pub summaries: Vec<TargetSummary>,
    pub incidents: Vec<Incident>,
    /// Time with at least one sample, at minute resolution.
    pub coverage: i64,
    /// Periods without any samples (computer off or asleep, monitor not running).
    pub gaps: Vec<(i64, i64)>,
    pub has_local: bool,
    /// The targets headline loss figures are based on: internet targets, or all if there are none.
    pub internet_targets: Vec<usize>,
}

impl Analysis {
    pub fn incidents_of(&self, scope: Scope) -> impl Iterator<Item = &Incident> {
        self.incidents.iter().filter(move |i| i.scope == scope)
    }

    /// The lowest overall loss among the internet targets, with that target.
    pub fn lowest_internet_loss(&self) -> Option<(usize, f64)> {
        self.internet_targets
            .iter()
            .filter_map(|&t| self.summaries[t].loss_pct().map(|loss| (t, loss)))
            .min_by(|a, b| a.1.total_cmp(&b.1))
    }
}

pub fn analyze(ds: &Dataset) -> Analysis {
    let n = ds.targets.len();
    let summaries = (0..n).map(|t| summarize(ds, t)).collect();

    let covered: BTreeSet<i64> = ds.minutes.iter().flat_map(|m| m.keys().copied()).collect();
    let gaps = covered
        .iter()
        .zip(covered.iter().skip(1))
        .map(|(&a, &b)| ((a + 1) * MINUTE_MS, b * MINUTE_MS))
        .filter(|(start, end)| end - start >= MIN_GAP_MS)
        .collect();

    let has_local = ds.targets.iter().any(|t| t.local);
    let mut internet_targets: Vec<usize> = (0..n).filter(|&t| !ds.targets[t].local).collect();
    if internet_targets.is_empty() {
        internet_targets = (0..n).collect();
    }

    Analysis {
        summaries,
        incidents: incidents(ds),
        coverage: covered.len() as i64 * MINUTE_MS,
        gaps,
        has_local,
        internet_targets,
    }
}

fn summarize(ds: &Dataset, target: usize) -> TargetSummary {
    let mut sent = 0u64;
    let mut lost = 0u64;
    let mut rtts = Vec::new();
    for bucket in ds.minutes[target].values() {
        sent += u64::from(bucket.sent);
        lost += u64::from(bucket.lost);
        rtts.extend(bucket.rtts.iter().map(|&r| f64::from(r)));
    }
    let outages: Vec<_> = ds.outages.iter().filter(|o| o.target == target).collect();
    TargetSummary {
        sent,
        lost,
        rtt: rtt_summary(&rtts),
        outages: outages.len(),
        downtime: outages.iter().map(|o| o.end - o.start).sum(),
        longest: outages.iter().map(|o| o.end - o.start).max().unwrap_or(0),
    }
}

/// Summary of RTTs given in probe order (jitter depends on the order).
pub fn rtt_summary(rtts: &[f64]) -> Option<RttSummary> {
    if rtts.is_empty() {
        return None;
    }
    let jitter =
        (rtts.len() > 1).then(|| rtts.windows(2).map(|w| (w[1] - w[0]).abs()).sum::<f64>() / (rtts.len() - 1) as f64);
    let mut sorted = rtts.to_vec();
    sorted.sort_by(f64::total_cmp);
    Some(RttSummary {
        min: sorted[0],
        avg: sorted.iter().sum::<f64>() / sorted.len() as f64,
        p50: percentile(&sorted, 50.0),
        p95: percentile(&sorted, 95.0),
        max: sorted[sorted.len() - 1],
        jitter,
    })
}

/// A period in which the same kind of outage was going on.
struct Period {
    start: i64,
    end: i64,
    /// Every internet target was down, for the whole period.
    all_internet: bool,
    /// Targets that were down at some point in it.
    down: BTreeSet<usize>,
    /// It ends where an outage without a recorded end does.
    open_ended: bool,
}

/// Splits the recorded outages into periods in which all internet targets were down at the same
/// time and periods in which only some targets were, so that a host that is down for longer than
/// the others doesn't turn their short outage into a long one.
fn incidents(ds: &Dataset) -> Vec<Incident> {
    let mut merged: Vec<Period> = Vec::new();
    let mut periods = periods(ds);
    for period in &mut periods {
        period.all_internet &= period.end - period.start > TIME_JITTER_MS;
    }
    for (idx, period) in periods.iter().enumerate() {
        if !period.all_internet && period.end - period.start <= MERGE_SLACK_MS {
            // Targets rarely fail and recover on the same probe: the edges of a full outage aren't incidents.
            let after = idx.checked_sub(1).is_some_and(|i| periods[i].all_internet && periods[i].end == period.start);
            let before = periods.get(idx + 1).is_some_and(|next| next.all_internet && next.start == period.end);
            if after || before {
                continue;
            }
        }
        match merged.last_mut() {
            Some(last) if !last.all_internet && !period.all_internet && period.start <= last.end + MERGE_SLACK_MS => {
                last.end = period.end;
                last.open_ended = period.open_ended;
                last.down.extend(&period.down);
            }
            _ => merged.push(Period { down: period.down.clone(), ..*period }),
        }
    }

    merged
        .into_iter()
        .map(|Period { start, end, all_internet, down, open_ended }| {
            let scope = match (all_internet, down.iter().any(|&t| ds.targets[t].local)) {
                (true, false) => Scope::Internet,
                (true, true) => Scope::HomeNetwork,
                (false, _) => Scope::Partial,
            };
            // An observed end is the first reply; an open one is the last lost probe, which counts too.
            let lost_until = end + i64::from(open_ended);
            Incident {
                start,
                end,
                up: (0..ds.targets.len()).filter(|t| !down.contains(t) && ds.has_data(*t, start, end)).collect(),
                scope,
                lost: down.iter().map(|&t| ds.lost_between(t, start, lost_until)).sum(),
                open_ended,
                down: down.into_iter().collect(),
            }
        })
        .collect()
}

/// The time covered by outages, cut wherever "all internet targets are down" starts or stops being true.
fn periods(ds: &Dataset) -> Vec<Period> {
    // Per time: the outages that start and end there.
    let mut changes: BTreeMap<i64, Vec<(usize, i32, bool)>> = BTreeMap::new();
    for o in &ds.outages {
        changes.entry(o.start).or_default().push((o.target, 1, false));
        changes.entry(o.end).or_default().push((o.target, -1, o.end_kind != OutageEnd::Recovered));
    }

    let mut periods: Vec<Period> = Vec::new();
    let mut active = vec![0; ds.targets.len()];
    for ((&start, changed), (&end, next)) in changes.iter().zip(changes.iter().skip(1)) {
        for &(target, change, _) in changed {
            active[target] += change;
        }
        let down: BTreeSet<usize> = (0..active.len()).filter(|&t| active[t] > 0).collect();
        if down.is_empty() {
            continue;
        }
        let internet = |t: &usize| !ds.targets[*t].local;
        let all_internet = down.iter().any(internet)
            && (0..active.len()).filter(internet).all(|t| down.contains(&t) || !ds.has_data(t, start, end));
        let open_ended = next.iter().any(|&(_, _, open)| open);
        match periods.last_mut() {
            Some(last) if last.end == start && last.all_internet == all_internet => {
                last.end = end;
                last.open_ended = open_ended;
                last.down.extend(down);
            }
            _ => periods.push(Period { start, end, all_internet, down, open_ended }),
        }
    }
    periods
}

/// Statistics of one target in one time bucket.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BucketStats {
    pub sent: u32,
    pub lost: u32,
    pub p50: Option<f64>,
    pub p95: Option<f64>,
    pub max: Option<f64>,
}

impl BucketStats {
    fn from_bucket(bucket: &Bucket) -> Self {
        let mut sorted: Vec<f64> = bucket.rtts.iter().map(|&r| f64::from(r)).collect();
        sorted.sort_by(f64::total_cmp);
        let has = !sorted.is_empty();
        Self {
            sent: bucket.sent,
            lost: bucket.lost,
            p50: has.then(|| percentile(&sorted, 50.0)),
            p95: has.then(|| percentile(&sorted, 95.0)),
            max: sorted.last().copied(),
        }
    }

    pub fn loss_pct(&self) -> f64 {
        if self.sent == 0 { 0.0 } else { f64::from(self.lost) * 100.0 / f64::from(self.sent) }
    }
}

/// All targets' data in equal time buckets aligned to local time.
pub struct Timeline {
    pub bucket_ms: i64,
    /// Start of the first bucket, Unix ms.
    pub start: i64,
    /// `series[target][bucket]`, `None` where the target has no samples.
    pub series: Vec<Vec<Option<BucketStats>>>,
}

impl Timeline {
    pub fn len(&self) -> usize {
        self.series.first().map_or(0, Vec::len)
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn end(&self) -> i64 {
        self.start + self.len() as i64 * self.bucket_ms
    }

    pub fn bucket_start(&self, idx: usize) -> i64 {
        self.start + idx as i64 * self.bucket_ms
    }
}

const BUCKET_MINUTES: [i64; 12] = [1, 2, 5, 10, 15, 30, 60, 120, 180, 360, 720, 1440];

pub fn timeline(ds: &Dataset, max_buckets: i64) -> Timeline {
    let offset_ms = i64::from(ds.offset.local_minus_utc()) * 1000;
    let span_minutes = (ds.last - ds.first) / MINUTE_MS + 1;
    let minutes = BUCKET_MINUTES.into_iter().find(|m| span_minutes / m < max_buckets).unwrap_or(1440);
    let bucket_ms = minutes * MINUTE_MS;
    let index = |ms: i64| (ms + offset_ms).div_euclid(bucket_ms);
    let (first, last) = (index(ds.first), index(ds.last));
    let len = (last - first + 1) as usize;

    let series = ds
        .minutes
        .iter()
        .map(|minutes| {
            let mut buckets: Vec<Option<Bucket>> = vec![None; len];
            for (&minute, bucket) in minutes {
                let idx = (index(minute * MINUTE_MS) - first) as usize;
                if let Some(slot) = buckets.get_mut(idx) {
                    slot.get_or_insert_with(Bucket::default).merge(bucket);
                }
            }
            buckets.into_iter().map(|b| b.as_ref().map(BucketStats::from_bucket)).collect()
        })
        .collect();
    Timeline { bucket_ms, start: first * bucket_ms - offset_ms, series }
}

/// Per local hour, the merged bucket of each target.
pub fn hourly(ds: &Dataset) -> BTreeMap<(NaiveDate, u32), Vec<Bucket>> {
    let mut hours: BTreeMap<(NaiveDate, u32), Vec<Bucket>> = BTreeMap::new();
    for (target, minutes) in ds.minutes.iter().enumerate() {
        for (&minute, bucket) in minutes {
            let time = ds.time(minute * MINUTE_MS);
            let row = hours
                .entry((time.date_naive(), time.hour()))
                .or_insert_with(|| vec![Bucket::default(); ds.targets.len()]);
            row[target].merge(bucket);
        }
    }
    hours
}

/// The lowest loss among `targets` in a set of per-target buckets, ignoring targets without data.
pub fn lowest_loss(buckets: &[Bucket], targets: &[usize]) -> Option<(usize, f64)> {
    targets.iter().filter_map(|&t| buckets[t].loss_pct().map(|loss| (t, loss))).min_by(|a, b| a.1.total_cmp(&b.1))
}
