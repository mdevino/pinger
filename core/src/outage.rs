use chrono::{DateTime, Local};

#[derive(Debug, Clone, PartialEq)]
pub enum OutageEvent {
    /// `threshold` consecutive probes were lost. `since` is when the first of them was sent.
    Started { since: DateTime<Local>, lost: u64 },
    /// The outage is over. `until` is the first reply, or the last lost probe if
    /// tracking was `interrupted` by a monitoring gap or by stopping.
    Ended { since: DateTime<Local>, until: DateTime<Local>, lost: u64, interrupted: bool },
}

/// Turns a stream of per-target probe results into outage start/end events.
#[derive(Debug)]
pub struct OutageDetector {
    threshold: u64,
    streak: Option<Streak>,
}

#[derive(Debug)]
struct Streak {
    since: DateTime<Local>,
    last: DateTime<Local>,
    lost: u64,
    reported: bool,
}

impl OutageDetector {
    pub fn new(threshold: u32) -> Self {
        Self { threshold: u64::from(threshold.max(1)), streak: None }
    }

    pub fn in_outage(&self) -> bool {
        self.streak.as_ref().is_some_and(|s| s.reported)
    }

    pub fn observe(&mut self, time: DateTime<Local>, loss: bool) -> Option<OutageEvent> {
        if loss {
            let streak = self.streak.get_or_insert(Streak { since: time, last: time, lost: 0, reported: false });
            streak.lost += 1;
            streak.last = time;
            if !streak.reported && streak.lost >= self.threshold {
                streak.reported = true;
                return Some(OutageEvent::Started { since: streak.since, lost: streak.lost });
            }
            None
        } else {
            let streak = self.streak.take()?;
            streak.reported.then_some(OutageEvent::Ended {
                since: streak.since,
                until: time,
                lost: streak.lost,
                interrupted: false,
            })
        }
    }

    /// Drops the current loss streak, e.g. because the computer slept or the
    /// monitor is stopping, so the outage isn't stretched over time we didn't observe.
    pub fn interrupt(&mut self) -> Option<OutageEvent> {
        let streak = self.streak.take()?;
        streak.reported.then_some(OutageEvent::Ended {
            since: streak.since,
            until: streak.last,
            lost: streak.lost,
            interrupted: true,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeDelta;

    fn at(secs: i64) -> DateTime<Local> {
        DateTime::from_timestamp(1_800_000_000 + secs, 0).unwrap().with_timezone(&Local)
    }

    #[test]
    fn short_loss_streaks_are_not_outages() {
        let mut d = OutageDetector::new(3);
        assert_eq!(d.observe(at(0), true), None);
        assert_eq!(d.observe(at(1), true), None);
        assert_eq!(d.observe(at(2), false), None);
        assert!(!d.in_outage());
    }

    #[test]
    fn reports_start_once_and_end_on_first_reply() {
        let mut d = OutageDetector::new(3);
        assert_eq!(d.observe(at(0), false), None);
        assert_eq!(d.observe(at(1), true), None);
        assert_eq!(d.observe(at(2), true), None);
        assert_eq!(d.observe(at(3), true), Some(OutageEvent::Started { since: at(1), lost: 3 }));
        assert!(d.in_outage());
        assert_eq!(d.observe(at(4), true), None);
        let ended = d.observe(at(5), false).unwrap();
        assert_eq!(ended, OutageEvent::Ended { since: at(1), until: at(5), lost: 4, interrupted: false });
        let OutageEvent::Ended { since, until, .. } = ended else { unreachable!() };
        assert_eq!(until - since, TimeDelta::seconds(4));
        assert!(!d.in_outage());
    }

    #[test]
    fn interrupt_ends_at_last_loss() {
        let mut d = OutageDetector::new(1);
        assert!(d.observe(at(0), true).is_some());
        d.observe(at(1), true);
        assert_eq!(d.interrupt(), Some(OutageEvent::Ended { since: at(0), until: at(1), lost: 2, interrupted: true }));
        assert_eq!(d.interrupt(), None);
        assert_eq!(d.observe(at(9), false), None);
    }

    #[test]
    fn interrupting_unreported_streak_is_silent() {
        let mut d = OutageDetector::new(3);
        d.observe(at(0), true);
        assert_eq!(d.interrupt(), None);
    }
}
