//! Helix's own known_hosts (OpenSSH line format). The app keeps it sealed in the vault
//! (`parse` / `to_text`); tests and tools can still use a plain file (`load`).

use std::io::{self, ErrorKind, Write};
use std::path::{Path, PathBuf};

use russh::keys::{Algorithm, PublicKey};

use crate::keys::{KeyInfo, describe};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostKeyCheck {
    /// The presented key is stored for this host.
    Trusted,
    /// Nothing is stored for this host yet.
    Unknown,
    /// Keys are stored for this host, but none matches: possible man-in-the-middle.
    Changed { known: Vec<KeyInfo> },
}

#[derive(Debug, Clone)]
enum Line {
    Entry {
        pattern: String,
        key: PublicKey,
    },
    /// Comments, hashed entries and anything we do not parse, kept verbatim.
    Other(String),
}

#[derive(Debug, Clone, Default)]
pub struct KnownHosts {
    /// Where `add` and `forget` save; `None` for a list read from text.
    path: Option<PathBuf>,
    lines: Vec<Line>,
}

/// Host names and IP addresses only: no whitespace, control characters or
/// known_hosts syntax (`[ ] , * ? ! # |`), so a name can never inject or widen a line.
pub fn valid_host(host: &str) -> bool {
    !host.is_empty()
        && host
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | ':' | '%'))
}

fn check_host(host: &str) -> io::Result<()> {
    if valid_host(host) {
        Ok(())
    } else {
        Err(io::Error::new(
            ErrorKind::InvalidInput,
            format!("{host:?} is not a valid host name"),
        ))
    }
}

/// `host` for port 22, `[host]:port` otherwise (as OpenSSH writes it).
pub fn host_pattern(host: &str, port: u16) -> String {
    let host = host.to_ascii_lowercase();
    if port == 22 {
        host
    } else {
        format!("[{host}]:{port}")
    }
}

impl KnownHosts {
    /// Reads the file; a missing file is an empty list.
    pub fn load(path: &Path) -> io::Result<Self> {
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(e) if e.kind() == ErrorKind::NotFound => String::new(),
            Err(e) => return Err(e),
        };
        Ok(Self {
            path: Some(path.to_path_buf()),
            ..Self::parse(&text)
        })
    }

    /// A list read from `known_hosts` text; `add` and `forget` only change it in memory
    /// (`to_text` gives the text to store).
    pub fn parse(text: &str) -> Self {
        Self {
            path: None,
            lines: text.lines().map(parse_line).collect(),
        }
    }

    pub fn check(&self, host: &str, port: u16, key: &PublicKey) -> HostKeyCheck {
        let known: Vec<&PublicKey> = self.keys_for(host, port).collect();
        if known.is_empty() {
            HostKeyCheck::Unknown
        } else if known.iter().any(|k| k.key_data() == key.key_data()) {
            HostKeyCheck::Trusted
        } else {
            HostKeyCheck::Changed {
                known: known.into_iter().map(describe).collect(),
            }
        }
    }

    /// Makes `key` the trusted key of the host (replacing any stored ones) and saves
    /// (when loaded from a file).
    pub fn add(&mut self, host: &str, port: u16, key: &PublicKey) -> io::Result<()> {
        check_host(host)?;
        let pattern = host_pattern(host, port);
        // Replace, never append: an old key that no longer matches must not stay trusted.
        self.lines
            .retain(|l| !matches!(l, Line::Entry { pattern: p, .. } if *p == pattern));
        self.lines.push(Line::Entry {
            pattern,
            key: without_comment(key),
        });
        self.save()
    }

    /// Removes every key stored for the host and saves (when loaded from a file); returns
    /// how many were removed.
    pub fn forget(&mut self, host: &str, port: u16) -> io::Result<usize> {
        check_host(host)?;
        let pattern = host_pattern(host, port);
        let before = self.lines.len();
        self.lines
            .retain(|l| !matches!(l, Line::Entry { pattern: p, .. } if *p == pattern));
        let removed = before - self.lines.len();
        self.save()?;
        Ok(removed)
    }

    /// `default` reordered so the algorithms already stored for the host come first (as
    /// OpenSSH does). Otherwise a server that gains a newer key type would negotiate it and
    /// look like a changed key, training users to click through real warnings.
    pub fn preferred_algorithms(
        &self,
        host: &str,
        port: u16,
        default: &[Algorithm],
    ) -> Vec<Algorithm> {
        let stored: Vec<Algorithm> = self.keys_for(host, port).map(|k| k.algorithm()).collect();
        let is_stored = |a: &Algorithm| stored.iter().any(|s| s == a || (is_rsa(s) && is_rsa(a)));
        let (mut first, rest): (Vec<Algorithm>, Vec<Algorithm>) =
            default.iter().cloned().partition(is_stored);
        first.extend(rest);
        first
    }

    fn keys_for(&self, host: &str, port: u16) -> impl Iterator<Item = &PublicKey> {
        let pattern = host_pattern(host, port);
        self.lines.iter().filter_map(move |l| match l {
            Line::Entry { pattern: p, key } if *p == pattern => Some(key),
            _ => None,
        })
    }

    /// The list as `known_hosts` text, one line per entry, each ending in a newline.
    pub fn to_text(&self) -> io::Result<String> {
        let mut text = String::new();
        for line in &self.lines {
            match line {
                Line::Entry { pattern, key } => {
                    let key = key.to_openssh().map_err(io::Error::other)?;
                    text.push_str(&format!("{pattern} {key}\n"));
                }
                Line::Other(raw) => {
                    text.push_str(raw);
                    text.push('\n');
                }
            }
        }
        Ok(text)
    }

    fn save(&self) -> io::Result<()> {
        let Some(path) = &self.path else {
            return Ok(());
        };
        let text = self.to_text()?;
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        // Synced before the rename: a crash must not leave an empty file, which would
        // silently turn every host back into a first connection.
        let tmp = path.with_extension("tmp");
        let mut file = std::fs::File::create(&tmp)?;
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&tmp, path)
    }
}

