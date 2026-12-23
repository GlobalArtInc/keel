use std::fmt;
use std::ops::RangeInclusive;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use keel::prelude::*;
use keel::sdk::system::SecretCipher;
use rand::TryRng;
use rand::rngs::SysRng;
use sha2::{Digest, Sha256};

pub(crate) const ALGORITHM: &str = "hmac-sha256";
pub(crate) const LINKED: RangeInclusive<usize> = BYTES..=BYTES;
pub(crate) const MANUAL: RangeInclusive<usize> = 16..=64;

const BYTES: usize = 32;
const SHA512: &str = "hmac-sha512";
const MASK: &str = "***";
const ENTROPY: &str = "dns.secondary.error.entropy";
const STORED: &str = "dns.secondary.error.stored";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Algorithm {
    HmacSha256,
    HmacSha512,
}

impl Algorithm {
    pub(crate) fn parse(text: &str) -> Option<Self> {
        match text {
            ALGORITHM => Some(Self::HmacSha256),
            SHA512 => Some(Self::HmacSha512),
            _ => None,
        }
    }

    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::HmacSha256 => ALGORITHM,
            Self::HmacSha512 => SHA512,
        }
    }
}

pub(crate) struct TsigSecret(Vec<u8>);

impl TsigSecret {
    pub(crate) fn generate() -> Result<Self> {
        let mut bytes = vec![0u8; BYTES];
        SysRng.try_fill_bytes(&mut bytes).map_err(|error| {
            KeelError::internal(ENTROPY).source(std::io::Error::other(error.to_string()))
        })?;
        Ok(Self(bytes))
    }

    pub(crate) fn decode(text: &str, size: &RangeInclusive<usize>) -> Option<Self> {
        let bytes = STANDARD.decode(text).ok()?;
        (size.contains(&bytes.len()) && STANDARD.encode(&bytes) == text).then_some(Self(bytes))
    }

    pub(crate) fn seal(&self, cipher: &dyn SecretCipher) -> Result<String> {
        cipher.seal(&self.0)
    }

    pub(crate) fn open(cipher: &dyn SecretCipher, sealed: &str, server: &str) -> Result<Self> {
        Self::open_within(cipher, sealed, &LINKED, || {
            KeelError::internal(STORED).param("id", server)
        })
    }

    pub(crate) fn open_within(
        cipher: &dyn SecretCipher,
        sealed: &str,
        size: &RangeInclusive<usize>,
        stored: impl Fn() -> KeelError,
    ) -> Result<Self> {
        let opened = cipher.open(sealed)?;
        if size.contains(&opened.len()) {
            Ok(Self(opened))
        } else {
            Err(stored())
        }
    }

    pub(crate) fn text(&self) -> String {
        STANDARD.encode(&self.0)
    }

    pub(crate) fn fingerprint(&self) -> String {
        hex(&Sha256::digest(&self.0))
    }

    pub(crate) fn redact(&self, error: KeelError) -> KeelError {
        let text = self.text();
        let carries = error
            .params()
            .values()
            .any(|value| value.as_str().is_some_and(|value| value.contains(&text)));
        if !carries {
            return error;
        }
        let mut redacted = KeelError::with_key(error.code(), error.key());
        if let Some(path) = error.field_path() {
            redacted = redacted.field(path);
        }
        for (name, value) in error.params() {
            let value = match value.as_str() {
                Some(value) => Value::String(value.replace(&text, MASK)),
                None => value.clone(),
            };
            redacted = redacted.param(name.as_str(), value);
        }
        redacted
    }
}

impl fmt::Debug for TsigSecret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("TsigSecret(***)")
    }
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_secret_is_thirty_two_random_bytes_in_base64_and_never_printed() {
        let one = TsigSecret::generate().expect("the generator answers");
        let two = TsigSecret::generate().expect("the generator answers");
        assert_ne!(one.text(), two.text());
        let decoded = STANDARD.decode(one.text()).expect("base64");
        assert_eq!(decoded.len(), BYTES);
        assert_eq!(one.fingerprint().len(), 64);
        assert_eq!(format!("{one:?}"), "TsigSecret(***)");

        let error = KeelError::validation("keel.host.error.check")
            .field("key")
            .param("detail", format!("near '{}': bad", one.text()))
            .param("count", 2);
        let redacted = one.redact(error);
        assert_eq!(redacted.key(), "keel.host.error.check");
        assert_eq!(redacted.field_path(), Some("key"));
        assert_eq!(redacted.params()["detail"], "near '***': bad");
        assert_eq!(redacted.params()["count"], 2);
        let clean = KeelError::internal("keel.host.error.check").param("detail", "fine");
        assert_eq!(one.redact(clean).params()["detail"], "fine");
    }

    #[test]
    fn a_given_secret_is_canonical_base64_of_a_length_inside_the_range() {
        for bytes in [16, 64] {
            let text = STANDARD.encode(vec![9u8; bytes]);
            let secret = TsigSecret::decode(&text, &MANUAL).expect("inside the range");
            assert_eq!(secret.text(), text);
        }
        let linked = STANDARD.encode([9u8; 32]);
        assert!(TsigSecret::decode(&linked, &LINKED).is_some());
        for wrong in [
            STANDARD.encode([9u8; 15]),
            STANDARD.encode([9u8; 65]),
            format!(" {linked}"),
            linked.trim_end_matches('=').to_owned(),
            "QUJDRA==".replace('=', "%"),
            String::new(),
        ] {
            assert!(TsigSecret::decode(&wrong, &MANUAL).is_none(), "{wrong:?}");
        }
        assert!(TsigSecret::decode(&STANDARD.encode([9u8; 16]), &LINKED).is_none());
        assert_eq!(Algorithm::parse("hmac-sha512"), Some(Algorithm::HmacSha512));
        assert_eq!(Algorithm::parse("HMAC-SHA256"), None);
        assert_eq!(Algorithm::parse("hmac-md5"), None);
    }
}
