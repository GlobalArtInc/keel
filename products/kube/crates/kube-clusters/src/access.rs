use std::collections::BTreeSet;
use std::{fmt, io};

use keel::prelude::*;
use keel::sdk::serde::Deserializer;
use keel::sdk::serde_json;
use keel::sdk::system::SecretCipher;
use keel_kube_client::account;
use keel_kube_client::{
    Authority, Client, Credential, Error, Namespace, Scope, SecretBytes, SecretText,
};

use crate::address::{self, Address, Fault};
use crate::cluster;

const TOKEN: &str = "token";
const CERTIFICATE: &str = "certificate";
const ERROR_CREDENTIAL: &str = "kube.cluster.error.credential";
const WAITING: &str = "kube.object.action.waiting";
const FOREIGN: &str = "kube.object.action.foreign";
const OF_ADMISSION: [&str; 2] = ["denied the request", "denied request"];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "lowercase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "ClusterRights",
    rename_all = "lowercase"
)]
pub(crate) enum Rights {
    View,
    Work,
    Full,
}

impl Rights {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::View => "view",
            Self::Work => "work",
            Self::Full => "full",
        }
    }

    pub(crate) fn account(self) -> account::Level {
        match self {
            Self::View => account::Level::View,
            Self::Work => account::Level::Work,
            Self::Full => account::Level::Full,
        }
    }

    fn stored(text: &str) -> Option<Self> {
        [Self::View, Self::Work, Self::Full]
            .into_iter()
            .find(|rights| rights.as_str() == text)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Refused {
    Keyless,
    Sealed,
    Stored,
    Unusable,
    Address(Fault),
}

impl Refused {
    pub(crate) fn key(self) -> &'static str {
        match self {
            Self::Keyless | Self::Sealed | Self::Stored | Self::Unusable => ERROR_CREDENTIAL,
            Self::Address(fault) => fault.key(),
        }
    }

    fn text(self) -> &'static str {
        match self {
            Self::Keyless => "no key is stored",
            Self::Sealed => "the stored key cannot be opened",
            Self::Stored => "the stored connection is not valid",
            Self::Unusable => "the stored key cannot be used",
            Self::Address(Fault::Unresolved) => "the stored address does not resolve",
            Self::Address(_) => "the stored address is not allowed",
        }
    }
}

impl fmt::Display for Refused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.text())
    }
}

impl std::error::Error for Refused {}

impl From<Refused> for KeelError {
    fn from(refused: Refused) -> Self {
        KeelError::unavailable(refused.key()).source(refused)
    }
}

#[derive(Serialize)]
#[serde(crate = "keel::sdk::serde")]
struct Sealing<'a> {
    kind: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    token: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cert: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    key: Option<&'a str>,
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde", deny_unknown_fields)]
struct Opened {
    kind: String,
    #[serde(default, deserialize_with = "secret")]
    token: Option<SecretText>,
    cert: Option<String>,
    #[serde(default, deserialize_with = "secret")]
    key: Option<SecretText>,
}

fn secret<'de, D: Deserializer<'de>>(from: D) -> Result<Option<SecretText>, D::Error> {
    Ok(Option::<String>::deserialize(from)?.map(SecretText::new))
}

struct Length(usize);