fn parse_line(raw: &str) -> Line {
    let trimmed = raw.trim();
    let mut parts = trimmed.splitn(2, char::is_whitespace);
    match (parts.next(), parts.next()) {
        (Some(pattern), Some(key)) if !pattern.starts_with('#') && !pattern.starts_with('|') => {
            match PublicKey::from_openssh(key.trim()) {
                Ok(key) => Line::Entry {
                    pattern: pattern.to_string(),
                    key,
                },
                Err(_) => Line::Other(raw.to_string()),
            }
        }
        _ => Line::Other(raw.to_string()),
    }
}

/// RSA keys are stored as `ssh-rsa` but negotiated as `rsa-sha2-256/512`.
fn is_rsa(algorithm: &Algorithm) -> bool {
    matches!(algorithm, Algorithm::Rsa { .. })
}

fn without_comment(key: &PublicKey) -> PublicKey {
    let mut key = key.clone();
    key.set_comment("");
    key
}

#[cfg(test)]
mod tests {
    use super::*;
    use russh::keys::PrivateKey;
    use russh::keys::ssh_key::private::Ed25519Keypair;

    fn key(seed: u8) -> PublicKey {
        PrivateKey::from(Ed25519Keypair::from_seed(&[seed; 32]))
            .public_key()
            .clone()
    }

    #[test]
    fn patterns_follow_openssh() {
        assert_eq!(host_pattern("Example.COM", 22), "example.com");
        assert_eq!(host_pattern("10.0.0.5", 2222), "[10.0.0.5]:2222");
    }

    #[test]
    fn unknown_then_trusted_then_changed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("known_hosts");
        let mut kh = KnownHosts::load(&path).unwrap();
        assert_eq!(kh.check("nas", 22, &key(1)), HostKeyCheck::Unknown);
        kh.add("nas", 22, &key(1)).unwrap();

