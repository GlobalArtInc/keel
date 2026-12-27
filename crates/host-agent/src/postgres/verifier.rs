use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use hmac::{Hmac, KeyInit, Mac};
use sha2::{Digest, Sha256};

use crate::protocol::{ERROR_EXEC_FAILED, Failure};

pub(super) const SALT: usize = 16;
const ITERATIONS: u32 = 4096;
const KEY: usize = 32;

type Key = [u8; KEY];

// https://www.rfc-editor.org/rfc/rfc5802#section-3
// https://www.rfc-editor.org/rfc/rfc7677#section-3
pub(super) fn verifier(password: &str, salt: &[u8; SALT]) -> Result<String, Failure> {
    let salted = salted(password.as_bytes(), salt, ITERATIONS)?;
    let client = mac(&salted, b"Client Key")?;
    let server = mac(&salted, b"Server Key")?;
    Ok(format!(
        "SCRAM-SHA-256${ITERATIONS}:{}${}:{}",
        STANDARD.encode(salt),
        STANDARD.encode(Sha256::digest(client)),
        STANDARD.encode(server)
    ))
}

fn mac(key: &[u8], message: &[u8]) -> Result<Key, Failure> {
    let mut mac = Hmac::<Sha256>::new_from_slice(key)
        .map_err(|_| Failure::new(ERROR_EXEC_FAILED, "the HMAC key was refused"))?;
    mac.update(message);
    let mut out = [0_u8; KEY];
    out.copy_from_slice(&mac.finalize().into_bytes());
    Ok(out)
}

// https://www.rfc-editor.org/rfc/rfc8018#section-5.2
fn salted(password: &[u8], salt: &[u8], iterations: u32) -> Result<Key, Failure> {
    let mut first = salt.to_vec();
    first.extend_from_slice(&1_u32.to_be_bytes());
    let mut block = mac(password, &first)?;
    let mut out = block;
    for _ in 1..iterations {
        block = mac(password, &block)?;
        for (sum, byte) in out.iter_mut().zip(block) {
            *sum ^= byte;
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    // https://www.rfc-editor.org/rfc/rfc7677#section-3
    #[test]
    fn the_verifier_holds_the_keys_of_the_published_exchange_and_not_the_password() {
        let salt: [u8; SALT] = STANDARD
            .decode("W22ZaJ0SNY7soEsUEjb6gQ==")
            .unwrap()
            .try_into()
            .unwrap();
        let verifier = verifier("pencil", &salt).unwrap();
        assert_eq!(
            verifier,
            "SCRAM-SHA-256$4096:W22ZaJ0SNY7soEsUEjb6gQ==$WG5d8oPm3OtcPnkdi4Uo7BkeZkBFzpcXkuLmtbsT4qY=:wfPLwcE6nTWhTAmQ7tl2KeoiWGPlZqQxSrmfPwDl2dU="
        );
    }
}
