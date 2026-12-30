use keel::prelude::*;
use keel::sdk::system::SecretCipher;
use keel::sdk::{serde_json, tokio};
use keel_vm_agent::ops::seed::{
    Hidden, KEYS_LIMIT, SeedPassword, SeedSecrets, public_key, user_data,
};
use rand::TryRng;
use rand::rngs::SysRng;
use sha_crypt::{PasswordHasher, ShaCrypt};

const KEY: &str = "vm.machine.error.key";
const KEYS: &str = "vm.machine.error.keys";
const USER_DATA: &str = "vm.machine.error.user_data";
const NO_ACCESS: &str = "vm.machine.error.no_access";
const PASSWORD: &str = "vm.machine.error.password";
const RANDOM: &str = "vm.machine.error.random";
const ALPHABET: &[u8; 56] = b"23456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnpqrstuvwxyz";
const FAIR: usize = 256 / ALPHABET.len() * ALPHABET.len();
const GROUPS: usize = 4;
const GROUP: usize = 4;
const SALT_BYTES: usize = 12;

pub(crate) struct Access<'a> {
    pub(crate) keys: Option<&'a Secret>,
    pub(crate) password_hash: Option<String>,
    pub(crate) ssh: Option<bool>,
    pub(crate) user_data: Option<&'a Secret>,
}

#[derive(Serialize, Deserialize)]
#[serde(crate = "keel::sdk::serde")]
pub(crate) struct Prepared {
    pub(crate) password: String,
    pub(crate) hash: String,
}

impl Access<'_> {
    pub(crate) fn secrets(self) -> Result<Secret> {
        let keys = self.keys.map(keys).transpose()?.unwrap_or_default();
        if keys.is_empty() && self.password_hash.is_none() {
            return Err(KeelError::validation(NO_ACCESS).field("keys"));
        }
        let ssh = self.ssh.unwrap_or(keys.is_empty());
        let script = self
            .user_data
            .map(Secret::expose)
            .filter(|text| !text.trim().is_empty());
        if script.is_some_and(|text| !user_data(text)) {
            return Err(KeelError::validation(USER_DATA).field("userData"));
        }
        let secrets = SeedSecrets {
            keys,
            password: self.password_hash.map(|hash| SeedPassword {
                hash: hash.into(),
                ssh,
            }),
            user_data: script.map(|text| text.to_owned().into()),
        };
        Ok(Secret::new(serde_json::to_string(&secrets)?))
    }
}

impl Prepared {
    pub(crate) async fn fresh() -> Result<Self> {
        let password = password()?;
        let hash = hash(password.clone()).await?;
        Ok(Self { password, hash })
    }

    pub(crate) fn seal(&self, cipher: &dyn SecretCipher) -> Result<String> {
        cipher.seal(&serde_json::to_vec(self)?)
    }

    pub(crate) fn open(cipher: &dyn SecretCipher, sealed: &str) -> Result<Self> {
        serde_json::from_slice(&cipher.open(sealed)?).map_err(|_| KeelError::internal(PASSWORD))
    }
}

pub(crate) fn random<const N: usize>() -> Result<[u8; N]> {
    let mut bytes = [0; N];
    SysRng
        .try_fill_bytes(&mut bytes)
        .map_err(|error| KeelError::internal(RANDOM).source(error))?;
    Ok(bytes)
}

fn keys(given: &Secret) -> Result<Vec<Hidden>> {
    let mut keys = Vec::new();
    for (place, line) in given.expose().lines().enumerate() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if !public_key(line) {
            return Err(KeelError::validation(KEY)
                .field("keys")
                .param("line", place + 1));
        }
        keys.push(Hidden::from(line.to_owned()));
    }
    if keys.len() > KEYS_LIMIT {
        return Err(KeelError::validation(KEYS)
            .field("keys")
            .param("max", KEYS_LIMIT));
    }
    Ok(keys)
}

fn password() -> Result<String> {
    let mut password = String::with_capacity(GROUPS * (GROUP + 1));
    for place in 0..GROUPS * GROUP {
        if place > 0 && place % GROUP == 0 {
            password.push('-');
        }
        password.push(loop {
            let [byte] = random()?;
            if let Some(letter) = letter(byte) {
                break letter;
            }
        });
    }
    Ok(password)
}

