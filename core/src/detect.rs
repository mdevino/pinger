//! Finds the home gateway and the ISP's first router the way `tracert` does:
//! pings that expire after 1, 2, 3... hops make each router on the way reveal
//! its address. Windows only for now.

use std::net::Ipv4Addr;

/// Whether `detect` works on this platform.
pub const SUPPORTED: bool = cfg!(windows);

/// The trace goes towards this address, but never needs to get there.
#[cfg(windows)]
const TRACE_TO: Ipv4Addr = Ipv4Addr::new(1, 1, 1, 1);

/// Everything is tried this many times, and must work in most of them.
#[cfg(any(windows, test))]
const ROUNDS: usize = 5;

#[cfg(windows)]
const TIMEOUT: std::time::Duration = std::time::Duration::from_secs(1);

#[cfg(windows)]
const RETRY_FOR: std::time::Duration = std::time::Duration::from_secs(60);

/// Routers further away than this may well belong to another network than the ISP's.
#[cfg(windows)]
const MAX_HOPS: u8 = 6;

/// What was found. Both addresses answer normal pings.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Detected {
    pub gateway: Option<Ipv4Addr>,
    pub isp: Option<Ipv4Addr>,
}

/// Takes several seconds, or over a minute if the ISP can't be reached. Finds
/// nothing on platforms that aren't `SUPPORTED`.
pub fn detect() -> Detected {
    #[cfg(windows)]
    {
        let start = std::time::Instant::now();
        retry(|| choose(&trace(), count_replies), || start.elapsed() < RETRY_FOR)
    }
    #[cfg(not(windows))]
    Detected::default()
}

/// Repeats while the ISP is missing, to get past an outage. A missing gateway
/// alone is no reason to: it is one hop away, so it just doesn't answer.
#[cfg(any(windows, test))]
fn retry(mut attempt: impl FnMut() -> Detected, mut may_retry: impl FnMut() -> bool) -> Detected {
    let mut found = attempt();
    while found.isp.is_none() && may_retry() {
        let next = attempt();
        found = Detected { gateway: found.gateway.or(next.gateway), isp: next.isp };
    }
    found
}

/// Picks the gateway and the ISP's router. `rounds` has the routers that hops
/// 1, 2, 3... revealed in each round (`None` for silence), and `count_replies`
/// pings all the given routers `ROUNDS` times.
///
/// The connection may well be losing packets right now, so routers are compared
/// with each other under the same conditions, and nothing is picked on thin
/// evidence: skipping the right router because of a lost packet would save the
/// wrong one for good.
#[cfg(any(windows, test))]
fn choose(rounds: &[Vec<Option<Ipv4Addr>>], count_replies: impl FnOnce(&[Ipv4Addr]) -> Vec<usize>) -> Detected {
    const MOST: usize = ROUNDS / 2 + 1;
    // Same rule as the report, so that it classifies both the way they were detected.
    let is_local = |ip: Ipv4Addr| crate::report::data::is_local(&ip.to_string());

    // The router seen most often at each hop, with how often.
    let hop_count = rounds.iter().map(Vec::len).max().unwrap_or(0);
    let routers: Vec<(usize, Ipv4Addr, usize)> = (0..hop_count)
        .filter_map(|hop| {
            let seen: Vec<Ipv4Addr> = rounds.iter().filter_map(|r| r.get(hop).copied().flatten()).collect();
            let times = |ip: &Ipv4Addr| seen.iter().filter(|s| *s == ip).count();
            seen.iter().max_by_key(|ip| times(ip)).map(|ip| (hop, *ip, times(ip)))
        })
        .collect();
    let addresses: Vec<Ipv4Addr> = routers.iter().map(|(_, ip, _)| *ip).collect();
    let replies = count_replies(&addresses);
    let routers = || routers.iter().zip(&replies).map(|(&(hop, ip, seen), &replies)| (hop, ip, seen, replies));

    let gateway = routers()
        .find(|&(hop, ip, seen, replies)| hop == 0 && is_local(ip) && seen >= MOST && replies >= MOST)
        .map(|(_, ip, ..)| ip);

    // Private addresses after the first are skipped: likely a second router at
    // home, which must not be mistaken for the ISP. So are routers that ignore
    // pings, which would look like a permanent outage: those that answer far
    // fewer than the others do at the same time.
    let public = || routers().filter(|&(_, ip, ..)| !is_local(ip));
    let best = public().map(|(.., replies)| replies).max().unwrap_or(0);
    let isp = public()
        .find(|&(.., replies)| replies * 2 > best)
        .filter(|&(_, _, seen, replies)| seen >= MOST && replies >= MOST)
        .map(|(_, ip, ..)| ip);
    Detected { gateway, isp }
}

/// Runs `f` for all items at the same time.
#[cfg(windows)]
fn in_parallel<T: Copy + Send, R: Send>(items: &[T], f: impl Fn(T) -> R + Sync) -> Vec<R> {
    std::thread::scope(|scope| {
        let f = &f;
        let threads: Vec<_> = items.iter().map(|&item| scope.spawn(move || f(item))).collect();
        threads.into_iter().map(|t| t.join().expect("detection thread panicked")).collect()
    })
}

