//! Serves the live dashboard to browsers on this computer.

use std::io::Cursor;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use anyhow::{Result, anyhow};
use chrono::{DateTime, Local, TimeDelta};
use pinger_core::live::{self, Live};
use pinger_core::recorder::Event;
use pinger_core::sample::Sample;
use pinger_core::target::Target;
use serde::Serialize;
use tiny_http::{Header, Method, Request, Response, Server};

/// "PING" on a phone keypad. Fixed, so that the address can be bookmarked.
const PORT: u16 = 7464;
const PAGE: &str = include_str!("dashboard.html");

/// Reading more days than this at once would take long and use a lot of memory.
const MAX_PERIOD: TimeDelta = TimeDelta::days(31);

pub struct Dashboard {
    pub url: String,
    shared: Arc<Shared>,
}

struct Shared {
    live: Mutex<Live>,
    targets: Vec<Target>,
    dir: PathBuf,
    port: u16,
    /// Held while reading files, so that impatient clicks don't start many reads at once.
    reading: Mutex<()>,
}

impl Dashboard {
    /// Starts serving in the background, until the process exits. `dir` is where earlier runs, and
    /// this one, write their files. Call before the first probe.
    pub fn start(targets: &[Target], dir: PathBuf) -> Result<Self> {
        // Another pinger may be using the port. Never listens on the network, only on this computer.
        let server = Server::http(("127.0.0.1", PORT))
            .or_else(|_| Server::http(("127.0.0.1", 0)))
            .map_err(|e| anyhow!("{e}"))?;
        let port = server.server_addr().to_ip().map_or(PORT, |addr| addr.port());
        let live = Mutex::new(Live::new(targets));
        let shared = Arc::new(Shared { live, targets: targets.to_vec(), dir, port, reading: Mutex::new(()) });

        // Reading a day of samples can take a moment, which must not delay the monitoring.
        let (past, started) = (shared.clone(), Local::now());
        std::thread::Builder::new().name("history".into()).spawn(move || {
            // Without earlier files, the history starts now.
            if let Ok(history) = live::load_past(&past.dir, &past.targets, started) {
                lock(&past.live).add_past(history);
            }
        })?;

        let serving = shared.clone();
        std::thread::Builder::new().name("dashboard".into()).spawn(move || {
            for request in server.incoming_requests() {
                serve(&serving, request);
            }
        })?;
        Ok(Self { url: format!("http://127.0.0.1:{port}"), shared })
    }

    pub fn update(&self, sample: &Sample, events: &[Event]) {
        lock(&self.shared.live).update(sample, events);
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

type Reply = Response<Cursor<Vec<u8>>>;

fn serve(shared: &Arc<Shared>, request: Request) {
    // Other websites could point their own name at this computer to read the data.
    let host = request.headers().iter().find(|h| h.field.equiv("Host")).map(|h| h.value.as_str());
    let own = [format!("127.0.0.1:{}", shared.port), format!("localhost:{}", shared.port)];
    let reply = if !own.iter().any(|own| host == Some(own)) {
        text(403, "unknown host")
    } else if *request.method() != Method::Get {
        text(405, "method not allowed")
    } else {
        match request.url() {
            "/" => ok("text/html; charset=utf-8", PAGE.to_owned()),
            "/targets" => json(&lock(&shared.live).states),
            "/history" => json(&lock(&shared.live).history),
            url => match url.strip_prefix("/history?").map(parse_period) {
                Some(Some((from, until))) => {
                    // Reading many days takes seconds, during which the page needs other answers.
                    let shared = shared.clone();
                    std::thread::spawn(move || {
                        let _reading = lock(&shared.reading);
                        let history = live::load_history(&shared.dir, &shared.targets, from, until);
                        let _ = request.respond(history.map_or_else(|e| text(404, &format!("{e:#}")), |h| json(&h)));
                    });
                    return;
                }
                Some(None) => text(400, "invalid period"),
                None => text(404, "not found"),
            },
        }
    };
    // The browser may be gone already.
    let _ = request.respond(reply);
}

/// `from=...&to=...`, in Unix milliseconds.
fn parse_period(query: &str) -> Option<(DateTime<Local>, DateTime<Local>)> {
    let (from, to) = query.strip_prefix("from=")?.split_once("&to=")?;
    let time = |ms: &str| Some(DateTime::from_timestamp_millis(ms.parse().ok()?)?.with_timezone(&Local));
    let (from, to) = (time(from)?, time(to)?);
    (from < to && to - from <= MAX_PERIOD).then_some((from, to))
}

fn json(data: &impl Serialize) -> Reply {
    ok("application/json", serde_json::to_string(data).expect("plain data"))
}

fn ok(content_type: &str, body: String) -> Reply {
    Response::from_string(body)
        .with_header(format!("Content-Type: {content_type}").parse::<Header>().expect("valid header"))
        .with_header("Cache-Control: no-store".parse::<Header>().expect("valid header"))
}

fn text(status: u16, message: &str) -> Reply {
    Response::from_string(message).with_status_code(status)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_periods() {
        let (from, to) = parse_period("from=1000&to=61000").unwrap();
        assert_eq!((to - from).num_seconds(), 60);
        let month = TimeDelta::days(32).num_milliseconds();
        for bad in ["", "from=1", "from=2&to=1", "from=1&to=1", "from=x&to=2", &format!("from=0&to={month}")] {
            assert!(parse_period(bad).is_none(), "{bad}");
        }
        assert!(parse_period(&format!("from=0&to={}", i64::MAX)).is_none());
    }
}
