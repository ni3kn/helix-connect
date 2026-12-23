//! Trust on first use for server certificates. The app keeps them sealed in the vault
//! (`rdp_certs.enc`) as JSON: `{"<key>": {"sha256": "<hex>", "updated_at": <unix s>}}`.

use std::collections::BTreeMap;
use std::io;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use sha1::Sha1;
use sha2::{Digest, Sha256};
use x509_cert::Certificate;
use x509_cert::der::Decode;

use crate::error::RdpError;

/// `host:port`, with an IPv6 address in brackets.
pub fn host_port(host: &str, port: u16) -> String {
    if host.contains(':') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    }
}

/// The key a server's certificate is stored under: `host:port`, or through an SSH host
/// `host:port via ssh-host:ssh-port`.
pub fn cert_key(host: &str, port: u16, via: Option<(&str, u16)>) -> String {
    match via {
        None => host_port(host, port),
        Some((ssh_host, ssh_port)) => {
            format!(
                "{} via {}",
                host_port(host, port),
                host_port(ssh_host, ssh_port)
            )
        }
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// SHA-256 of a DER certificate, lower-case hex (as stored).
pub fn sha256_hex(der: &[u8]) -> String {
    hex(&Sha256::digest(der))
}

/// Upper-case hex pairs with colons, as shown: `0B:C3:…`.
pub fn with_colons(hex: &str) -> String {
    hex.as_bytes()
        .chunks(2)
        .map(|pair| String::from_utf8_lossy(pair).to_uppercase())
        .collect::<Vec<_>>()
        .join(":")
}

/// What the certificate prompt shows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CertDetails {
    /// The `rdp_certs` key, e.g. `win11:3389`.
    pub key: String,
    /// SHA-256, upper-case hex with colons.
    pub sha256: String,
    /// The Windows thumbprint: SHA-1, upper-case hex without separators.
    pub sha1: String,
    /// The subject's common name, or the whole subject without one.
    pub subject: String,
    pub issuer: String,
    pub self_signed: bool,
    /// Unix seconds; `None` when the certificate could not be read.
    pub not_before: Option<u64>,
    pub not_after: Option<u64>,
    /// The stored SHA-256 (with colons); only for a changed certificate.
    pub stored_sha256: Option<String>,
}

impl CertDetails {
    /// `stored`: the stored SHA-256 (lower-case hex) of a changed certificate.
    pub fn new(key: &str, der: &[u8], stored: Option<&str>) -> Self {
        let cert = Certificate::from_der(der).ok();
        let tbs = cert.as_ref().map(Certificate::tbs_certificate);
        let subject = tbs.map(|t| t.subject().to_string()).unwrap_or_default();
        let issuer = tbs.map(|t| t.issuer().to_string()).unwrap_or_default();
        Self {
            key: key.to_string(),
            sha256: with_colons(&sha256_hex(der)),
            sha1: hex(&Sha1::digest(der)).to_uppercase(),
            subject: common_name(&subject).unwrap_or(subject.clone()),
            self_signed: tbs.is_some_and(|t| t.subject() == t.issuer()),
            issuer,
            not_before: tbs.map(|t| t.validity().not_before.to_unix_duration().as_secs()),
            not_after: tbs.map(|t| t.validity().not_after.to_unix_duration().as_secs()),
            stored_sha256: stored.map(with_colons),
        }
    }
}

/// `CN=…` out of an RFC 4514 name like `CN=win11,O=Example`.
fn common_name(name: &str) -> Option<String> {
    name.split(',')
        .map(str::trim)
        .find_map(|part| part.strip_prefix("CN="))
        .map(str::to_string)
}

/// One trusted certificate. `updated_at` lets sync pick the newer of two changes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CertEntry {
    /// Lower-case hex, no colons.
    pub sha256: String,
    pub updated_at: i64,
}

/// The trusted certificates by key (`cert_key`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CertStore {
    entries: BTreeMap<String, CertEntry>,
}

fn valid_sha256(sha: &str) -> bool {
    sha.len() == 64 && sha.bytes().all(|b| b.is_ascii_hexdigit())
}

