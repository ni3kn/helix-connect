//! SOCKS5 (RFC 1928) for dynamic forwards: only "no authentication" and CONNECT. Pure
//! parsing and reply encoding; the forward drives them over the client's connection.

use std::net::{Ipv4Addr, Ipv6Addr};

use crate::SshError;

pub const VERSION: u8 = 5;
/// Method "no authentication required", the only one offered.
pub const NO_AUTH: u8 = 0x00;
/// Method reply when the client offers nothing acceptable.
pub const NO_ACCEPTABLE_METHOD: u8 = 0xFF;

pub const CMD_CONNECT: u8 = 0x01;
pub const ATYP_IPV4: u8 = 0x01;
pub const ATYP_DOMAIN: u8 = 0x03;
pub const ATYP_IPV6: u8 = 0x04;

pub const SUCCEEDED: u8 = 0x00;
pub const GENERAL_FAILURE: u8 = 0x01;
pub const CONNECTION_REFUSED: u8 = 0x05;
pub const COMMAND_NOT_SUPPORTED: u8 = 0x07;
pub const ADDRESS_TYPE_NOT_SUPPORTED: u8 = 0x08;

/// The client's greeting: whether it offers "no authentication".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Greeting {
    pub no_auth: bool,
}

/// Where a CONNECT goes. Domains are resolved by the SSH host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Address {
    V4(Ipv4Addr),
    V6(Ipv6Addr),
    Domain(String),
}

