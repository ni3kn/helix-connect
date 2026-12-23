//! SSH private keys: generate, import into the vault, describe.

use rand::RngCore;
use russh::keys::ssh_key::LineEnding;
use russh::keys::ssh_key::private::Ed25519Keypair;
use russh::keys::{HashAlg, PrivateKey, PublicKey};
use secrecy::SecretString;
use serde::Serialize;
use zeroize::Zeroizing;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum KeyError {
    #[error("This key is protected by a passphrase")]
    PassphraseRequired,
    #[error("The passphrase is wrong")]
    WrongPassphrase,
    #[error("Not a supported private key: {0}")]
    Invalid(String),
}

/// What the UI shows about a key; never contains private material.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct KeyInfo {
    /// e.g. `ssh-ed25519`
    pub algorithm: String,
    /// e.g. `SHA256:47DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU`
    pub fingerprint: String,
    /// OpenSSH public key line (`<algorithm> <base64> [comment]`), ready to paste into authorized_keys.
    pub public_key: String,
}

pub fn describe(key: &PublicKey) -> KeyInfo {
    KeyInfo {
        algorithm: key.algorithm().as_str().to_string(),
        fingerprint: key.fingerprint(HashAlg::Sha256).to_string(),
        public_key: key.to_openssh().unwrap_or_default(),
    }
}

/// Parses an OpenSSH, PKCS#1/PKCS#8 PEM or PuTTY private key.
pub fn decode(pem: &str, passphrase: Option<&str>) -> Result<PrivateKey, KeyError> {
    let passphrase = passphrase.filter(|p| !p.is_empty());
    match russh::keys::decode_secret_key(pem, passphrase) {
        Ok(key) => Ok(key),
        Err(err) => {
            let encrypted = matches!(
                russh::keys::decode_secret_key(pem, None),
                Err(russh::keys::Error::KeyIsEncrypted)
            );
            Err(match (encrypted, passphrase) {
                (true, None) => KeyError::PassphraseRequired,
                (true, Some(_)) => KeyError::WrongPassphrase,
                (false, _) => KeyError::Invalid(err.to_string()),
            })
        }
    }
}

/// Decrypts `pem` and re-encodes it as an unencrypted OpenSSH key. The vault already
/// encrypts what it stores, so connecting later never needs the passphrase.
pub fn import(pem: &str, passphrase: Option<&str>) -> Result<(SecretString, KeyInfo), KeyError> {
    let key = decode(pem, passphrase)?;
    let openssh = key
        .to_openssh(LineEnding::LF)
        .map_err(|e| KeyError::Invalid(e.to_string()))?;
    Ok((
        SecretString::from(openssh.to_string()),
        describe(key.public_key()),
    ))
}

/// Creates a new Ed25519 key; returns the OpenSSH private key for the vault and its description.
pub fn generate_ed25519(comment: &str) -> (SecretString, KeyInfo) {
    let mut seed = Zeroizing::new([0u8; 32]);
    rand::rngs::OsRng.fill_bytes(seed.as_mut());
    let mut key = PrivateKey::from(Ed25519Keypair::from_seed(&seed));
    key.set_comment(comment);
    let openssh = key
        .to_openssh(LineEnding::LF)
        .expect("an Ed25519 key always encodes");
    (
        SecretString::from(openssh.to_string()),
        describe(key.public_key()),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use secrecy::ExposeSecret;

    const ED25519: &str = include_str!("../tests/fixtures/ed25519");
    const ED25519_PASSPHRASE: &str = include_str!("../tests/fixtures/ed25519_passphrase");
    const RSA_PKCS1: &str = include_str!("../tests/fixtures/rsa_pkcs1.pem");

    #[test]
    fn generated_key_round_trips_through_import() {
        let (private, info) = generate_ed25519("alice@helix");
        assert_eq!(info.algorithm, "ssh-ed25519");
        assert!(info.fingerprint.starts_with("SHA256:"));
        assert!(info.public_key.starts_with("ssh-ed25519 "));
        assert!(info.public_key.ends_with(" alice@helix"));
        let (_, again) = import(private.expose_secret(), None).unwrap();
        assert_eq!(again, info);
    }

    #[test]
    fn imports_unencrypted_openssh_and_pkcs1_pem() {
        let (_, ed) = import(ED25519, None).unwrap();
        assert_eq!(ed.algorithm, "ssh-ed25519");
        let (private, rsa) = import(RSA_PKCS1, None).unwrap();
        assert_eq!(rsa.algorithm, "ssh-rsa");
        assert!(
            private
                .expose_secret()
                .starts_with("-----BEGIN OPENSSH PRIVATE KEY-----")
        );
    }

    #[test]
    fn encrypted_key_needs_the_right_passphrase() {
        assert_eq!(
            import(ED25519_PASSPHRASE, None).unwrap_err(),
            KeyError::PassphraseRequired
        );
        assert_eq!(
            import(ED25519_PASSPHRASE, Some("")).unwrap_err(),
            KeyError::PassphraseRequired
        );
        assert_eq!(
            import(ED25519_PASSPHRASE, Some("nope")).unwrap_err(),
            KeyError::WrongPassphrase
        );
        let (private, _) = import(ED25519_PASSPHRASE, Some("correct horse")).unwrap();
        // Stored decrypted: decoding needs no passphrase afterwards.
        assert!(decode(private.expose_secret(), None).is_ok());
    }

    #[test]
    fn garbage_is_invalid() {
        assert!(matches!(import("hello", None), Err(KeyError::Invalid(_))));
    }
}
