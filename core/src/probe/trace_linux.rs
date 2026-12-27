//! Finding the routers on a route on Linux. When a router drops a ping that has
//! used up its hops, it says so with an ICMP error; with `IP_RECVERR` the
//! kernel queues those on the socket, so this works on unprivileged ping
//! sockets as well as raw ones.

use std::io;
use std::mem::{size_of, zeroed};
use std::net::Ipv4Addr;
use std::os::fd::{AsRawFd, RawFd};
use std::ptr;
use std::time::{Duration, Instant};

use super::icmp_unix::IcmpProber;
use crate::icmp;

const TIME_EXCEEDED: u8 = 11;
const TTL_EXPIRED_IN_TRANSIT: u8 = 0;

/// Finds the router `ttl` hops away on the route to `dest`. `None` if it stays
/// silent or `dest` itself is that close.
pub(crate) fn trace_hop(dest: Ipv4Addr, ttl: u8, timeout: Duration) -> Option<Ipv4Addr> {
    let prober = IcmpProber::new(dest).ok()?;
    let fd = prober.socket.as_raw_fd();
    prober.socket.set_ttl(ttl.into()).ok()?;
    enable_error_queue(fd).ok()?;

    // Raw sockets also see the traffic of other traces; the hop number as `seq` tells them apart.
    let seq = u16::from(ttl);
    let is_ours = |id: u16, reply_seq: u16| reply_seq == seq && (!prober.check_id || id == prober.id);
    let deadline = Instant::now() + timeout;
    prober.socket.send_to(&icmp::echo_request(prober.id, seq, icmp::PAYLOAD), prober.dest).ok()?;

    let mut buf = [0; 2048];
    loop {
        let ready = wait(fd, deadline)?;
        if ready & libc::POLLERR != 0 {
            match read_error(fd, &mut buf) {
                Ok(Some((router, id, seq))) if is_ours(id, seq) => return Some(router),
                Ok(_) => {}
                // An error without a queued message: clear it, or poll would report it forever.
                Err(_) => drop(prober.socket.take_error()),
            }
        } else if let Ok(len) = prober.socket.recv(&mut buf)
            && icmp::parse_echo_reply(&buf[..len]).is_some_and(|reply| is_ours(reply.id, reply.seq))
        {
            return None; // The destination answered.
        }
    }
}

fn enable_error_queue(fd: RawFd) -> io::Result<()> {
    let on: libc::c_int = 1;
    // SAFETY: the value pointer and length describe `on`.
    let result = unsafe {
        libc::setsockopt(
            fd,
            libc::IPPROTO_IP,
            libc::IP_RECVERR,
            ptr::from_ref(&on).cast(),
            size_of::<libc::c_int>() as libc::socklen_t,
        )
    };
    if result == 0 { Ok(()) } else { Err(io::Error::last_os_error()) }
}

/// Waits for data or an error and returns the poll events, or `None` at the deadline.
fn wait(fd: RawFd, deadline: Instant) -> Option<libc::c_short> {
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return None;
        }
        let mut poll = libc::pollfd { fd, events: libc::POLLIN, revents: 0 };
        // Rounded up, so that the last millisecond doesn't become a busy loop.
        let timeout_ms = libc::c_int::try_from(remaining.as_millis() + 1).unwrap_or(libc::c_int::MAX);
        // SAFETY: the pointer is to one valid pollfd.
        match unsafe { libc::poll(&mut poll, 1, timeout_ms) } {
            0 => return None,
            1 => return Some(poll.revents),
            _ if io::Error::last_os_error().kind() == io::ErrorKind::Interrupted => {}
            _ => return None,
        }
    }
}

/// Takes one message off the error queue without blocking. For a ping that ran
/// out of hops, returns the router that reported it and the ping's id and seq.
fn read_error(fd: RawFd, buf: &mut [u8]) -> io::Result<Option<(Ipv4Addr, u16, u16)>> {
    let mut iov = libc::iovec { iov_base: buf.as_mut_ptr().cast(), iov_len: buf.len() };
    // u64 elements keep it aligned for cmsghdr.
    let mut control = [0u64; 64];
    // SAFETY: all-zero is a valid msghdr.
    let mut msg: libc::msghdr = unsafe { zeroed() };
    msg.msg_iov = &mut iov;
    msg.msg_iovlen = 1;
    msg.msg_control = control.as_mut_ptr().cast();
    msg.msg_controllen = size_of_val(&control) as _;
    // SAFETY: msg points to buffers that outlive the call, with their correct sizes.
    let len = unsafe { libc::recvmsg(fd, &mut msg, libc::MSG_ERRQUEUE | libc::MSG_DONTWAIT) };
    let Ok(len) = usize::try_from(len) else { return Err(io::Error::last_os_error()) };

    // The message is the ping that caused the error, from its ICMP header on.
    let ping = &buf[..len];
    if ping.len() < icmp::HEADER_LEN || ping[0] != icmp::ECHO_REQUEST {
        return Ok(None);
    }
    let (id, seq) = (u16::from_be_bytes([ping[4], ping[5]]), u16::from_be_bytes([ping[6], ping[7]]));
    Ok(expired_at(&msg).map(|router| (router, id, seq)))
}

/// The router that reported an expired ping, from the control data of a
/// message that `recvmsg` filled in.
fn expired_at(msg: &libc::msghdr) -> Option<Ipv4Addr> {
    /// What the kernel puts in an `IP_RECVERR` control message.
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct ErrorData {
        error: libc::sock_extended_err,
        offender: libc::sockaddr_in,
    }

    // SAFETY: the kernel filled in the control data and its length, the CMSG
    // functions stay within it, and the length is checked before reading.
    unsafe {
        let mut header = libc::CMSG_FIRSTHDR(msg);
        while let Some(cmsg) = header.as_ref() {
            if cmsg.cmsg_level == libc::IPPROTO_IP
                && cmsg.cmsg_type == libc::IP_RECVERR
                && cmsg.cmsg_len >= libc::CMSG_LEN(size_of::<ErrorData>() as u32) as _
            {
                let ErrorData { error, offender } = libc::CMSG_DATA(cmsg).cast::<ErrorData>().read_unaligned();
                let expired = error.ee_origin == libc::SO_EE_ORIGIN_ICMP
                    && error.ee_type == TIME_EXCEEDED
                    && error.ee_code == TTL_EXPIRED_IN_TRANSIT
                    && i32::from(offender.sin_family) == libc::AF_INET;
                return expired.then(|| Ipv4Addr::from(offender.sin_addr.s_addr.to_ne_bytes()));
            }
            header = libc::CMSG_NXTHDR(msg, cmsg);
        }
    }
    None
}