impl Address {
    /// The host for `open_tunnel` (IPv6 without brackets).
    pub fn host(&self) -> String {
        match self {
            Self::V4(ip) => ip.to_string(),
            Self::V6(ip) => ip.to_string(),
            Self::Domain(name) => name.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Connect {
    pub address: Address,
    pub port: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum SocksError {
    #[error("not a SOCKS5 client")]
    BadVersion,
    #[error("unsupported SOCKS command {0:#04x}")]
    CommandNotSupported(u8),
    #[error("unsupported SOCKS address type {0:#04x}")]
    AddressTypeNotSupported(u8),
    #[error("invalid SOCKS domain name")]
    BadDomain,
}

impl SocksError {
    /// The reply code to send before closing; `None`: close without a reply.
    pub fn reply_code(self) -> Option<u8> {
        match self {
            Self::BadVersion => None,
            Self::CommandNotSupported(_) => Some(COMMAND_NOT_SUPPORTED),
            Self::AddressTypeNotSupported(_) => Some(ADDRESS_TYPE_NOT_SUPPORTED),
            Self::BadDomain => Some(GENERAL_FAILURE),
        }
    }
}

/// Parses the greeting (`VER NMETHODS METHODS…`) at the start of `buf`. `Ok(None)`: more
/// bytes are needed. On success, also the number of bytes it took.
pub fn parse_greeting(buf: &[u8]) -> Result<Option<(Greeting, usize)>, SocksError> {
    let [version, count, rest @ ..] = buf else {
        if buf.first().is_some_and(|v| *v != VERSION) {
            return Err(SocksError::BadVersion);
        }
        return Ok(None);
    };
    if *version != VERSION {
        return Err(SocksError::BadVersion);
    }
    let Some(methods) = rest.get(..usize::from(*count)) else {
        return Ok(None);
    };
    let greeting = Greeting {
        no_auth: methods.contains(&NO_AUTH),
    };
    Ok(Some((greeting, 2 + methods.len())))
}

/// The answer to the greeting: `05 00`, or `05 FF` when "no authentication" is not offered.
pub fn method_reply(greeting: Greeting) -> [u8; 2] {
    if greeting.no_auth {
        [VERSION, NO_AUTH]
    } else {
        [VERSION, NO_ACCEPTABLE_METHOD]
    }
}

/// Parses a request (`VER CMD RSV ATYP DST.ADDR DST.PORT`) at the start of `buf`.
/// `Ok(None)`: more bytes are needed. An unsupported command or address type is an error
/// as soon as its byte is in.
pub fn parse_request(buf: &[u8]) -> Result<Option<(Connect, usize)>, SocksError> {
    if buf.first().is_some_and(|v| *v != VERSION) {
        return Err(SocksError::BadVersion);
    }
    match buf.get(1) {
        None => return Ok(None),
        Some(&CMD_CONNECT) => {}
        Some(&command) => return Err(SocksError::CommandNotSupported(command)),
    }
    // buf[2] is reserved.
    let Some(&atyp) = buf.get(3) else {
        return Ok(None);
    };
    let rest = &buf[4..];
    let (address, len) = match atyp {
        ATYP_IPV4 => match rest.get(..4) {
            Some(b) => (Address::V4(Ipv4Addr::new(b[0], b[1], b[2], b[3])), 4),
            None => return Ok(None),
        },
        ATYP_IPV6 => match rest.get(..16) {
            Some(b) => {
                let octets: [u8; 16] = b.try_into().expect("16 bytes");
                (Address::V6(Ipv6Addr::from(octets)), 16)
            }
            None => return Ok(None),
        },
        ATYP_DOMAIN => {
            let Some(&n) = rest.first() else {
                return Ok(None);
            };
            let Some(name) = rest.get(1..1 + usize::from(n)) else {
                return Ok(None);
            };
            let name = std::str::from_utf8(name).map_err(|_| SocksError::BadDomain)?;
            if name.is_empty() {
                return Err(SocksError::BadDomain);
            }
            (Address::Domain(name.to_string()), 1 + name.len())
        }
        other => return Err(SocksError::AddressTypeNotSupported(other)),
    };
    let Some(port) = rest.get(len..len + 2) else {
        return Ok(None);
    };
    let connect = Connect {
        address,
        port: u16::from_be_bytes([port[0], port[1]]),
    };
    Ok(Some((connect, 4 + len + 2)))
}

/// A reply to a request, with `BND.ADDR` `0.0.0.0:0`.
pub fn reply(code: u8) -> [u8; 10] {
    [VERSION, code, 0, ATYP_IPV4, 0, 0, 0, 0, 0, 0]
}

/// The reply code for a tunnel the SSH host could not open: a refused channel (connect
/// failed, administratively prohibited) is "connection refused", the rest a general
/// failure. OpenSSH reports an unknown host as connect failed too, and russh does not
/// pass its description on, so "host unreachable" is never sent.
pub fn failure_code(error: &SshError) -> u8 {
    use russh::ChannelOpenFailure::{AdministrativelyProhibited, ConnectFailed};
    match error {
        SshError::Protocol(russh::Error::ChannelOpenFailure(
            ConnectFailed | AdministrativelyProhibited,
        )) => CONNECTION_REFUSED,
        _ => GENERAL_FAILURE,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use russh::ChannelOpenFailure;

    #[test]
    fn greeting_needs_all_its_bytes() {
        assert_eq!(parse_greeting(&[]), Ok(None));
        assert_eq!(parse_greeting(&[5]), Ok(None));
        assert_eq!(parse_greeting(&[5, 2, 0]), Ok(None));
        assert_eq!(
            parse_greeting(&[5, 1, 0, 0xAA]),
            Ok(Some((Greeting { no_auth: true }, 3)))
        );
        assert_eq!(parse_greeting(&[4, 1, 0]), Err(SocksError::BadVersion));
    }

    #[test]
    fn only_no_authentication_is_accepted() {
        let offered = |methods: &[u8]| {
            let mut buf = vec![5, methods.len() as u8];
            buf.extend_from_slice(methods);
            parse_greeting(&buf).unwrap().unwrap().0
        };
        assert_eq!(method_reply(offered(&[0x02, 0x00])), [5, 0x00]);
        assert_eq!(method_reply(offered(&[0x00])), [5, 0x00]);
        // Username/password and GSSAPI only: refused.
        assert_eq!(method_reply(offered(&[0x02, 0x01])), [5, 0xFF]);
        assert_eq!(method_reply(offered(&[])), [5, 0xFF]);
    }

    #[test]
    fn connect_to_ipv4_domain_and_ipv6() {
        let v4 = [5, 1, 0, 1, 127, 0, 0, 1, 0x1F, 0x90, 0xEE];
        assert_eq!(
            parse_request(&v4),
            Ok(Some((
                Connect {
                    address: Address::V4(Ipv4Addr::LOCALHOST),
                    port: 8080
                },
                10
            )))
        );
        let mut domain = vec![5, 1, 0, 3, 7];
        domain.extend_from_slice(b"example");
        domain.extend_from_slice(&[0, 80]);
        let (connect, used) = parse_request(&domain).unwrap().unwrap();
        assert_eq!(used, domain.len());
        assert_eq!(connect.address, Address::Domain("example".into()));
        assert_eq!(
            (connect.address.host(), connect.port),
            ("example".into(), 80)
        );
        let mut v6 = vec![5, 1, 0, 4];
        v6.extend_from_slice(&Ipv6Addr::LOCALHOST.octets());
        v6.extend_from_slice(&[1, 0xBB]);
        let (connect, used) = parse_request(&v6).unwrap().unwrap();
        assert_eq!(used, 22);
        assert_eq!(connect.address, Address::V6(Ipv6Addr::LOCALHOST));
        assert_eq!((connect.address.host(), connect.port), ("::1".into(), 443));
    }

    #[test]
    fn bind_udp_and_unknown_address_types_are_refused() {
        let bind = parse_request(&[5, 2, 0, 1, 127, 0, 0, 1, 0, 80]).unwrap_err();
        assert_eq!(bind, SocksError::CommandNotSupported(2));
        assert_eq!(bind.reply_code(), Some(0x07));
        // Known as soon as the command byte is in.
        let udp = parse_request(&[5, 3]).unwrap_err();
        assert_eq!(udp.reply_code(), Some(0x07));
        let atyp = parse_request(&[5, 1, 0, 5, 1, 2]).unwrap_err();
        assert_eq!(atyp, SocksError::AddressTypeNotSupported(5));
        assert_eq!(atyp.reply_code(), Some(0x08));
        assert_eq!(parse_request(&[4, 1, 0, 1]), Err(SocksError::BadVersion));
        assert_eq!(SocksError::BadVersion.reply_code(), None);
        // An empty or non-UTF-8 domain is a general failure.
        let empty = parse_request(&[5, 1, 0, 3, 0, 0, 80]).unwrap_err();
        assert_eq!(empty.reply_code(), Some(0x01));
        assert_eq!(
            parse_request(&[5, 1, 0, 3, 1, 0xFF, 0, 80]),
            Err(SocksError::BadDomain)
        );
    }

    #[test]
    fn a_truncated_request_waits_for_more() {
        let mut domain = vec![5, 1, 0, 3, 4];
        domain.extend_from_slice(b"host");
        domain.extend_from_slice(&[0, 22]);
        let mut v6 = vec![5, 1, 0, 4];
        v6.extend_from_slice(&[0; 16]);
        v6.extend_from_slice(&[0, 22]);
        for full in [vec![5, 1, 0, 1, 10, 0, 0, 1, 0, 22], domain, v6] {
            for cut in 0..full.len() {
                assert_eq!(
                    parse_request(&full[..cut]),
                    Ok(None),
                    "{full:?} cut at {cut}"
                );
            }
            assert!(parse_request(&full).unwrap().is_some());
        }
    }

    #[test]
    fn replies_carry_the_code_and_an_empty_bound_address() {
        assert_eq!(reply(SUCCEEDED), [5, 0, 0, 1, 0, 0, 0, 0, 0, 0]);
        assert_eq!(reply(CONNECTION_REFUSED), [5, 5, 0, 1, 0, 0, 0, 0, 0, 0]);
    }

    #[test]
    fn refused_channels_are_connection_refused_the_rest_general_failure() {
        let open = |reason| SshError::Protocol(russh::Error::ChannelOpenFailure(reason));
        assert_eq!(failure_code(&open(ChannelOpenFailure::ConnectFailed)), 0x05);
        assert_eq!(
            failure_code(&open(ChannelOpenFailure::AdministrativelyProhibited)),
            0x05
        );
        assert_eq!(
            failure_code(&open(ChannelOpenFailure::ResourceShortage)),
            0x01
        );
        assert_eq!(
            failure_code(&SshError::Protocol(russh::Error::Disconnect)),
            0x01
        );
        assert_eq!(
            failure_code(&SshError::Timeout {
                host: "nas".into(),
                port: 22
            }),
            0x01
        );
    }
}
