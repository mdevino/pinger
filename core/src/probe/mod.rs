//! Probers send one probe at a time and wait for its answer.

use std::net::IpAddr;
use std::time::Duration;

use anyhow::{Result, bail};

use crate::sample::Outcome;
use crate::target::{ProbeKind, Target};

#[cfg(unix)]
mod icmp_unix;
#[cfg(windows)]
mod icmp_windows;
mod tcp;
#[cfg(target_os = "linux")]
mod trace_linux;

#[cfg(windows)]
pub(crate) use icmp_windows::trace_hop;
#[cfg(target_os = "linux")]
pub(crate) use trace_linux::trace_hop;

pub trait Prober: Send {
    /// Sends one probe and waits up to `timeout` for the answer.
    fn probe(&mut self, seq: u16, timeout: Duration) -> Outcome;
}

/// Creates the prober for a target. Fails early, before monitoring starts, if
/// the OS doesn't let us send ICMP.
pub fn create(target: &Target) -> Result<Box<dyn Prober>> {
    match target.kind {
        ProbeKind::Tcp => Ok(Box::new(tcp::TcpProber::new(target.socket_addr()))),
        ProbeKind::Icmp => match target.addr {
            IpAddr::V4(ip) => icmp(ip),
            IpAddr::V6(ip) => bail!("ICMP to IPv6 addresses is not supported yet; use tcp://[{ip}]:443 instead"),
        },
    }
}

#[cfg(unix)]
pub(crate) fn icmp(ip: std::net::Ipv4Addr) -> Result<Box<dyn Prober>> {
    Ok(Box::new(icmp_unix::IcmpProber::new(ip)?))
}

#[cfg(windows)]
pub(crate) fn icmp(ip: std::net::Ipv4Addr) -> Result<Box<dyn Prober>> {
    Ok(Box::new(icmp_windows::IcmpProber::new(ip)?))
}

#[cfg(not(any(unix, windows)))]
pub(crate) fn icmp(_ip: std::net::Ipv4Addr) -> Result<Box<dyn Prober>> {
    bail!("ICMP is not supported on this platform; use tcp:// targets")
}

#[cfg(not(any(windows, target_os = "linux")))]
pub(crate) fn trace_hop(_dest: std::net::Ipv4Addr, _ttl: u8, _timeout: Duration) -> Option<std::net::Ipv4Addr> {
    None
}