fn letter(byte: u8) -> Option<char> {
    let byte = usize::from(byte);
    (byte < FAIR).then(|| char::from(ALPHABET[byte % ALPHABET.len()]))
}

async fn hash(password: String) -> Result<String> {
    tokio::task::spawn_blocking(move || {
        let salt = random::<SALT_BYTES>()?;
        ShaCrypt::SHA512
            .hash_password_with_salt(password.as_bytes(), &salt)
            .map(|hash| hash.to_string())
            .map_err(|error| KeelError::internal(PASSWORD).param("detail", error.to_string()))
    })
    .await
    .map_err(|error| KeelError::internal(PASSWORD).source(error))?
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use sha_crypt::PasswordVerifier;

    use super::*;

    const KEY_LINE: &str =
        "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIAABAgMEBQYHCAkKCwwNDg8QERITFBUWFxgZGhscHR4f laptop";

    fn told(keys: &str, hash: Option<&str>, ssh: Option<bool>) -> Result<Value> {
        let secrets = Access {
            keys: Some(&Secret::new(keys)),
            password_hash: hash.map(str::to_owned),
            ssh,
            user_data: Some(&Secret::new(" \n")),
        }
        .secrets()?;
        Ok(serde_json::from_str(secrets.expose())?)
    }

    #[test]
    fn keys_are_read_line_by_line_and_a_broken_one_is_named_by_its_line_alone() {
        let secrets = told(&format!("\r\n{KEY_LINE}\r\n\r\n"), None, None).unwrap();
        assert_eq!(
            secrets,
            json!({ "keys": [KEY_LINE], "password": null, "userData": null })
        );
        let error = told(&format!("{KEY_LINE}\nssh-rsa secret"), None, None).unwrap_err();
        assert_eq!(error.key(), KEY);
        assert_eq!(error.field_path(), Some("keys"));
        assert_eq!(error.params()["line"], json!(2));
        assert!(!format!("{error:?}").contains("secret"), "{error:?}");
        let many = |count: usize| told(&format!("{KEY_LINE}\n").repeat(count), None, None);
        assert!(many(KEYS_LIMIT).is_ok());
        assert_eq!(many(KEYS_LIMIT + 1).unwrap_err().key(), KEYS);
        assert_eq!(told("\n", None, None).unwrap_err().key(), NO_ACCESS);
    }

    #[test]
    fn a_password_opens_ssh_by_itself_only_where_there_is_no_key() {
        for (keys, asked, ssh) in [
            ("", None, true),
            (KEY_LINE, None, false),
            (KEY_LINE, Some(true), true),
            ("", Some(false), false),
        ] {
            let secrets = told(keys, Some("$6$salt$hash"), asked).unwrap();
            assert_eq!(secrets["password"]["ssh"], json!(ssh), "{keys} {asked:?}");
        }
    }

    #[test]
    fn every_letter_of_a_password_is_as_likely_as_any_other() {
        let mut met: HashMap<char, usize> = HashMap::new();
        for letter in (0..=u8::MAX).filter_map(letter) {
            *met.entry(letter).or_default() += 1;
        }
        assert_eq!(met.len(), ALPHABET.len());
        assert!(met.values().all(|times| *times == 256 / ALPHABET.len()));
        assert!("0Oo1lI".chars().all(|letter| !met.contains_key(&letter)));
    }

    #[tokio::test]
    async fn a_password_is_four_groups_of_four_and_its_hash_is_one_the_node_takes() {
        let made = Prepared::fresh().await.unwrap();
        let groups: Vec<&str> = made.password.split('-').collect();
        assert_eq!(groups.len(), GROUPS);
        assert!(groups.iter().all(|group| group.len() == GROUP));
        assert!(made.hash.starts_with("$6$"));
        ShaCrypt::SHA512
            .verify_password(made.password.as_bytes(), made.hash.as_str())
            .unwrap();
    }
}
