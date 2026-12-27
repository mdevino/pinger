//! ICMP on Windows through the IP Helper API (`IcmpSendEcho`), which needs no
//! administrator rights, unlike raw sockets.

use std::io;
use std::mem::size_of;
use std::net::Ipv4Addr;
use std::ptr;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use windows_sys::Win32::Foundation::{GetLastError, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::NetworkManagement::IpHelper::{
    ICMP_ECHO_REPLY, IP_BAD_DESTINATION, IP_DEST_HOST_UNREACHABLE, IP_DEST_NET_UNREACHABLE, IP_DEST_PORT_UNREACHABLE,
    IP_DEST_PROT_UNREACHABLE, IP_GENERAL_FAILURE, IP_HW_ERROR, IP_NO_RESOURCES, IP_PACKET_TOO_BIG, IP_REQ_TIMED_OUT,
    IP_SUCCESS, IP_TTL_EXPIRED_REASSEM, IP_TTL_EXPIRED_TRANSIT, IcmpCloseHandle, IcmpCreateFile, IcmpSendEcho,
};

use super::Prober;
use crate::icmp::PAYLOAD;
use crate::sample::Outcome;

pub struct IcmpProber {
    handle: HANDLE,
    /// IPv4 address in network byte order, as `IcmpSendEcho` expects.
    dest: u32,
    /// Reply buffer; u64 elements keep it aligned for `ICMP_ECHO_REPLY`.
    reply: Vec<u64>,
}

// SAFETY: the ICMP handle is a plain kernel handle usable from any thread, and
// `probe` takes `&mut self`, so it is never used by two threads at once.
unsafe impl Send for IcmpProber {}

impl IcmpProber {
    pub fn new(ip: Ipv4Addr) -> Result<Self> {
        // SAFETY: no preconditions; the result is checked below.
        let handle = unsafe { IcmpCreateFile() };
        if handle == INVALID_HANDLE_VALUE || handle.is_null() {
            return Err(io::Error::last_os_error()).context("IcmpCreateFile failed");
        }
        // One reply, its echoed data, and room for an ICMP error message (per the docs: +8).
        let bytes = size_of::<ICMP_ECHO_REPLY>() + PAYLOAD.len() + 8 + 64;
        Ok(Self { handle, dest: u32::from_ne_bytes(ip.octets()), reply: vec![0; bytes.div_ceil(8)] })
    }
}

impl Prober for IcmpProber {
    // IcmpSendEcho is synchronous and matches replies itself, so `seq` is unused.
    fn probe(&mut self, _seq: u16, timeout: Duration) -> Outcome {
        let timeout_ms = u32::try_from(timeout.as_millis()).unwrap_or(u32::MAX).max(1);
        let reply_size = (self.reply.len() * 8) as u32;
        let start = Instant::now();
        // SAFETY: the handle is open, the request buffer is valid for PAYLOAD.len()
        // bytes and the reply buffer for reply_size bytes.
        let count = unsafe {
            IcmpSendEcho(
                self.handle,
                self.dest,
                PAYLOAD.as_ptr().cast(),
                PAYLOAD.len() as u16,
                ptr::null(),
                self.reply.as_mut_ptr().cast(),
                reply_size,
                timeout_ms,
            )
        };
        let rtt = start.elapsed();
        if count == 0 {
            // SAFETY: no preconditions.
            return status_outcome(unsafe { GetLastError() }, rtt);
        }
        // SAFETY: on success the buffer starts with an ICMP_ECHO_REPLY, and it is suitably aligned.
        let reply = unsafe { &*self.reply.as_ptr().cast::<ICMP_ECHO_REPLY>() };
        status_outcome(reply.Status, rtt)
    }
}

impl Drop for IcmpProber {
    fn drop(&mut self) {
        // SAFETY: the handle came from IcmpCreateFile and is closed only once.
        unsafe { IcmpCloseHandle(self.handle) };
    }
}

fn status_outcome(status: u32, rtt: Duration) -> Outcome {
    let message = match status {
        IP_SUCCESS => return Outcome::Reply { rtt },
        IP_REQ_TIMED_OUT => return Outcome::Timeout,
        IP_DEST_NET_UNREACHABLE => "destination network unreachable",
        IP_DEST_HOST_UNREACHABLE => "destination host unreachable",
        IP_DEST_PROT_UNREACHABLE => "destination protocol unreachable",
        IP_DEST_PORT_UNREACHABLE => "destination port unreachable",
        IP_TTL_EXPIRED_TRANSIT => "TTL expired in transit",
        IP_TTL_EXPIRED_REASSEM => "TTL expired during reassembly",
        IP_BAD_DESTINATION => "bad destination",
        IP_PACKET_TOO_BIG => "packet too big",
        IP_NO_RESOURCES => "insufficient IP resources",
        IP_HW_ERROR => "hardware error",
        IP_GENERAL_FAILURE => "general failure",
        // Plain Win32 errors such as ERROR_NETWORK_UNREACHABLE.
        other => return Outcome::Error(io::Error::from_raw_os_error(other as i32).to_string()),
    };
    Outcome::Error(message.to_owned())
}
