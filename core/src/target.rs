use std::fmt;
use std::net::{IpAddr, SocketAddr, ToSocketAddrs};
use std::str::FromStr;

use anyhow::{Context, Result, anyhow};
use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ProbeKind {
    /// ICMP echo (what `ping` does).
    Icmp,
    /// Time to complete a TCP handshake. Needs no privileges and is useful when
    /// ICMP is filtered or deprioritised.
    Tcp,
}

impl fmt::Display for ProbeKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.pad(match self {
            ProbeKind::Icmp => "icmp",
            ProbeKind::Tcp => "tcp",
        })
    }
}

/// A target as given on the command line: `[NAME=]HOST`, `[NAME=]icmp://HOST`
/// or `[NAME=]tcp://HOST:PORT`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TargetSpec {
    pub name: String,
    pub host: String,
    pub kind: ProbeKind,
    pub port: Option<u16>,
}

impl FromStr for TargetSpec {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, String> {
        let s = s.trim();
        let (name, rest) = match s.split_once('=') {
            Some((name, rest)) => (Some(name.trim()), rest.trim()),
            None => (None, s),
        };

        let (kind, host, port) = if let Some(rest) = rest.strip_prefix("tcp://") {
            let (host, port) = rest
                .rsplit_once(':')
                .ok_or_else(|| format!("'{rest}': TCP targets need a port, e.g. tcp://1.1.1.1:443"))?;
            let port =
                port.parse::<u16>().ok().filter(|p| *p != 0).ok_or_else(|| format!("'{port}' is not a valid port"))?;
            let host = host.strip_prefix('[').and_then(|h| h.strip_suffix(']')).unwrap_or(host);
            (ProbeKind::Tcp, host, Some(port))
        } else if let Some(rest) = rest.strip_prefix("icmp://") {
            (ProbeKind::Icmp, rest, None)
        } else if rest.contains("://") {
            return Err(format!("'{rest}': unsupported scheme (use a plain host, icmp:// or tcp://)"));
        } else {
            (ProbeKind::Icmp, rest, None)
        };

        if host.is_empty() {
            return Err(format!("'{s}': missing host"));
        }
        if host.contains(char::is_whitespace) {
            return Err(format!("'{host}': host must not contain spaces"));
        }
        let name = match name {
            Some("") => return Err(format!("'{s}': empty name before '='")),
            Some(name) => name.to_owned(),
            None => host.to_owned(),
        };
        Ok(TargetSpec { name, host: host.to_owned(), kind, port })
    }
}

impl TargetSpec {
    /// The part after `NAME=`, in the form `from_str` accepts.
    pub fn address(&self) -> String {
        match self.port {
            Some(port) if self.host.contains(':') => format!("tcp://[{}]:{port}", self.host),
            Some(port) => format!("tcp://{}:{port}", self.host),
            None => self.host.clone(),
        }
    }

    /// Resolves the host once. Monitoring an IP keeps DNS problems from being
    /// mixed into the latency data.
    pub fn resolve(&self) -> Result<Target> {
        let addr = match self.host.parse::<IpAddr>() {
            Ok(ip) => ip,
            Err(_) => {
                let addrs: Vec<IpAddr> = (self.host.as_str(), self.port.unwrap_or(0))
                    .to_socket_addrs()
                    .with_context(|| format!("could not resolve '{}'", self.host))?
                    .map(|a| a.ip())
                    .collect();
                // ICMP supports IPv4 only for now, so prefer IPv4 everywhere.
                addrs
                    .iter()
                    .find(|a| a.is_ipv4())
                    .or(addrs.first())
                    .copied()
                    .ok_or_else(|| anyhow!("'{}' resolved to no addresses", self.host))?
            }
        };
        Ok(Target { name: self.name.clone(), host: self.host.clone(), kind: self.kind, addr, port: self.port })
    }
}

/// A resolved target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub name: String,
    pub host: String,
    pub kind: ProbeKind,
    pub addr: IpAddr,
    pub port: Option<u16>,
}

impl Target {
    pub fn socket_addr(&self) -> SocketAddr {
        SocketAddr::new(self.addr, self.port.unwrap_or(0))
    }

    /// The address as shown to people and stored in the CSV: `1.1.1.1`, `1.1.1.1:443`, `[::1]:443`.
    pub fn endpoint(&self) -> String {
        match self.port {
            Some(_) => self.socket_addr().to_string(),
            None => self.addr.to_string(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(s: &str) -> TargetSpec {
        s.parse().unwrap()
    }

    #[test]
    fn plain_host_is_icmp_named_after_host() {
        assert_eq!(
            spec("1.1.1.1"),
            TargetSpec { name: "1.1.1.1".into(), host: "1.1.1.1".into(), kind: ProbeKind::Icmp, port: None }
        );
    }

    #[test]
    fn named_targets() {
        assert_eq!(spec("gateway=192.168.0.1").name, "gateway");
        assert_eq!(spec("gateway=icmp://192.168.0.1").host, "192.168.0.1");
        let tcp = spec("cloudflare=tcp://1.1.1.1:443");
        assert_eq!(
            (tcp.name.as_str(), tcp.host.as_str(), tcp.kind, tcp.port),
            ("cloudflare", "1.1.1.1", ProbeKind::Tcp, Some(443))
        );
    }

    #[test]
    fn tcp_ipv6_brackets() {
        let tcp = spec("tcp://[2606:4700::1111]:443");
        assert_eq!(tcp.host, "2606:4700::1111");
        assert_eq!(tcp.port, Some(443));
    }

    #[test]
    fn rejects_bad_specs() {
        for bad in
            ["", "=1.1.1.1", "x=", "tcp://1.1.1.1", "tcp://1.1.1.1:0", "tcp://1.1.1.1:http", "udp://1.1.1.1", "a b"]
        {
            assert!(bad.parse::<TargetSpec>().is_err(), "{bad:?} should be rejected");
        }
    }

    #[test]
    fn resolves_ip_literals_without_dns() {
        let target = spec("tcp://[::1]:443").resolve().unwrap();
        assert_eq!(target.endpoint(), "[::1]:443");
        assert_eq!(spec("127.0.0.1").resolve().unwrap().endpoint(), "127.0.0.1");
    }
}
