use base64::Engine;
use curve25519_dalek::MontgomeryPoint;
use scrypt::{Params, scrypt};
use zeroize::Zeroizing;

use crate::crypto::{BASE64, FileKey, KEY_LEN, Key, derive, random, unwrap};
use crate::header::{Stanza, decode};
use crate::{Error, Identity, Recipient};

const X25519: &str = "X25519";
const X25519_INFO: &[u8] = b"age-encryption.org/v1/X25519";
const SCRYPT: &str = "scrypt";
const SCRYPT_SALT: &[u8] = b"age-encryption.org/v1/scrypt";
const SALT_LEN: usize = 16;
const COST: u8 = 16;
const MAX_COST: u8 = 18;

pub(crate) struct Wrapping {
    pub(crate) arguments: String,
    pub(crate) key: Key,
}

pub(crate) enum Secret {
    Identity(Identity),
    Passphrase(Zeroizing<String>),
}

// https://c2sp.org/age#x25519-recipient-stanza
pub(crate) fn to_recipient(recipient: &Recipient) -> Result<Wrapping, Error> {
    let ephemeral = random::<KEY_LEN>()?;
    let share = MontgomeryPoint::mul_base_clamped(*ephemeral).to_bytes();
    let key = agree(&ephemeral, recipient.as_bytes(), &share, recipient).ok_or(Error::Recipient)?;
    Ok(Wrapping {
        arguments: format!("{X25519} {}", BASE64.encode(share)),
        key,
    })
}

// https://c2sp.org/age#scrypt-recipient-stanza
pub(crate) fn to_passphrase(passphrase: &str) -> Result<Wrapping, Error> {
    if passphrase.is_empty() {
        return Err(Error::EmptyPassphrase);
    }
    let salt = random::<SALT_LEN>()?;
    Ok(Wrapping {
        arguments: format!("{SCRYPT} {} {COST}", BASE64.encode(*salt)),
        key: stretch(passphrase, &salt, COST),
    })
}

pub(crate) fn file_key(secret: &Secret, stanzas: &[Stanza]) -> Result<FileKey, Error> {
    let stanzas: Vec<_> = stanzas
        .iter()
        .map(|stanza| (stanza.arguments(), stanza))
        .collect();
    let locked = stanzas
        .iter()
        .find(|(arguments, _)| arguments.first() == Some(&SCRYPT));
    if locked.is_some() && stanzas.len() > 1 {
        return Err(Error::Header);
    }
    match (secret, locked) {
        (Secret::Identity(identity), None) => with_identity(identity, &stanzas),
        (Secret::Passphrase(passphrase), Some((arguments, stanza))) => {
            with_passphrase(passphrase, arguments, stanza)
        }
        _ => Err(Error::NoMatch),
    }
}

fn with_identity(identity: &Identity, stanzas: &[(Vec<&str>, &Stanza)]) -> Result<FileKey, Error> {
    let mut ours = Vec::new();
    for (arguments, stanza) in stanzas {
        match arguments[..] {
            [X25519, share] => ours.push((decode::<KEY_LEN>(share)?, stanza.wrapped()?)),
            [X25519, ..] => return Err(Error::Header),
            _ => {}
        }
    }
    let recipient = identity.recipient();
    for (share, wrapped) in ours {
        let key = agree(identity.secret(), &share, &share, &recipient).ok_or(Error::Header)?;
        if let Some(file_key) = unwrap(&key, wrapped) {
            return Ok(file_key);
        }
    }
    Err(Error::NoMatch)
}

fn with_passphrase(
    passphrase: &str,
    arguments: &[&str],
    stanza: &Stanza,
) -> Result<FileKey, Error> {
    let [_, salt, cost] = arguments else {
        return Err(Error::Header);
    };
    let salt = decode::<SALT_LEN>(salt)?;
    let cost = read_cost(cost)?;
    let wrapped = stanza.wrapped()?;
    unwrap(&stretch(passphrase, &salt, cost), wrapped).ok_or(Error::NoMatch)
}

fn read_cost(text: &str) -> Result<u8, Error> {
    if text.starts_with('0') || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(Error::Header);
    }
    match text.parse::<u8>() {
        Ok(cost) if cost <= MAX_COST => Ok(cost),
        _ => Err(Error::TooCostly),
    }
}

fn agree(
    secret: &Key,
    point: &[u8; KEY_LEN],
    share: &[u8; KEY_LEN],
    recipient: &Recipient,
) -> Option<Key> {
    let shared = Zeroizing::new(MontgomeryPoint(*point).mul_clamped(**secret));
    if shared.as_bytes().iter().fold(0u8, |all, byte| all | byte) == 0 {
        return None;
    }
    let salt = [*share, *recipient.as_bytes()].concat();
    Some(derive(shared.as_bytes(), &salt, X25519_INFO))
}

fn stretch(passphrase: &str, salt: &[u8; SALT_LEN], cost: u8) -> Key {
    let params = Params::new(cost, 8, 1).expect("the cost is at most 18");
    let salt = [SCRYPT_SALT, salt].concat();
    let mut key = Key::new([0; KEY_LEN]);
    scrypt(passphrase.as_bytes(), &salt, &params, &mut key[..]).expect("scrypt gives 32 bytes");
    key
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_cost_of_a_passphrase_is_a_plain_number_up_to_18() {
        assert_eq!(read_cost("1"), Ok(1));
        assert_eq!(read_cost("18"), Ok(18));
        for text in ["19", "255", "256", "99999999999999999999"] {
            assert_eq!(read_cost(text), Err(Error::TooCostly));
        }
        for text in ["0", "016", "+16", "-16", "16 ", "1e1", "0x10"] {
            assert_eq!(read_cost(text), Err(Error::Header));
        }
    }

    #[test]
    fn a_recipient_that_gives_no_secret_is_refused() {
        let nobody = bech32_of([0; KEY_LEN]);
        assert_eq!(to_recipient(&nobody).err(), Some(Error::Recipient));
    }

    fn bech32_of(point: [u8; KEY_LEN]) -> Recipient {
        crate::bech32::encode("age", &Key::new(point))
            .parse()
            .unwrap()
    }
}
