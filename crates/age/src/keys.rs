use std::fmt;
use std::str::FromStr;

use curve25519_dalek::MontgomeryPoint;
use zeroize::Zeroizing;

use crate::Error;
use crate::bech32;
use crate::crypto::{KEY_LEN, Key, random};

const IDENTITY_PREFIX: &str = "AGE-SECRET-KEY-";
const RECIPIENT_PREFIX: &str = "age";

#[derive(Clone)]
pub struct Identity(Key);

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Recipient([u8; KEY_LEN]);

impl Identity {
    pub fn generate() -> Result<Self, Error> {
        random().map(Self)
    }

    pub fn recipient(&self) -> Recipient {
        Recipient(MontgomeryPoint::mul_base_clamped(*self.0).to_bytes())
    }

    pub fn to_text(&self) -> Zeroizing<String> {
        bech32::encode(IDENTITY_PREFIX, &self.0)
    }

    pub(crate) fn secret(&self) -> &Key {
        &self.0
    }
}

impl FromStr for Identity {
    type Err = Error;

    fn from_str(text: &str) -> Result<Self, Error> {
        bech32::decode(IDENTITY_PREFIX, text)
            .map(Self)
            .ok_or(Error::KeyText)
    }
}

impl fmt::Debug for Identity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Identity(***)")
    }
}

impl Recipient {
    pub(crate) fn as_bytes(&self) -> &[u8; KEY_LEN] {
        &self.0
    }
}

impl FromStr for Recipient {
    type Err = Error;

    fn from_str(text: &str) -> Result<Self, Error> {
        bech32::decode(RECIPIENT_PREFIX, text)
            .map(|point| Self(*point))
            .ok_or(Error::KeyText)
    }
}

impl fmt::Display for Recipient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&bech32::encode(RECIPIENT_PREFIX, &Key::new(self.0)))
    }
}

impl fmt::Debug for Recipient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Recipient({self})")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const IDENTITY: &str =
        "AGE-SECRET-KEY-1GFPYYSJZGFPYYSJZGFPYYSJZGFPYYSJZGFPYYSJZGFPYYSJZGFPQ4EGAEX";
    const ODD_PADDING: &str =
        "AGE-SECRET-KEY-1GFPYYSJZGFPYYSJZGFPYYSJZGFPYYSJZGFPYYSJZGFPYYSJZGFPPG0UGY5";
    const RECIPIENT: &str = "age1zvkyg2lqzraa2lnjvqej32nkuu0ues2s82hzrye869xeexvn73equnujwj";

    #[test]
    fn the_keys_of_the_specification_are_read_and_written() {
        let identity: Identity = IDENTITY.parse().unwrap();
        assert_eq!(**identity.secret(), [0x42; KEY_LEN]);
        assert_eq!(*identity.to_text(), IDENTITY);
        assert_eq!(identity.recipient().to_string(), RECIPIENT);
        assert_eq!(RECIPIENT.parse::<Recipient>(), Ok(identity.recipient()));
        assert_eq!(format!("{identity:?}"), "Identity(***)");
    }

    #[test]
    fn a_generated_identity_survives_its_text() {
        let identity = Identity::generate().unwrap();
        let read: Identity = identity.to_text().parse().unwrap();
        assert_eq!(read.recipient(), identity.recipient());
        assert_ne!(
            Identity::generate().unwrap().recipient(),
            identity.recipient()
        );
    }

    #[test]
    fn a_text_that_is_not_exactly_a_key_is_refused() {
        for text in [
            "",
            "AGE-SECRET-KEY-1",
            RECIPIENT,
            &IDENTITY.to_lowercase(),
            &IDENTITY.replace("GFPYY", "gFPYY"),
            &IDENTITY.replace("4EGAEX", "4EGAEQ"),
            &IDENTITY[..IDENTITY.len() - 1],
            &format!("{IDENTITY}\n"),
            &format!(" {IDENTITY}"),
            ODD_PADDING,
        ] {
            assert_eq!(text.parse::<Identity>().unwrap_err(), Error::KeyText);
        }
        for text in [
            IDENTITY,
            &RECIPIENT.to_uppercase(),
            &RECIPIENT.replace("age1", "agf1"),
        ] {
            assert_eq!(text.parse::<Recipient>(), Err(Error::KeyText));
        }
    }
}