impl io::Write for Length {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0 += bytes.len();
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

pub(crate) fn seal(credential: &Credential, cipher: &dyn SecretCipher) -> Result<String> {
    let sealing = match credential {
        Credential::Token(token) => Sealing {
            kind: TOKEN,
            token: Some(token.expose()),
            cert: None,
            key: None,
        },
        Credential::ClientCertificate { cert, key } => Sealing {
            kind: CERTIFICATE,
            token: None,
            cert: Some(cert),
            key: Some(key.expose()),
        },
    };
    let broken = |_: serde_json::Error| KeelError::internal(ERROR_CREDENTIAL);
    let mut length = Length(0);
    serde_json::to_writer(&mut length, &sealing).map_err(broken)?;
    let mut plain = Vec::with_capacity(length.0);
    let written = serde_json::to_writer(&mut plain, &sealing);
    let plain = SecretBytes::from(plain);
    written.map_err(broken)?;
    cipher.seal(plain.expose())
}

pub(crate) fn authority(row: &cluster::Model) -> Result<Authority, Refused> {
    Authority::from_pem(&row.authority).map_err(|_| Refused::Stored)
}

pub(crate) fn same_authority(row: &cluster::Model, given: &Authority) -> Option<Authority> {
    authority(row)
        .ok()
        .filter(|stored| stored.holds_the_same(given))
}

pub(crate) fn unseal(
    row: &cluster::Model,
    cipher: &dyn SecretCipher,
) -> Result<Credential, Refused> {
    let sealed = row.credential_sealed.as_deref().ok_or(Refused::Keyless)?;
    let plain = cipher
        .open(sealed)
        .map(SecretBytes::from)
        .map_err(|_| Refused::Sealed)?;
    let opened: Opened = serde_json::from_slice(plain.expose()).map_err(|_| Refused::Sealed)?;
    match (opened.kind.as_str(), opened.token, opened.cert, opened.key) {
        (TOKEN, Some(token), None, None) => Ok(Credential::Token(token)),
        (CERTIFICATE, None, Some(cert), Some(key)) => {
            Ok(Credential::ClientCertificate { cert, key })
        }
        _ => Err(Refused::Sealed),
    }
}

pub(crate) async fn client(
    row: &cluster::Model,
    cipher: &dyn SecretCipher,
    panel: Option<&Address>,
) -> Result<Client, Refused> {
    let address = Address::parse(&row.server).map_err(|_| Refused::Stored)?;
    let authority = authority(row)?;
    let credential = unseal(row, cipher)?;
    let server = address::verify(&address, panel)
        .await
        .map_err(Refused::Address)?;
    Client::new(server, &authority, credential).map_err(|_| Refused::Unusable)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Granted {
    pub rights: Rights,
    pub scope: Scope,
    pub secrets: bool,
}

impl Granted {
    pub(crate) fn stored(row: &cluster::Model) -> Result<Self, Refused> {
        let rights = Rights::stored(&row.access).ok_or(Refused::Stored)?;
        let scope = match row.namespaces.as_ref().filter(|listed| !listed.is_null()) {
            None => Scope::All,
            Some(listed) => Scope::Named(named(listed).ok_or(Refused::Stored)?),
        };
        Ok(Self {
            rights,
            scope,
            secrets: row.secrets,
        })
    }

    pub(crate) fn reading(&self) -> Scope {
        match self.rights {
            Rights::View => self.scope.clone(),
            Rights::Work | Rights::Full => Scope::All,
        }
    }

    pub(crate) fn secrets(&self) -> Option<Scope> {
        self.secrets.then(|| self.scope.clone())
    }

    pub(crate) fn namespaces(&self) -> Vec<String> {
        match &self.scope {
            Scope::All => Vec::new(),
            Scope::Named(names) => names.iter().map(ToString::to_string).collect(),
        }
    }
}

pub(crate) fn withheld(row: &cluster::Model) -> &'static str {
    if row.own_account { WAITING } else { FOREIGN }
}

pub(crate) fn is_withheld(error: &Error) -> bool {
    match error {
        Error::Forbidden { verb, text, .. } => {
            text.contains(&format!("cannot {verb} resource"))
                && !OF_ADMISSION.iter().any(|words| text.contains(words))
        }
        _ => false,
    }
}

fn named(listed: &Value) -> Option<BTreeSet<Namespace>> {
    let names: Option<BTreeSet<Namespace>> = listed
        .as_array()?
        .iter()
        .map(|name| Namespace::parse(name.as_str()?).ok())
        .collect();
    names.filter(|names| !names.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECRET: &str = "eyJhbGciOiJSUzI1NiJ9.c2VjcmV0.signature";

    struct Turned;

    impl SecretCipher for Turned {
        fn seal(&self, plaintext: &[u8]) -> Result<String> {
            let turned = plaintext.iter().map(|byte| format!("{:02x}", !byte));
            Ok(turned.collect())
        }

        fn open(&self, sealed: &str) -> Result<Vec<u8>> {
            let pairs = sealed.as_bytes().chunks(2);
            pairs
                .map(|pair| {
                    let pair = std::str::from_utf8(pair).ok()?;
                    u8::from_str_radix(pair, 16).ok().map(|byte| !byte)
                })
                .collect::<Option<_>>()
                .ok_or_else(|| KeelError::internal("keel.error.internal"))
        }
    }

    fn row(sealed: Option<String>) -> cluster::Model {
        cluster::Model {
            credential_sealed: sealed,
            namespaces: Some(json!(["shop"])),
            ..cluster::sample("work")
        }
    }

    #[test]
    fn one_seal_holds_a_token_or_a_certificate_with_its_key_and_says_which() {
        let token = Credential::Token(SecretText::new(SECRET));
        let sealed = seal(&token, &Turned).expect("a seal");
        assert!(matches!(
            unseal(&row(Some(sealed)), &Turned),
            Ok(Credential::Token(token)) if token.expose() == SECRET
        ));

        let certificate = Credential::ClientCertificate {
            cert: "CERTIFICATE\n".to_owned(),
            key: SecretText::new(SECRET),
        };
        let sealed = seal(&certificate, &Turned).expect("a seal");
        assert!(matches!(
            unseal(&row(Some(sealed)), &Turned),
            Ok(Credential::ClientCertificate { cert, key })
                if cert == "CERTIFICATE\n" && key.expose() == SECRET
        ));
    }

    #[test]
    fn a_stored_key_that_cannot_be_used_is_refused_without_its_text() {
        let wrap = |plain: Value| Turned.seal(plain.to_string().as_bytes()).ok();
        for (sealed, expected) in [
            (None, Refused::Keyless),
            (Some("no".to_owned()), Refused::Sealed),
            (wrap(json!(SECRET)), Refused::Sealed),
            (
                wrap(json!({ "kind": "password", "token": SECRET })),
                Refused::Sealed,
            ),
            (
                wrap(json!({ "kind": "token", "token": SECRET, "key": SECRET })),
                Refused::Sealed,
            ),
        ] {
            let refused = unseal(&row(sealed), &Turned).expect_err("a refusal");
            assert_eq!(refused, expected);
            let error = KeelError::from(refused);
            assert!(!format!("{refused} {refused:?} {error} {error:?}").contains(SECRET));
        }
    }

    #[test]
    fn only_a_refusal_for_a_missing_right_is_told_as_one() {
        let forbidden = |text: &str| Error::Forbidden {
            verb: "patch",
            resource: "deployments/scale.apps".to_owned(),
            namespace: Some("shop".to_owned()),
            text: text.to_owned(),
        };
        let missing = r#"deployments.apps "web" is forbidden: User "keel" cannot patch resource "deployments/scale" in API group "apps" in the namespace "shop""#;
        let unsent = Error::Unsent(Box::new(forbidden(missing)));
        for (error, expected) in [
            (forbidden(missing), true),
            (forbidden("exceeded quota: small"), false),
            (
                forbidden(&format!(
                    r#"admission webhook "rules.example.com" denied the request: {missing}"#
                )),
                false,
            ),
            (
                forbidden(&format!(
                    "ValidatingAdmissionPolicy 'rules' with binding 'all' denied request: {missing}"
                )),
                false,
            ),
            (
                forbidden("User \"keel\" cannot get resource \"pods\""),
                false,
            ),
            (unsent, false),
            (Error::Timeout { sent: true }, false),
        ] {
            assert_eq!(is_withheld(&error), expected, "{error:?}");
        }
        let own = cluster::Model {
            own_account: true,
            ..row(None)
        };
        assert_eq!([withheld(&own), withheld(&row(None))], [WAITING, FOREIGN]);
    }

    #[test]
    fn stored_namespaces_that_are_not_understood_never_widen_to_the_whole_cluster() {
        let granted = Granted::stored(&row(None)).expect("the rights");
        assert_eq!(granted.namespaces(), ["shop"]);
        assert_eq!(granted.reading(), Scope::All);
        assert_eq!(granted.secrets(), None);
        for listed in [json!([]), json!("shop"), json!(["Shop"]), json!([1])] {
            let row = cluster::Model {
                namespaces: Some(listed),
                ..row(None)
            };
            assert_eq!(Granted::stored(&row), Err(Refused::Stored));
        }
    }
}
