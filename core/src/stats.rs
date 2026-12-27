use crate::sample::Outcome;

/// Accumulates loss and latency statistics for one target.
#[derive(Debug, Default, Clone)]
pub struct Stats {
    sent: u64,
    received: u64,
    rtts_ms: Vec<f64>,
    jitter_sum: f64,
    jitter_count: u64,
    last_rtt: Option<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Summary {
    pub sent: u64,
    pub received: u64,
    pub lost: u64,
    pub loss_pct: f64,
    pub rtt: Option<RttSummary>,
}

/// Round-trip times in milliseconds.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RttSummary {
    pub min: f64,
    pub avg: f64,
    pub p50: f64,
    pub p95: f64,
    pub max: f64,
    /// Mean absolute difference between consecutive replies (RFC 3550 style, unsmoothed).
    pub jitter: Option<f64>,
}

impl Stats {
    pub fn add(&mut self, outcome: &Outcome) {
        self.sent += 1;
        let Some(rtt) = outcome.rtt() else { return };
        let ms = rtt.as_secs_f64() * 1000.0;
        self.received += 1;
        if let Some(previous) = self.last_rtt {
            self.jitter_sum += (ms - previous).abs();
            self.jitter_count += 1;
        }
        self.last_rtt = Some(ms);
        self.rtts_ms.push(ms);
    }

    pub fn summary(&self) -> Summary {
        let lost = self.sent - self.received;
        let loss_pct = if self.sent == 0 { 0.0 } else { lost as f64 * 100.0 / self.sent as f64 };
        let rtt = (!self.rtts_ms.is_empty()).then(|| {
            let mut sorted = self.rtts_ms.clone();
            sorted.sort_by(f64::total_cmp);
            RttSummary {
                min: sorted[0],
                avg: sorted.iter().sum::<f64>() / sorted.len() as f64,
                p50: percentile(&sorted, 50.0),
                p95: percentile(&sorted, 95.0),
                max: sorted[sorted.len() - 1],
                jitter: (self.jitter_count > 0).then_some(self.jitter_sum / self.jitter_count as f64),
            }
        });
        Summary { sent: self.sent, received: self.received, lost, loss_pct, rtt }
    }
}

/// Nearest-rank percentile of a sorted, non-empty slice.
pub(crate) fn percentile(sorted: &[f64], p: f64) -> f64 {
    let rank = (p / 100.0 * sorted.len() as f64).ceil() as usize;
    sorted[rank.clamp(1, sorted.len()) - 1]
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn reply(ms: u64) -> Outcome {
        Outcome::Reply { rtt: Duration::from_millis(ms) }
    }

    #[test]
    fn empty() {
        let s = Stats::default().summary();
        assert_eq!((s.sent, s.lost, s.loss_pct, s.rtt), (0, 0, 0.0, None));
    }

    #[test]
    fn loss_latency_and_jitter() {
        let mut stats = Stats::default();
        for o in [reply(10), Outcome::Timeout, reply(20), reply(30), Outcome::Error("x".into())] {
            stats.add(&o);
        }
        let s = stats.summary();
        assert_eq!((s.sent, s.received, s.lost), (5, 3, 2));
        assert!((s.loss_pct - 40.0).abs() < 1e-9);
        let rtt = s.rtt.unwrap();
        assert_eq!((rtt.min, rtt.p50, rtt.max), (10.0, 20.0, 30.0));
        assert!((rtt.avg - 20.0).abs() < 1e-9);
        assert_eq!(rtt.jitter, Some(10.0));
    }

    #[test]
    fn percentiles() {
        let v: Vec<f64> = (1..=100).map(f64::from).collect();
        assert_eq!(percentile(&v, 95.0), 95.0);
        assert_eq!(percentile(&v, 50.0), 50.0);
        assert_eq!(percentile(&[7.0], 95.0), 7.0);
    }
}
