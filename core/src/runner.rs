//! Runs one probe loop per target, each on its own thread.

use std::sync::mpsc::Sender;
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use chrono::Local;

use crate::probe::Prober;
use crate::sample::Sample;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Schedule {
    pub interval: Duration,
    pub timeout: Duration,
}

/// A stop flag that sleeping threads wake up for immediately.
#[derive(Debug, Clone, Default)]
pub struct StopSignal(Arc<(Mutex<bool>, Condvar)>);

impl StopSignal {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn stop(&self) {
        let (flag, condvar) = &*self.0;
        *flag.lock().unwrap_or_else(PoisonError::into_inner) = true;
        condvar.notify_all();
    }

    pub fn is_stopped(&self) -> bool {
        *self.0.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Sleeps up to `duration`; returns true if stopped.
    pub fn wait(&self, duration: Duration) -> bool {
        let (flag, condvar) = &*self.0;
        let guard = flag.lock().unwrap_or_else(PoisonError::into_inner);
        let (guard, _) =
            condvar.wait_timeout_while(guard, duration, |stopped| !*stopped).unwrap_or_else(PoisonError::into_inner);
        *guard
    }
}

/// Probes on a fixed grid (start + n * interval). A probe that runs slightly
/// past its slot (e.g. a timeout equal to the interval) is followed at once by
/// the next one, so lost probes keep the same rate as answered ones and loss
/// isn't under-counted. Slots missed by more than half an interval (a timeout
/// longer than the interval, a stalled process) are skipped, not bunched up.
pub fn spawn_probe_loop(
    target: usize,
    mut prober: Box<dyn Prober>,
    schedule: Schedule,
    stop: StopSignal,
    samples: Sender<Sample>,
) -> std::io::Result<JoinHandle<()>> {
    thread::Builder::new().name(format!("probe-{target}")).spawn(move || {
        let start = Instant::now();
        let mut slot: u64 = 0;
        let mut seq: u16 = 0;
        while !stop.is_stopped() {
            let time = Local::now();
            let outcome = prober.probe(seq, schedule.timeout);
            if samples.send(Sample { target, time, seq, outcome }).is_err() {
                break;
            }
            seq = seq.wrapping_add(1);
            let now = Instant::now();
            slot = next_slot(start, slot, now, schedule.interval);
            let due = slot_time(start, slot, schedule.interval);
            if stop.wait(due.saturating_duration_since(now)) {
                break;
            }
        }
    })
}

/// The slot to probe in after `current`, given that it is now `now`.
fn next_slot(start: Instant, current: u64, now: Instant, interval: Duration) -> u64 {
    let next = current + 1;
    if now <= slot_time(start, next, interval) + interval / 2 {
        return next;
    }
    let elapsed = now.duration_since(start).as_nanos() / interval.as_nanos().max(1);
    u64::try_from(elapsed).unwrap_or(u64::MAX - 1) + 1
}

fn slot_time(start: Instant, slot: u64, interval: Duration) -> Instant {
    let nanos = u128::from(slot) * interval.as_nanos();
    start + Duration::from_nanos(u64::try_from(nanos).unwrap_or(u64::MAX))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn next_slot_keeps_rate_and_skips_long_overruns() {
        let start = Instant::now();
        let ms = Duration::from_millis;
        let s = ms(1000);
        // Quick reply: wait for the next slot.
        assert_eq!(next_slot(start, 0, start + ms(20), s), 1);
        // Timeout equal to the interval: slightly late, still use slot 1 (immediately).
        assert_eq!(next_slot(start, 0, start + ms(1003), s), 1);
        assert_eq!(slot_time(start, 1, s), start + s);
        // Overran by more than half an interval: skip to the next future slot.
        assert_eq!(next_slot(start, 0, start + ms(2500), s), 3);
        assert_eq!(next_slot(start, 5, start + ms(5200), s), 6);
    }

    #[test]
    fn stop_wakes_waiters() {
        let stop = StopSignal::new();
        let waiter = {
            let stop = stop.clone();
            thread::spawn(move || stop.wait(Duration::from_secs(30)))
        };
        thread::sleep(Duration::from_millis(50));
        stop.stop();
        assert!(waiter.join().unwrap());
        assert!(stop.is_stopped());
    }
}