impl CertStore {
    /// Reads the JSON map; empty text is an empty store. Entries with a malformed
    /// fingerprint are skipped; JSON that is not such a map is an error.
    pub fn from_json(text: &str) -> io::Result<Self> {
        if text.trim().is_empty() {
            return Ok(Self::default());
        }
        let entries: BTreeMap<String, CertEntry> = serde_json::from_str(text)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        Ok(Self {
            entries: entries
                .into_iter()
                .filter(|(key, entry)| !key.trim().is_empty() && valid_sha256(&entry.sha256))
                .map(|(key, mut entry)| {
                    entry.sha256.make_ascii_lowercase();
                    (key, entry)
                })
                .collect(),
        })
    }

    /// The store as JSON, for `from_json`.
    pub fn to_json(&self) -> String {
        serde_json::to_string(&self.entries).expect("certificate entries serialize")
    }

    /// The stored SHA-256 (lower-case hex) for `key`.
    pub fn get(&self, key: &str) -> Option<&str> {
        self.entries.get(key).map(|e| e.sha256.as_str())
    }

    /// Stores `sha256` (hex, any case, colons allowed) for `key`, replacing an old one.
    /// Only in memory: the caller saves `to_json`.
    pub fn set(&mut self, key: &str, sha256: &str) -> io::Result<()> {
        let sha: String = sha256
            .chars()
            .filter(|c| *c != ':')
            .collect::<String>()
            .to_ascii_lowercase();
        if !valid_sha256(&sha) || key.trim().is_empty() || key.contains('\n') {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "not a SHA-256 fingerprint",
            ));
        }
        let updated_at = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs() as i64);
        self.entries.insert(
            key.to_string(),
            CertEntry {
                sha256: sha,
                updated_at,
            },
        );
        Ok(())
    }

    /// Ok when `der` is the certificate stored for `key`; otherwise the error the
    /// certificate prompt is built from.
    pub fn check(&self, key: &str, der: &[u8]) -> Result<(), RdpError> {
        match self.get(key) {
            Some(stored) if stored == sha256_hex(der) => Ok(()),
            Some(stored) => Err(RdpError::CertChanged(Box::new(CertDetails::new(
                key,
                der,
                Some(stored),
            )))),
            None => Err(RdpError::CertUnknown(Box::new(CertDetails::new(
                key, der, None,
            )))),
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use base64::Engine as _;

    use super::*;

    /// A self-signed P-256 certificate for `CN=helix-test`, valid 2026-12-08 to 2036-12-05.
    pub(crate) const TEST_CERT: &str = "MIIBfzCCASWgAwIBAgIUXgriTlLktUROGyiQEAaHC8cVn+UwCgYIKoZIzj0EAwIwFTETMBEGA1UEAwwKaGVsaXgtdGVzdDAeFw0yNjEyMDgxMDU0NDRaFw0zNjEyMDUxMDU0NDRaMBUxEzARBgNVBAMMCmhlbGl4LXRlc3QwWTATBgcqhkjOPQIBBggqhkjOPQMBBwNCAASMHEeBZAjb+JOeVGUFu2qlNpUAtZOS29SUnRvYsca/OI7lGWSKIqf+XLhkZ32M3OLPxqMdCpUfzlrusNInPSHGo1MwUTAdBgNVHQ4EFgQUGhQjubHpdN1MLXuZQABzZJ04DhQwHwYDVR0jBBgwFoAUGhQjubHpdN1MLXuZQABzZJ04DhQwDwYDVR0TAQH/BAUwAwEB/zAKBggqhkjOPQQDAgNIADBFAiAmlJhJRCAo4QFsQwz+FvhzErOGVrX5oOUcSULjszgfAQIhAK3E9d89B3nh02yRhxaMBQY4LVnOoRIhiFMAk6ZD8uwy";
    const TEST_SHA256: &str = "0B:C3:5C:C5:37:55:2D:0D:13:CA:73:2B:F8:45:E4:A6:42:73:27:0F:B9:78:3F:5A:9D:6A:B4:C3:B6:4E:ED:53";

    pub(crate) fn der() -> Vec<u8> {
        base64::engine::general_purpose::STANDARD
            .decode(TEST_CERT)
            .unwrap()
    }

    #[test]
    fn keys_name_the_route() {
        assert_eq!(cert_key("win11", 3389, None), "win11:3389");
        assert_eq!(
            cert_key("10.0.0.5", 3390, Some(("nas", 22))),
            "10.0.0.5:3390 via nas:22"
        );
        assert_eq!(cert_key("::1", 3389, None), "[::1]:3389");
        assert_eq!(
            cert_key("win11", 3389, Some(("fe80::1", 2222))),
            "win11:3389 via [fe80::1]:2222"
        );
    }

    #[test]
    fn fingerprints_match_openssl() {
        let der = der();
        assert_eq!(with_colons(&sha256_hex(&der)), TEST_SHA256);
        let details = CertDetails::new("win11:3389", &der, None);
        assert_eq!(details.sha256, TEST_SHA256);
        assert_eq!(details.sha1, "FE25F160E64011BEF4DBDE43157616707C62CB71");
    }

    #[test]
    fn details_read_the_certificate() {
        let details = CertDetails::new("win11:3389", &der(), Some(&"ab".repeat(32)));
        assert_eq!(details.key, "win11:3389");
        assert_eq!(details.subject, "helix-test");
        assert_eq!(details.issuer, "CN=helix-test");
        assert!(details.self_signed);
        assert_eq!(details.not_before, Some(1_796_727_284));
        assert_eq!(details.not_after, Some(2_112_087_284));
        assert_eq!(
            details.stored_sha256.as_deref(),
            Some(with_colons(&"ab".repeat(32)).as_str())
        );
    }

    #[test]
    fn garbage_still_gets_a_fingerprint() {
        let details = CertDetails::new("x:1", b"not a certificate", None);
        assert_eq!(details.sha256.len(), 64 + 31);
        assert_eq!(details.subject, "");
        assert!(!details.self_signed);
        assert_eq!(details.not_after, None);
    }

    #[test]
    fn the_store_checks_adds_and_replaces() {
        let der = der();
        let mut store = CertStore::default();
        let Err(RdpError::CertUnknown(details)) = store.check("win11:3389", &der) else {
            panic!("unknown certificate expected");
        };
        assert_eq!(details.stored_sha256, None);
        store.set("win11:3389", &details.sha256).unwrap();
        store.set("a:1 via b:22", &"cd".repeat(32)).unwrap();
        let store = CertStore::from_json(&store.to_json()).unwrap();
        assert!(store.check("win11:3389", &der).is_ok());
        assert_eq!(store.get("a:1 via b:22"), Some("cd".repeat(32).as_str()));
        let mut store = store;
        store.set("win11:3389", &"ef".repeat(32)).unwrap();
        let Err(RdpError::CertChanged(details)) = store.check("win11:3389", &der) else {
            panic!("changed certificate expected");
        };
        assert_eq!(details.stored_sha256, Some(with_colons(&"ef".repeat(32))));
        let json: serde_json::Value = serde_json::from_str(&store.to_json()).unwrap();
        assert_eq!(json["win11:3389"]["sha256"], "ef".repeat(32));
        assert!(json["win11:3389"]["updated_at"].as_i64().unwrap() > 1_700_000_000);
        assert_eq!(json.as_object().unwrap().len(), 2);
    }

    #[test]
    fn bad_entries_and_bad_fingerprints_are_refused() {
        let text = format!(
            r#"{{"host:1":{{"sha256":"xyz","updated_at":1}},"ok:2":{{"sha256":"{}","updated_at":2}}}}"#,
            "AB".repeat(32)
        );
        let mut store = CertStore::from_json(&text).unwrap();
        assert_eq!(store.get("ok:2"), Some("ab".repeat(32).as_str()));
        assert_eq!(store.get("host:1"), None);
        assert_eq!(CertStore::from_json("").unwrap(), CertStore::default());
        assert!(CertStore::from_json("[1]").is_err());
        assert!(store.set("x:1", "1234").is_err());
        assert!(store.set("x\n:1", &"ab".repeat(32)).is_err());
        assert!(store.set(" ", &"ab".repeat(32)).is_err());
    }
}
