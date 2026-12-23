use argon2::{Algorithm, Argon2, Params, Version};
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use rand::RngCore;
use rand::rngs::OsRng;
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

pub const KEY_LEN: usize = 32;
pub const NONCE_LEN: usize = 24;
pub const SALT_LEN: usize = 16;
const TAG_LEN: usize = 16;

pub type Key = Zeroizing<[u8; KEY_LEN]>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum CryptoError {
    #[error("key derivation failed")]
    Kdf,
    #[error("decryption failed")]
    Decrypt,
}

/// Argon2id parameters, stored in the vault header so they can be raised later.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct KdfParams {
    pub m_kib: u32,
    pub t: u32,
    pub p: u32,
}

impl KdfParams {
    pub const DEFAULT: Self = Self {
        m_kib: 64 * 1024,
        t: 3,
        p: 1,
    };
    /// Only for tests: fast but offers no protection.
    pub const INSECURE_FAST: Self = Self {
        m_kib: 8,
        t: 1,
        p: 1,
    };
    /// Upper limits for parameters read from a vault header. A tampered or corrupt
    /// header must not make unlocking allocate gigabytes or spin for hours.
    pub const MAX_M_KIB: u32 = 2 * 1024 * 1024;
    pub const MAX_T: u32 = 64;
    pub const MAX_P: u32 = 16;

    pub fn within_bounds(&self) -> bool {
        (1..=Self::MAX_M_KIB).contains(&self.m_kib)
            && (1..=Self::MAX_T).contains(&self.t)
            && (1..=Self::MAX_P).contains(&self.p)
    }
}

pub fn derive_key(password: &[u8], salt: &[u8], params: KdfParams) -> Result<Key, CryptoError> {
    let params = Params::new(params.m_kib, params.t, params.p, Some(KEY_LEN))
        .map_err(|_| CryptoError::Kdf)?;
    let argon = Argon2::new(Algorithm::Argon2id, Version::V0x13, params);
    let mut out = Zeroizing::new([0u8; KEY_LEN]);
    argon
        .hash_password_into(password, salt, out.as_mut())
        .map_err(|_| CryptoError::Kdf)?;
    Ok(out)
}

pub fn random_bytes<const N: usize>() -> [u8; N] {
    let mut bytes = [0u8; N];
    OsRng.fill_bytes(&mut bytes);
    bytes
}

pub fn random_key() -> Key {
    Zeroizing::new(random_bytes())
}

/// Encrypts `plaintext`; output is `nonce || ciphertext+tag`.
pub fn seal(key: &[u8; KEY_LEN], aad: &[u8], plaintext: &[u8]) -> Vec<u8> {
    let cipher = XChaCha20Poly1305::new(chacha20poly1305::Key::from_slice(key));
    let nonce = random_bytes::<NONCE_LEN>();
    let ciphertext = cipher
        .encrypt(
            XNonce::from_slice(&nonce),
            Payload {
                msg: plaintext,
                aad,
            },
        )
        .expect("XChaCha20-Poly1305 encryption of an in-memory buffer cannot fail");
    let mut out = Vec::with_capacity(NONCE_LEN + ciphertext.len());
    out.extend_from_slice(&nonce);
    out.extend_from_slice(&ciphertext);
    out
}

pub fn open(
    key: &[u8; KEY_LEN],
    aad: &[u8],
    sealed: &[u8],
) -> Result<Zeroizing<Vec<u8>>, CryptoError> {
    if sealed.len() < NONCE_LEN + TAG_LEN {
        return Err(CryptoError::Decrypt);
    }
    let (nonce, ciphertext) = sealed.split_at(NONCE_LEN);
    let cipher = XChaCha20Poly1305::new(chacha20poly1305::Key::from_slice(key));
    cipher
        .decrypt(
            XNonce::from_slice(nonce),
            Payload {
                msg: ciphertext,
                aad,
            },
        )
        .map(Zeroizing::new)
        .map_err(|_| CryptoError::Decrypt)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seal_open_roundtrip() {
        let key = random_key();
        let sealed = seal(&key, b"node:1", b"hello");
        assert_eq!(&open(&key, b"node:1", &sealed).unwrap()[..], b"hello");
    }

    #[test]
    fn nonce_is_random() {
        let key = random_key();
        assert_ne!(seal(&key, b"a", b"x"), seal(&key, b"a", b"x"));
    }

    #[test]
    fn wrong_key_fails() {
        let sealed = seal(&random_key(), b"a", b"x");
        assert_eq!(
            open(&random_key(), b"a", &sealed).unwrap_err(),
            CryptoError::Decrypt
        );
    }

    #[test]
    fn wrong_aad_fails() {
        let key = random_key();
        let sealed = seal(&key, b"node:1", b"x");
        assert_eq!(
            open(&key, b"node:2", &sealed).unwrap_err(),
            CryptoError::Decrypt
        );
    }

    #[test]
    fn tampering_fails() {
        let key = random_key();
        let mut sealed = seal(&key, b"a", b"secret");
        let last = sealed.len() - 1;
        sealed[last] ^= 1;
        assert_eq!(open(&key, b"a", &sealed).unwrap_err(), CryptoError::Decrypt);
    }

    #[test]
    fn short_input_fails() {
        assert_eq!(
            open(&random_key(), b"a", &[0u8; 10]).unwrap_err(),
            CryptoError::Decrypt
        );
    }

    #[test]
    fn kdf_is_deterministic_per_salt() {
        let p = KdfParams::INSECURE_FAST;
        let a = derive_key(b"pw", &[1u8; SALT_LEN], p).unwrap();
        let b = derive_key(b"pw", &[1u8; SALT_LEN], p).unwrap();
        let c = derive_key(b"pw", &[2u8; SALT_LEN], p).unwrap();
        assert_eq!(*a, *b);
        assert_ne!(*a, *c);
    }
}
