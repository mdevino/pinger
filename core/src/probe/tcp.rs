use std::io::ErrorKind;
use std::net::{SocketAddr, TcpStream};
use std::time::{Duration, Instant};

use super::Prober;
use crate::sample::Outcome;

/// Measures how long a TCP handshake takes.
pub struct TcpProber {
    addr: SocketAddr,
}

impl TcpProber {
    pub fn new(addr: SocketAddr) -> Self {
        Self { addr }
    }
}

impl Prober for TcpProber {
    fn probe(&mut self, _seq: u16, timeout: Duration) -> Outcome {
        let start = Instant::now();
        match TcpStream::connect_timeout(&self.addr, timeout) {
            Ok(stream) => {
                let rtt = start.elapsed();
                drop(stream);
                Outcome::Reply { rtt }
            }
            Err(e) if matches!(e.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock) => Outcome::Timeout,
            // A refusal is reported as an error rather than a reply: Windows
            // retries refused connections, so its timing would be misleading.
            Err(e) => Outcome::Error(e.to_string()),
        }
    }
}
