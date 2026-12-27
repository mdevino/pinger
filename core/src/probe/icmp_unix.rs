//! ICMP on Linux/macOS through a datagram ("ping") socket, falling back to a
//! raw socket when running as root or with CAP_NET_RAW.

use std::io::ErrorKind;
use std::net::{Ipv4Addr, SocketAddr, UdpSocket};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use socket2::{Domain, Protocol, Socket, Type};

use super::Prober;
use crate::icmp;
use crate::sample::Outcome;

pub struct IcmpProber {
    // A UdpSocket is only a convenient safe wrapper for send_to/recv_from on the ICMP socket.
    pub(super) socket: UdpSocket,
    pub(super) dest: SocketAddr,
    pub(super) id: u16,
    /// Linux datagram sockets rewrite the identifier and filter replies
    /// themselves; everywhere else we must match it.
    pub(super) check_id: bool,
    buf: Box<[u8; 2048]>,
}

impl IcmpProber {
    pub fn new(ip: Ipv4Addr) -> Result<Self> {
        let (socket, raw) = match Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::ICMPV4)) {
            Ok(socket) => (socket, false),
            Err(dgram_err) => match Socket::new(Domain::IPV4, Type::RAW, Some(Protocol::ICMPV4)) {
                Ok(socket) => (socket, true),
                Err(_) => {
                    return Err(dgram_err).context(
                        "the OS does not allow this user to send ICMP. On Linux, allow unprivileged ping with \
                         `sudo sysctl -w net.ipv4.ping_group_range=\"0 2147483647\"`, or run as root, \
                         or use tcp://HOST:PORT targets",
                    );
                }
            },
        };
        Ok(Self {
            socket: socket.into(),
            dest: SocketAddr::new(ip.into(), 0),
            id: (std::process::id() as u16) ^ (u32::from(ip) as u16),
            check_id: raw || !cfg!(target_os = "linux"),
            buf: Box::new([0; 2048]),
        })
    }
}

impl Prober for IcmpProber {
    fn probe(&mut self, seq: u16, timeout: Duration) -> Outcome {
        let packet = icmp::echo_request(self.id, seq, icmp::PAYLOAD);
        let start = Instant::now();
        let deadline = start + timeout;
        if let Err(e) = self.socket.send_to(&packet, self.dest) {
            return Outcome::Error(e.to_string());
        }
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Outcome::Timeout;
            }
            if let Err(e) = self.socket.set_read_timeout(Some(remaining)) {
                return Outcome::Error(e.to_string());
            }
            match self.socket.recv_from(&mut self.buf[..]) {
                Ok((len, from)) => {
                    let rtt = start.elapsed();
                    if from.ip() != self.dest.ip() {
                        continue;
                    }
                    // Late replies to earlier probes have a different seq and are skipped.
                    match icmp::parse_echo_reply(&self.buf[..len]) {
                        Some(reply) if reply.seq == seq && (!self.check_id || reply.id == self.id) => {
                            return Outcome::Reply { rtt };
                        }
                        _ => continue,
                    }
                }
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => return Outcome::Timeout,
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(e) => return Outcome::Error(e.to_string()),
            }
        }
    }
}
