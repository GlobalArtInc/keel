use keel_sdk::serde_json::{self, Value, json};
use keel_sdk::system::SecretCipher;
use keel_sdk::types::ErrorCode;
use keel_sdk::{KeelError, Result, Secret};

use super::super::entity::method;
use super::{Address, passkey_host};

const METHOD_MEMBER: &str = "m";
const SECRET_MEMBER: &str = "s";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Google,
    Microsoft,
    Apple,
    Facebook,
    Github,
    Gitlab,
    Oidc,
}

impl Kind {
    pub const ALL: [Kind; 7] = [
        Kind::Google,
        Kind::Microsoft,
        Kind::Apple,
        Kind::Facebook,
        Kind::Github,
        Kind::Gitlab,
        Kind::Oidc,
    ];

    pub fn named(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.as_str() == name)
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Kind::Google => "google",
            Kind::Microsoft => "microsoft",
            Kind::Apple => "apple",
            Kind::Facebook => "facebook",
            Kind::Github => "github",
            Kind::Gitlab => "gitlab",
            Kind::Oidc => "oidc",
        }
    }

    pub const fn brand(self) -> Option<&'static str> {
        match self {
            Kind::Google => Some("Google"),
            Kind::Microsoft => Some("Microsoft"),
            Kind::Apple => Some("Apple"),
            Kind::Facebook => Some("Facebook"),
            Kind::Github => Some("GitHub"),
            Kind::Gitlab => Some("GitLab"),
            Kind::Oidc => None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Settings {
    pub id: String,
    pub kind: Kind,
    pub name: String,
    pub revision: i64,
    pub issuer: Option<String>,
    pub tenant: Option<String>,
    pub client_id: String,
    pub secret: Secret,
    pub team_id: Option<String>,
    pub key_id: Option<String>,
    pub group: Option<String>,
}

pub fn seal(cipher: &dyn SecretCipher, method: &str, secret: &Secret) -> Result<String> {
    let bound = json!({ METHOD_MEMBER: method, SECRET_MEMBER: secret.expose() });
    cipher.seal(bound.to_string().as_bytes())
}

pub fn read(row: &method::Model, cipher: &dyn SecretCipher) -> Result<Settings> {
    let kind = Kind::named(&row.kind).ok_or_else(|| incomplete(row))?;
    let name = kind.brand().or(row.name.as_deref());
    Ok(Settings {
        id: row.id.clone(),
        kind,
        name: name.ok_or_else(|| incomplete(row))?.to_owned(),
        revision: row.revision,
        issuer: row.issuer.clone(),
        tenant: row.tenant.clone(),
        client_id: row.client_id.clone().ok_or_else(|| incomplete(row))?,
        secret: opened(row, cipher)?,
        team_id: row.team_id.clone(),
        key_id: row.key_id.clone(),
        group: row.group_name.clone(),
    })
}

pub fn usable(row: &method::Model, address: Option<&Address>, cipher: &dyn SecretCipher) -> bool {
    match row.kind.as_str() {
        "password" => true,
        "passkey" => address.is_some_and(|address| passkey_host(address).is_ok()),
        _ => address.is_some() && opened(row, cipher).is_ok(),
    }
}

fn opened(row: &method::Model, cipher: &dyn SecretCipher) -> Result<Secret> {
    let refused = || KeelError::validation("auth.error.method_secret");
    let sealed = row.secret.as_deref().ok_or_else(refused)?;
    let bytes = cipher
        .open(sealed)
        .map_err(|error| refused().source(error))?;
    let bound: Value = serde_json::from_slice(&bytes).map_err(|_| refused())?;
    let member = |name: &str| bound.get(name).and_then(Value::as_str);
    if member(METHOD_MEMBER) != Some(row.id.as_str()) {
        return Err(refused());
    }
    member(SECRET_MEMBER).map(Secret::new).ok_or_else(refused)
}

fn incomplete(row: &method::Model) -> KeelError {
    KeelError::new(ErrorCode::Internal)
        .param("method", row.id.as_str())
        .param("kind", row.kind.as_str())
}

#[cfg(test)]
impl Settings {
    pub fn sample(kind: Kind, issuer: Option<&str>) -> Self {
        Self {
            id: kind.as_str().to_owned(),
            kind,
            name: kind.brand().unwrap_or("Staff").to_owned(),
            revision: 1,
            issuer: issuer.map(str::to_owned),
            tenant: None,
            client_id: "client-1".to_owned(),
            secret: Secret::new(super::idp::SECRET),
            team_id: Some("TEAM000001".to_owned()),
            key_id: Some("KEY0000001".to_owned()),
            group: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use base64::Engine;
    use base64::engine::general_purpose::STANDARD;
    use keel_sdk::chrono::DateTime;

    use super::*;

    struct Plain;

    impl SecretCipher for Plain {
        fn seal(&self, plaintext: &[u8]) -> Result<String> {
            Ok(STANDARD.encode(plaintext))
        }

        fn open(&self, sealed: &str) -> Result<Vec<u8>> {
            STANDARD
                .decode(sealed)
                .map_err(|_| KeelError::new(ErrorCode::Internal))
        }
    }

    fn row(kind: &str, sealed: Option<String>) -> method::Model {
        method::Model {
            id: kind.to_owned(),
            kind: kind.to_owned(),
            name: None,
            enabled: true,
            revision: 7,
            issuer: None,
            tenant: None,
            client_id: Some("client-1".to_owned()),
            secret: sealed,
            team_id: None,
            key_id: None,
            group_name: None,
            create_login: false,
            new_account_id: None,
            new_level: None,
            trust_factor: false,
            created_at: DateTime::UNIX_EPOCH,
            updated_at: DateTime::UNIX_EPOCH,
        }
    }

    fn refusal(row: &method::Model) -> String {
        let error = read(row, &Plain).expect_err("a refusal");
        assert!(!format!("{error:?}{error}").contains("hush"));
        error.key().to_owned()
    }

    #[test]
    fn a_secret_opens_only_in_the_row_it_was_sealed_for_and_is_never_printed() {
        let sealed = seal(&Plain, "gitlab", &Secret::new("hush")).expect("a sealed secret");
        let read = read(&row("gitlab", Some(sealed.clone())), &Plain).expect("the settings");
        assert_eq!(read.secret.expose(), "hush");
        assert_eq!((read.name.as_str(), read.revision), ("GitLab", 7));
        assert!(!format!("{read:?}").contains("hush"));
        for sealed in [
            Some(sealed),
            Some("hush, not a ciphertext".to_owned()),
            Some(STANDARD.encode("\"hush\"")),
            Some(STANDARD.encode(r#"{"m":"google","s":["hush"]}"#)),
            None,
        ] {
            assert_eq!(refusal(&row("google", sealed)), "auth.error.method_secret");
        }
    }

    #[test]
    fn a_method_is_usable_only_with_what_its_kind_needs() {
        let shell = |url: &str| super::super::address(url).expect("an address");
        let (named, numbered) = (shell("https://panel.example"), shell("https://192.0.2.7"));
        let usable = |row: &method::Model, address| usable(row, address, &Plain);
        let password = row("password", None);
        assert!(usable(&password, None));
        let passkey = row("passkey", None);
        assert!(usable(&passkey, Some(&named)));
        assert!(!usable(&passkey, Some(&numbered)) && !usable(&passkey, None));
        let google = row("google", seal(&Plain, "google", &Secret::new("hush")).ok());
        assert!(usable(&google, Some(&numbered)));
        assert!(!usable(&google, None));
        assert!(!usable(
            &row("google", Some("hush".to_owned())),
            Some(&named)
        ));
        assert!(!usable(&row("google", None), Some(&named)));
    }

    #[test]
    fn a_row_that_is_no_outside_service_has_no_settings() {
        let sealed = |id: &str| seal(&Plain, id, &Secret::new("hush")).ok();
        assert_eq!(
            refusal(&row("password", sealed("password"))),
            ErrorCode::Internal.key()
        );
        assert_eq!(
            refusal(&row("oidc", sealed("oidc"))),
            ErrorCode::Internal.key()
        );
        let mut named = row("oidc", sealed("oidc"));
        named.name = Some("Staff".to_owned());
        assert_eq!(read(&named, &Plain).expect("the settings").name, "Staff");
        named.client_id = None;
        assert_eq!(refusal(&named), ErrorCode::Internal.key());
    }
}
