use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use hmac::{Hmac, KeyInit, Mac};
use keel_sdk::Result;
use rand::TryRng;
use rand::rngs::SysRng;
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

use crate::api::Password;
use crate::error::{self, INTERNAL};

const ITERATIONS: u32 = 4096;
const SALT: usize = 16;
const KEY: usize = 32;

type Key = Zeroizing<[u8; KEY]>;

pub(crate) fn verifier(password: &Password) -> Result<Zeroizing<String>> {
    let mut salt = [0u8; SALT];
    SysRng
        .try_fill_bytes(&mut salt)
        .map_err(|_| error::failure(INTERNAL, "the system random source failed"))?;
    verifier_with(password.expose(), &salt, ITERATIONS)
}

// https://www.rfc-editor.org/rfc/rfc5802#section-3
// https://www.rfc-editor.org/rfc/rfc7677#section-3
fn verifier_with(password: &str, salt: &[u8], iterations: u32) -> Result<Zeroizing<String>> {
    let prepared = Zeroizing::new(match stringprep::saslprep(password) {
        Ok(prepared) => prepared.into_owned(),
        Err(_) => password.to_owned(),
    });
    let salted = salted(prepared.as_bytes(), salt, iterations)?;
    let client = mac(&*salted, b"Client Key")?;
    let stored = Sha256::digest(client.as_slice());
    let server = mac(&*salted, b"Server Key")?;
    Ok(Zeroizing::new(format!(
        "SCRAM-SHA-256${iterations}:{}${}:{}",
        STANDARD.encode(salt),
        STANDARD.encode(stored),
        STANDARD.encode(server.as_slice())
    )))
}

fn mac(key: &[u8], message: &[u8]) -> Result<Key> {
    let mut mac = Hmac::<Sha256>::new_from_slice(key)
        .map_err(|_| error::failure(INTERNAL, "the HMAC key was refused"))?;
    mac.update(message);
    let tag = mac.finalize().into_bytes();
    let mut out = Zeroizing::new([0u8; KEY]);
    out.copy_from_slice(&tag);
    Ok(out)
}

// https://www.rfc-editor.org/rfc/rfc8018#section-5.2
fn salted(password: &[u8], salt: &[u8], iterations: u32) -> Result<Key> {
    let mut first = Zeroizing::new(Vec::with_capacity(salt.len() + 4));
    first.extend_from_slice(salt);
    first.extend_from_slice(&1u32.to_be_bytes());
    let mut block = mac(password, &first)?;
    let mut out = Zeroizing::new(*block);
    for _ in 1..iterations {
        block = mac(password, &*block)?;
        for (o, b) in out.iter_mut().zip(block.iter()) {
            *o ^= b;
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    // https://www.rfc-editor.org/rfc/rfc7914#section-11
    #[test]
    fn the_salted_password_is_pbkdf2_hmac_sha256() {
        let key = salted(b"passwd", b"salt", 1).unwrap();
        assert_eq!(
            &key[..],
            [
                0x55, 0xac, 0x04, 0x6e, 0x56, 0xe3, 0x08, 0x9f, 0xec, 0x16, 0x91, 0xc2, 0x25, 0x44,
                0xb6, 0x05, 0xf9, 0x41, 0x85, 0x21, 0x6d, 0xde, 0x04, 0x65, 0xe6, 0x8b, 0x9d, 0x57,
                0xc2, 0x0d, 0xac, 0xbc
            ]
        );
    }

    #[test]
    fn the_verifier_never_carries_the_password_and_has_the_server_format() {
        let verifier = verifier(&Password::new("pencil-and-paper")).unwrap();
        assert!(!verifier.contains("pencil"));
        let rest = verifier.strip_prefix("SCRAM-SHA-256$4096:").unwrap();
        let (salt, keys) = rest.split_once('$').unwrap();
        let (stored, server) = keys.split_once(':').unwrap();
        assert_eq!(STANDARD.decode(salt).unwrap().len(), SALT);
        assert_eq!(STANDARD.decode(stored).unwrap().len(), KEY);
        assert_eq!(STANDARD.decode(server).unwrap().len(), KEY);
        assert_ne!(
            verifier.as_str(),
            self::verifier(&Password::new("pencil-and-paper"))
                .unwrap()
                .as_str()
        );
    }
}