        let kh = KnownHosts::load(&path).unwrap();
        assert_eq!(kh.check("nas", 22, &key(1)), HostKeyCheck::Trusted);
        assert_eq!(kh.check("nas", 2222, &key(1)), HostKeyCheck::Unknown);
        match kh.check("nas", 22, &key(2)) {
            HostKeyCheck::Changed { known } => assert_eq!(known, vec![describe(&key(1))]),
            other => panic!("expected Changed, got {other:?}"),
        }
    }

    #[test]
    fn add_replaces_and_forget_removes_only_that_host() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("known_hosts");
        let mut kh = KnownHosts::load(&path).unwrap();
        kh.add("a", 22, &key(9)).unwrap();
        // Trusting a new key replaces the old one instead of keeping both.
        kh.add("a", 22, &key(1)).unwrap();
        kh.add("a", 22, &key(1)).unwrap();
        assert!(matches!(
            kh.check("a", 22, &key(9)),
            HostKeyCheck::Changed { .. }
        ));
        kh.add("b", 22, &key(2)).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap().lines().count(), 2);
        assert_eq!(kh.forget("a", 22).unwrap(), 1);
        let kh = KnownHosts::load(&path).unwrap();
        assert_eq!(kh.check("a", 22, &key(1)), HostKeyCheck::Unknown);
        assert_eq!(kh.check("b", 22, &key(2)), HostKeyCheck::Trusted);
    }

    #[test]
    fn rejects_host_names_that_could_inject_lines() {
        let dir = tempfile::tempdir().unwrap();
        let mut kh = KnownHosts::load(&dir.path().join("known_hosts")).unwrap();
        for bad in ["victim\nother.com", "a b", "[nas]:2222", "*.lan", "a,b", ""] {
            assert!(!valid_host(bad), "{bad:?}");
            assert!(kh.add(bad, 22, &key(1)).is_err());
        }
        for good in ["nas.local", "10.0.0.5", "fe80::1%eth0", "my_host-1"] {
            assert!(valid_host(good), "{good:?}");
        }
    }

    #[test]
    fn stored_algorithm_is_preferred() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("known_hosts");
        let mut kh = KnownHosts::load(&path).unwrap();
        let rsa = crate::keys::decode(include_str!("../tests/fixtures/rsa_pkcs1.pem"), None)
            .unwrap()
            .public_key()
            .clone();
        kh.add("old", 22, &rsa).unwrap();
        let default = [
            Algorithm::Ed25519,
            Algorithm::Rsa {
                hash: Some(russh::keys::HashAlg::Sha512),
            },
        ];
        let order = kh.preferred_algorithms("old", 22, &default);
        assert!(is_rsa(&order[0]));
        assert_eq!(
            kh.preferred_algorithms("new", 22, &default),
            default.to_vec()
        );
    }

    #[test]
    fn text_round_trips_without_a_file() {
        let mut kh = KnownHosts::parse("# mine\nold ssh-ed25519 AAAA\n");
        kh.add("nas", 2222, &key(4)).unwrap();
        let text = kh.to_text().unwrap();
        assert!(text.starts_with("# mine\nold ssh-ed25519 AAAA\n[nas]:2222 ssh-ed25519 "));
        let mut again = KnownHosts::parse(&text);
        assert_eq!(again.check("nas", 2222, &key(4)), HostKeyCheck::Trusted);
        assert_eq!(again.to_text().unwrap(), text);
        assert_eq!(again.forget("nas", 2222).unwrap(), 1);
        assert_eq!(again.to_text().unwrap(), "# mine\nold ssh-ed25519 AAAA\n");
        assert_eq!(KnownHosts::parse("").to_text().unwrap(), "");
    }

    #[test]
    fn keeps_lines_it_does_not_understand() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("known_hosts");
        std::fs::write(
            &path,
            "# my hosts\n|1|abc=|def= ssh-ed25519 AAAA\nbroken line\n",
        )
        .unwrap();
        let mut kh = KnownHosts::load(&path).unwrap();
        kh.add("c", 22, &key(3)).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(
            text.starts_with(
                "# my hosts\n|1|abc=|def= ssh-ed25519 AAAA\nbroken line\nc ssh-ed25519 "
            )
        );
    }
}