#[cfg(windows)]
fn trace() -> Vec<Vec<Option<Ipv4Addr>>> {
    let ttls: Vec<u8> = (1..=MAX_HOPS).collect();
    (0..ROUNDS).map(|_| in_parallel(&ttls, |ttl| crate::probe::trace_hop(TRACE_TO, ttl, TIMEOUT))).collect()
}

#[cfg(windows)]
fn count_replies(routers: &[Ipv4Addr]) -> Vec<usize> {
    let mut replies = vec![0; routers.len()];
    for round in 0..ROUNDS {
        // Spread out, so that a short dropout can't affect every round.
        if round > 0 {
            std::thread::sleep(std::time::Duration::from_millis(300));
        }
        let answered = in_parallel(routers, |ip| {
            crate::probe::icmp(ip).is_ok_and(|mut prober| !prober.probe(0, TIMEOUT).is_loss())
        });
        replies.iter_mut().zip(answered).for_each(|(count, ok)| *count += usize::from(ok));
    }
    replies
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOME: &str = "192.168.0.1";
    const ISP: &str = "201.17.10.9";
    const NEXT: &str = "201.17.5.76";

    /// Each router: address (`*` if silent), rounds it showed up in, pings it answered.
    fn detect(routers: &[(&str, usize, usize)]) -> Detected {
        let rounds: Vec<Vec<Option<Ipv4Addr>>> = (0..ROUNDS)
            .map(|round| routers.iter().map(|(ip, seen, _)| ip.parse().ok().filter(|_| round < *seen)).collect())
            .collect();
        choose(&rounds, |ips| ips.iter().map(|ip| routers.iter().find(|r| r.0 == ip.to_string()).unwrap().2).collect())
    }

    fn found(gateway: &str, isp: &str) -> Detected {
        Detected { gateway: gateway.parse().ok(), isp: isp.parse().ok() }
    }

    #[test]
    fn skips_silent_hops() {
        assert_eq!(detect(&[(HOME, 5, 5), ("*", 0, 0), (ISP, 5, 5), (NEXT, 5, 5)]), found(HOME, ISP));
    }

    #[test]
    fn skips_a_second_home_router_but_not_carrier_grade_nat() {
        let routers = [("192.168.1.1", 5, 5), (HOME, 5, 5), ("100.64.0.1", 5, 5), (ISP, 5, 5)];
        assert_eq!(detect(&routers), found("192.168.1.1", "100.64.0.1"));
    }

    #[test]
    fn skips_routers_that_ignore_pings() {
        assert_eq!(detect(&[(HOME, 5, 5), (ISP, 5, 0), (NEXT, 5, 5)]), found(HOME, NEXT));
        assert_eq!(detect(&[(HOME, 5, 0), (ISP, 5, 5)]), found("-", ISP));
    }

    #[test]
    fn lost_packets_never_lead_to_a_further_router() {
        // Some loss: still the nearest one.
        assert_eq!(detect(&[(HOME, 5, 5), (ISP, 3, 3), (NEXT, 5, 5)]), found(HOME, ISP));
        // Too much loss to tell: none, rather than the next one.
        assert_eq!(detect(&[(HOME, 5, 5), (ISP, 5, 2), (NEXT, 5, 3)]), found(HOME, "-"));
        assert_eq!(detect(&[(HOME, 5, 5), (ISP, 1, 5), (NEXT, 5, 5)]), found(HOME, "-"));
        // The nearer router may have been missed if this one hardly showed up either.
        assert_eq!(detect(&[(HOME, 5, 5), ("*", 0, 0), (NEXT, 2, 5)]), found(HOME, "-"));
    }

    #[test]
    fn retries_until_the_isp_is_found() {
        let run = |attempts: &[Detected], allowed: usize| {
            let (mut made, mut retries) = (0, 0);
            let result = retry(
                || {
                    made += 1;
                    attempts[made - 1]
                },
                || {
                    retries += 1;
                    retries <= allowed
                },
            );
            (result, made)
        };
        let outage = found(HOME, "-");
        assert_eq!(run(&[outage, outage, found("-", ISP)], 9), (found(HOME, ISP), 3));
        assert_eq!(run(&[outage, outage, outage], 2), (outage, 3));
        assert_eq!(run(&[found("-", ISP)], 9), (found("-", ISP), 1));
    }

    #[test]
    fn reports_what_is_missing() {
        assert_eq!(detect(&[]), found("-", "-"));
        assert_eq!(detect(&[("*", 0, 0), ("*", 0, 0)]), found("-", "-"));
        assert_eq!(detect(&[(HOME, 5, 5), ("*", 0, 0)]), found(HOME, "-"));
        // A computer connected straight to the ISP has no gateway of its own.
        assert_eq!(detect(&[(ISP, 5, 5)]), found("-", ISP));
    }
}
