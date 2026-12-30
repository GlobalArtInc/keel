use std::collections::BTreeMap;

use keel::prelude::*;
use keel::sdk::serde_json;
use keel::sdk::system::SecretCipher;
use rand::TryRng;
use rand::rngs::SysRng;

use crate::manifest::{App, Origin};

const ALPHABET: &[u8; 62] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
const FAIR: u8 = 248;
const NOT_MADE: &str = "containers.app.error.secrets";

pub(crate) struct Made {
    pub(crate) admin: Option<String>,
    pub(crate) secrets: String,
}

pub(crate) fn make(app: &App, cipher: &dyn SecretCipher) -> Result<Made> {
    let mut admin = BTreeMap::new();
    let mut others = BTreeMap::new();
    for (name, variable) in &app.variables {
        if let Origin::Generated {
            length,
            shown_to_admin,
        } = variable.origin
        {
            let place = if shown_to_admin {
                &mut admin
            } else {
                &mut others
            };
            place.insert(name.clone(), random(length)?);
        }
    }
    let admin = (!admin.is_empty()).then(|| sealed(&admin, cipher));
    Ok(Made {
        admin: admin.transpose()?,
        secrets: sealed(&others, cipher)?,
    })
}

pub(crate) fn opened(text: &str, cipher: &dyn SecretCipher) -> Result<BTreeMap<String, String>> {
    let plain = cipher.open(text)?;
    serde_json::from_slice(&plain).map_err(|_| KeelError::internal(NOT_MADE))
}

fn sealed(values: &BTreeMap<String, String>, cipher: &dyn SecretCipher) -> Result<String> {
    cipher.seal(&serde_json::to_vec(values)?)
}

fn random(length: usize) -> Result<String> {
    let mut made = String::with_capacity(length);
    let mut bytes = [0_u8; 64];
    while made.len() < length {
        SysRng
            .try_fill_bytes(&mut bytes)
            .map_err(|error| KeelError::internal(NOT_MADE).source(error))?;
        let fair = bytes.iter().filter(|byte| **byte < FAIR);
        let letters = fair.map(|byte| char::from(ALPHABET[usize::from(*byte) % ALPHABET.len()]));
        made.extend(letters.take(length - made.len()));
    }
    Ok(made)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shipped::catalog;

    struct Backwards;

    impl SecretCipher for Backwards {
        fn seal(&self, plaintext: &[u8]) -> Result<String> {
            Ok(String::from_utf8_lossy(plaintext).chars().rev().collect())
        }

        fn open(&self, sealed: &str) -> Result<Vec<u8>> {
            Ok(sealed.chars().rev().collect::<String>().into_bytes())
        }
    }

    #[test]
    fn every_secret_has_its_length_and_only_letters_and_digits_and_the_admin_one_is_apart() {
        for app in catalog().apps {
            let made = make(&app, &Backwards).expect("the secrets");
            let again = make(&app, &Backwards).expect("the secrets");
            let admin = made.admin.expect("a password of the administrator");
            assert_ne!(Some(&admin), again.admin.as_ref());
            let admin = opened(&admin, &Backwards).expect("the password");
            let others = opened(&made.secrets, &Backwards).expect("the others");
            assert_eq!(admin.len(), 1);
            for (name, variable) in &app.variables {
                let Origin::Generated {
                    length,
                    shown_to_admin,
                } = variable.origin
                else {
                    assert!(!admin.contains_key(name) && !others.contains_key(name));
                    continue;
                };
                let place = if shown_to_admin { &admin } else { &others };
                let value = &place[name];
                assert_eq!(value.len(), length, "{name}");
                assert!(value.bytes().all(|byte| byte.is_ascii_alphanumeric()));
            }
        }
    }
}
