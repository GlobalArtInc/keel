use std::error::Error as StdError;
use std::str;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use keel_age::{Identity, seal_with_passphrase};
use keel_sdk::chrono::{DateTime, Utc};
use keel_sdk::prelude::*;
use keel_sdk::sea_orm::{ActiveModelTrait, Set};
use keel_sdk::system::SecretCipher;
use tokio::sync::Mutex;
use tokio::task;
use zeroize::Zeroizing;

use super::ID_MAX;
use super::key::{ActiveModel, Model};

pub(super) const PASSWORD_MIN: usize = 12;
pub(super) const PASSWORD_MAX: usize = 1 << 10;
const ERROR_PASSWORD: &str = "backup.storage.error.password";
const ERROR_UNSAVED: &str = "backup.storage.error.unsaved";
const ERROR_KEY_SEALED: &str = "backup.storage.error.key_sealed";

static SCRYPT: Mutex<()> = Mutex::const_new(());

pub(super) struct Sealed {
    pub key_id: String,
    pub file: Vec<u8>,
    identity: String,
}

impl Sealed {
    pub(super) async fn fresh(cipher: &dyn SecretCipher, password: &Secret) -> Result<Self> {
        let identity = Identity::generate().map_err(internal)?;
        Self::under(Id::generate().to_string(), &identity, cipher, password).await
    }

    pub(super) async fn again(
        key: &Model,
        cipher: &dyn SecretCipher,
        password: &Secret,
    ) -> Result<Self> {
        let identity = opened(cipher, &key.identity_sealed)?;
        Self::under(key.key_id.clone(), &identity, cipher, password).await
    }

    async fn under(
        key_id: String,
        identity: &Identity,
        cipher: &dyn SecretCipher,
        password: &Secret,
    ) -> Result<Self> {
        Ok(Self {
            key_id,
            file: wrapped(identity, password).await?,
            identity: cipher.seal(identity.to_text().as_bytes())?,
        })
    }

    pub(super) fn told(&self) -> Value {
        json!({
            "keyId": self.key_id,
            "identity": self.identity,
            "file": STANDARD.encode(&self.file),
        })
    }
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel_sdk::schemars",
    rename = "BackupStorageKey",
    rename_all = "camelCase"
)]
pub(super) struct Told {
    #[schemars(length(min = 1, max = ID_MAX))]
    pub key_id: String,
    #[schemars(extend("x-keel" = json!({ "secret": true })))]
    identity: Secret,
    #[schemars(extend("x-keel" = json!({ "secret": true })))]
    file: Secret,
}

impl Told {
    pub(super) fn file(&self) -> Result<Vec<u8>> {
        STANDARD.decode(self.file.expose()).map_err(internal)
    }

    pub(super) async fn insert(&self, tx: &Db, storage_id: &str, now: DateTime<Utc>) -> Result<()> {
        ActiveModel {
            key_id: Set(self.key_id.clone()),
            storage_id: Set(storage_id.to_owned()),
            identity_sealed: Set(self.identity.expose().to_owned()),
            file: Set(self.file()?),
            created_at: Set(now),
            retired_at: Set(None),
        }
        .insert(tx)
        .await?;
        Ok(())
    }
}

pub(super) fn accepted(password: Option<&Secret>, saved: bool) -> Result<&Secret> {
    let password = password
        .filter(|password| {
            let text = password.expose();
            text.chars().count() >= PASSWORD_MIN
                && text.len() <= PASSWORD_MAX
                && !text.chars().any(char::is_control)
        })
        .ok_or_else(|| KeelError::validation(ERROR_PASSWORD).field("password"))?;
    if saved {
        Ok(password)
    } else {
        Err(KeelError::validation(ERROR_UNSAVED).field("saved"))
    }
}

async fn wrapped(identity: &Identity, password: &Secret) -> Result<Vec<u8>> {
    let turn = SCRYPT.lock().await;
    let text = identity.to_text();
    let password = Zeroizing::new(password.expose().to_owned());
    task::spawn_blocking(move || {
        let _turn = turn;
        seal_with_passphrase(text.as_bytes(), &password)
    })
    .await
    .map_err(internal)?
    .map_err(internal)
}

fn opened(cipher: &dyn SecretCipher, sealed: &str) -> Result<Identity> {
    let text = cipher.open(sealed).map(Zeroizing::new).map_err(unread)?;
    str::from_utf8(&text)
        .map_err(unread)?
        .parse::<Identity>()
        .map_err(unread)
}

fn unread(error: impl StdError + Send + Sync + 'static) -> KeelError {
    KeelError::unavailable(ERROR_KEY_SEALED).source(error)
}

fn internal(error: impl StdError + Send + Sync + 'static) -> KeelError {
    KeelError::internal("keel.error.internal").source(error)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_password_is_counted_in_characters_and_has_to_be_saved() {
        let told = |password: &str, saved: bool| {
            accepted(Some(&Secret::new(password)), saved)
                .map(|_| ())
                .map_err(|error| error.key().to_owned())
        };
        for good in ["twelve signs", &"д".repeat(12), &"d".repeat(1 << 10)] {
            assert_eq!(told(good, true), Ok(()));
            assert_eq!(told(good, false), Err(ERROR_UNSAVED.to_owned()));
        }
        for bad in [
            "",
            "eleven sign",
            &"д".repeat(11),
            &"д".repeat(513),
            &"d".repeat((1 << 10) + 1),
            "a line that breaks\n",
        ] {
            assert_eq!(told(bad, true), Err(ERROR_PASSWORD.to_owned()), "{bad:?}");
        }
        assert!(accepted(None, true).is_err());
    }
}
