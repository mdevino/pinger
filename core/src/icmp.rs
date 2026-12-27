//! ICMPv4 echo packet encoding and decoding (RFC 792).

pub const ECHO_REPLY: u8 = 0;
pub const ECHO_REQUEST: u8 = 8;
pub const HEADER_LEN: usize = 8;

/// Payload sent with every echo request (32 bytes, the same size Windows `ping` uses).
pub const PAYLOAD: &[u8; 32] = b"pinger latency probe 0123456789a";

/// Internet checksum (RFC 1071).
pub fn checksum(data: &[u8]) -> u16 {
    let mut sum: u32 = 0;
    let (words, rest) = data.as_chunks::<2>();
    for word in words {
        sum += u32::from(u16::from_be_bytes(*word));
    }
    if let [last] = rest {
        sum += u32::from(*last) << 8;
    }
    while sum >> 16 != 0 {
        sum = (sum & 0xffff) + (sum >> 16);
    }
    !(sum as u16)
}

/// Builds an echo request packet (ICMP header + payload, no IP header).
pub fn echo_request(id: u16, seq: u16, payload: &[u8]) -> Vec<u8> {
    let mut packet = Vec::with_capacity(HEADER_LEN + payload.len());
    packet.extend_from_slice(&[ECHO_REQUEST, 0, 0, 0]);
    packet.extend_from_slice(&id.to_be_bytes());
    packet.extend_from_slice(&seq.to_be_bytes());
    packet.extend_from_slice(payload);
    let sum = checksum(&packet);
    packet[2..4].copy_from_slice(&sum.to_be_bytes());
    packet
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EchoReply {
    pub id: u16,
    pub seq: u16,
}

/// Parses an echo reply. `buf` may start with an IPv4 header (raw sockets and
/// macOS datagram sockets include it) or directly with the ICMP header (Linux
/// datagram sockets). Returns `None` for anything that isn't an echo reply.
pub fn parse_echo_reply(buf: &[u8]) -> Option<EchoReply> {
    let icmp = strip_ipv4_header(buf)?;
    if icmp.len() < HEADER_LEN || icmp[0] != ECHO_REPLY || icmp[1] != 0 {
        return None;
    }
    Some(EchoReply { id: u16::from_be_bytes([icmp[4], icmp[5]]), seq: u16::from_be_bytes([icmp[6], icmp[7]]) })
}

fn strip_ipv4_header(buf: &[u8]) -> Option<&[u8]> {
    match buf.first() {
        // Version nibble 4: an IPv4 header. No ICMP type starts with 0x4_.
        Some(first) if first >> 4 == 4 => {
            let header_len = usize::from(first & 0x0f) * 4;
            if header_len < 20 {
                return None;
            }
            buf.get(header_len..)
        }
        Some(_) => Some(buf),
        None => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checksum_matches_rfc1071_example() {
        assert_eq!(checksum(&[0x00, 0x01, 0xf2, 0x03, 0xf4, 0xf5, 0xf6, 0xf7]), !0xddf2);
    }

    #[test]
    fn checksum_handles_odd_length() {
        assert_eq!(checksum(&[0x12]), !0x1200);
    }

    #[test]
    fn request_has_valid_checksum_and_fields() {
        let packet = echo_request(0x1234, 0xabcd, PAYLOAD);
        assert_eq!(packet.len(), HEADER_LEN + PAYLOAD.len());
        assert_eq!(packet[0], ECHO_REQUEST);
        assert_eq!(&packet[4..8], &[0x12, 0x34, 0xab, 0xcd]);
        assert_eq!(checksum(&packet), 0, "a packet including its checksum sums to zero");
    }

    #[test]
    fn parses_reply_without_ip_header() {
        let mut packet = echo_request(7, 42, PAYLOAD);
        packet[0] = ECHO_REPLY;
        assert_eq!(parse_echo_reply(&packet), Some(EchoReply { id: 7, seq: 42 }));
    }

    #[test]
    fn parses_reply_with_ip_header() {
        let mut packet = vec![0x45; 1];
        packet.extend_from_slice(&[0; 19]);
        let mut icmp = echo_request(7, 42, PAYLOAD);
        icmp[0] = ECHO_REPLY;
        packet.extend_from_slice(&icmp);
        assert_eq!(parse_echo_reply(&packet), Some(EchoReply { id: 7, seq: 42 }));
    }

    #[test]
    fn ignores_non_replies_and_garbage() {
        assert_eq!(parse_echo_reply(&echo_request(1, 1, PAYLOAD)), None);
        assert_eq!(parse_echo_reply(&[]), None);
        assert_eq!(parse_echo_reply(&[0, 0, 0]), None);
        assert_eq!(parse_echo_reply(&[0x41, 0, 0, 0]), None);
    }
}
