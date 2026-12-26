use std::collections::BTreeSet;

use keel::prelude::*;
use keel::sdk::schemars::schema_for;
use keel::sdk::system::SecretCipher;
use keel_kube_client::kubeconfig::{self, Context as FileContext};
use keel_kube_client::{
    Authority, Client, Credential, Error, Names, Namespace, Pinned, Scope, Server, account,
};

use crate::access::{self, Granted, Rights};
use crate::address::Address;
use crate::cluster;

const SERVER_MAX: usize = 300;
const CONTEXT_MAX: usize = 253;
const NAMESPACES_MAX: usize = 100;
const DOCUMENT_MAX: usize = 256 << 10;
const ERROR_NAMESPACE: &str = "kube.cluster.error.namespace";
const ERROR_FIELD: &str = "kube.cluster.error.field";
const ERROR_MISSING: &str = "kube.cluster.error.missing";
const ERROR_CONTEXT: &str = "kube.cluster.error.context";
const ERROR_CHOICE: &str = "kube.cluster.error.choice";
const ERROR_DIFFERS: &str = "kube.cluster.error.server_differs";
const ERROR_WHOLE: &str = "kube.cluster.error.whole";
const ERROR_AUTHORITY: &str = "kube.cluster.error.certificate.authority";
const ERROR_BOTH: &str = "kube.cluster.error.both";
const ERROR_BUNDLE: &str = "kube.cluster.error.bundle";
const ERROR_SEVERAL: &str = "kube.cluster.error.several";
const ERROR_ANOTHER: &str = "kube.cluster.error.another_authority";
const ERROR_UNCHOSEN: &str = "kube.cluster.error.unchosen";
pub(crate) const SERVER: &str = "server";
const CERTIFICATE: &str = "certificate";
const KEY: &str = "key";
const ANSWER: &str = "answer";
const KUBECONFIG: &str = "kubeconfig";
const CONTEXT: &str = "context";
const NAMESPACES: &str = "namespaces";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "lowercase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "ClusterWay",
    rename_all = "lowercase"
)]
pub(crate) enum Way {
    #[default]
    Account,
    Kubeconfig,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
pub(crate) struct Wanted {
    #[schemars(extend("x-ui" = json!({ "control": "switcher" })))]
    access: Rights,
    #[serde(default)]
    #[schemars(length(max = NAMESPACES_MAX), extend("x-ui" = json!({ "control": "tags", "help": "kube.cluster.help.namespaces" })))]
    namespaces: Vec<String>,
    #[serde(default)]
    #[schemars(extend("x-ui" = json!({ "control": "checkbox", "help": "kube.cluster.help.secrets" })))]
    secrets: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "lowercase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "ClusterReach",
    rename_all = "lowercase"
)]
pub(crate) enum Reach {
    All,
    Named,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
pub(crate) struct Rewanted {
    #[schemars(extend("x-ui" = json!({ "control": "switcher" })))]
    access: Rights,
    #[schemars(extend("x-ui" = json!({ "control": "switcher" })))]
    scope: Reach,
    #[serde(default)]
    #[schemars(length(max = NAMESPACES_MAX), extend("x-ui" = json!({ "control": "tags", "help": "kube.cluster.help.named" })))]
    namespaces: Vec<String>,
    #[schemars(extend("x-ui" = json!({ "control": "checkbox", "help": "kube.cluster.help.secrets" })))]
    secrets: bool,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
pub(crate) struct Key {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(length(max = SERVER_MAX), extend("x-ui" = json!({ "help": "kube.cluster.help.server" })))]
    server: Option<String>,
    #[serde(default)]
    #[schemars(extend("x-ui" = json!({ "control": "switcher", "help": "kube.cluster.help.way" })))]
    way: Way,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(extend("x-keel" = json!({ "secret": true }), "x-ui" = json!({ "control": "textarea", "help": "kube.cluster.help.answer" }), "maxLength" = DOCUMENT_MAX))]
    answer: Option<Secret>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(extend("x-keel" = json!({ "secret": true }), "x-ui" = json!({ "control": "textarea", "help": "kube.cluster.help.kubeconfig" }), "maxLength" = DOCUMENT_MAX))]
    kubeconfig: Option<Secret>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(length(max = CONTEXT_MAX))]
    context: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "lowercase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "ClusterKeeping",
    rename_all = "lowercase"
)]
pub(crate) enum Keeping {
    #[default]
    Keep,
    New,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
pub(crate) struct Draft {
    #[serde(default)]
    #[schemars(extend("x-ui" = json!({ "control": "switcher" })))]
    authority: Keeping,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(extend("x-keel" = json!({ "secret": true }), "x-ui" = json!({ "control": "textarea", "help": "kube.cluster.help.certificate" }), "maxLength" = DOCUMENT_MAX))]
    certificate: Option<Secret>,
    #[serde(default)]
    #[schemars(extend("x-ui" = json!({ "control": "switcher", "help": "kube.cluster.help.key" })))]
    key: Keeping,
    #[serde(flatten)]
    given: Key,
    #[serde(flatten)]
    wanted: Rewanted,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Fields {
    pub key: &'static str,
    pub authority: &'static str,
}

struct Kept {
    address: Address,
    moved: bool,
    renewed: Option<Authority>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "ClusterContext",
    rename_all = "camelCase"
)]
pub(crate) struct ContextRow {
    pub name: String,
    pub current: bool,
    pub server: Option<String>,
    pub reasons: Vec<String>,
}

#[derive(Debug)]
pub(crate) struct Place {
    pub address: Address,
    pub authority: Authority,
    pub credential: Credential,
    pub own_account: bool,
    pub names: Names,
}

pub(crate) struct Read {
    pub contexts: Vec<ContextRow>,
    pub place: Option<Place>,
}

impl Wanted {
    pub(crate) fn granted(&self) -> Result<Granted> {
        let names = named(&self.namespaces)?;
        Ok(Granted {
            rights: self.access,
            scope: if names.is_empty() {
                Scope::All
            } else {
                Scope::Named(names)
            },
            secrets: self.secrets,
        })
    }
}

impl Rewanted {
    pub(crate) fn granted(&self) -> Result<Granted> {
        let names = named(&self.namespaces)?;
        let scope = match self.scope {
            Reach::All if names.is_empty() => Scope::All,
            Reach::All => return Err(KeelError::validation(ERROR_WHOLE).field(NAMESPACES)),
            Reach::Named if names.is_empty() => return Err(missing(NAMESPACES)),
            Reach::Named => Scope::Named(names),
        };
        Ok(Granted {
            rights: self.access,
            scope,
            secrets: self.secrets,
        })
    }
}

impl Reach {
    pub(crate) fn of(scope: &Scope) -> Self {
        match scope {
            Scope::All => Self::All,
            Scope::Named(_) => Self::Named,
        }
    }
}

impl Key {
    pub(crate) fn server(&self) -> Option<&str> {
        self.server
            .as_deref()
            .map(str::trim)
            .filter(|server| !server.is_empty())
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.pasted().is_none()
    }

    fn pasted(&self) -> Option<&'static str> {
        [
            (ANSWER, self.answer.as_ref()),
            (KUBECONFIG, self.kubeconfig.as_ref()),
        ]
        .into_iter()
        .find(|(_, secret)| typed(*secret).is_some())
        .map(|(field, _)| field)
    }

    pub(crate) fn fields(&self) -> Fields {
        Fields {
            key: match self.way {
                Way::Account => ANSWER,
                Way::Kubeconfig => KUBECONFIG,
            },
            authority: SERVER,
        }
    }

    fn address(&self, of_file: Option<&Server>) -> Result<Address> {
        let typed = self.server().map(Address::parse).transpose()?;
        let Some(of_file) = of_file else {
            return typed.ok_or_else(|| missing(SERVER));
        };
        let of_file = Address::parse(of_file.as_str())?;
        if typed.is_some_and(|typed| typed != of_file) {
            return Err(KeelError::validation(ERROR_DIFFERS)
                .field(SERVER)
                .param("server", of_file.as_str()));
        }
        Ok(of_file)
    }

    pub(crate) fn read(&self) -> Result<Read> {
        match self.way {
            Way::Account => {
                let text = typed(self.answer.as_ref()).ok_or_else(|| missing(ANSWER))?;
                let answer = account::read_answer(text)
                    .map_err(|refusal| refused(ANSWER, "pasted", refusal.key()))?;
                Ok(Read {
                    contexts: Vec::new(),
                    place: Some(Place {
                        address: self.address(None)?,
                        authority: answer.authority,
                        credential: answer.credential,
                        own_account: answer.of_manifest,
                        names: Names::Address,
                    }),
                })
            }
            Way::Kubeconfig => {
                let text = typed(self.kubeconfig.as_ref()).ok_or_else(|| missing(KUBECONFIG))?;
                let contexts = kubeconfig::read(text)
                    .map_err(|refusal| refused(KUBECONFIG, "file", refusal.key()))?;
                let rows = contexts.iter().map(ContextRow::of).collect();
                let place = match self.chosen(contexts)?.map(|context| context.connection) {
                    Some(Ok(connection)) => Some(Place {
                        address: self.address(Some(&connection.server))?,
                        authority: connection.authority,
                        credential: connection.credential,
                        own_account: false,
                        names: Names::Address,
                    }),
                    Some(Err(_)) | None => None,
                };
                Ok(Read {
                    contexts: rows,
                    place,
                })
            }
        }
    }

    pub(crate) fn place(&self) -> Result<Place> {
        self.settled(self.read()?)
    }

    fn settled(&self, Read { contexts, place }: Read) -> Result<Place> {
        place.ok_or_else(|| {
            let refused = match (self.context(), contexts.as_slice()) {
                (Some(name), rows) => rows.iter().find(|row| row.name == name),
                (None, [alone]) => Some(alone),
                (None, _) => None,
            };
            let reason = refused.and_then(|row| row.reasons.first());
            KeelError::validation(reason.map_or(ERROR_CHOICE, String::as_str)).field(CONTEXT)
        })
    }

    fn context(&self) -> Option<&str> {
        self.context.as_deref().filter(|name| !name.is_empty())
    }

    fn chosen(&self, mut contexts: Vec<FileContext>) -> Result<Option<FileContext>> {
        match self.context() {
            Some(name) => contexts
                .into_iter()
                .find(|context| context.name == name)
                .map(Some)
                .ok_or_else(|| KeelError::validation(ERROR_CONTEXT).field(CONTEXT)),
            None if contexts.len() == 1 => Ok(contexts.pop()),
            None => Ok(None),
        }
    }
}

impl Draft {
    pub(crate) fn granted(&self) -> Result<Granted> {
        self.wanted.granted()
    }

    pub(crate) fn fields(&self, current: &cluster::Model) -> Fields {
        let moved = self.given.server().is_some_and(|server| {
            !Address::parse(server).is_ok_and(|address| address.as_str() == current.server)
        });
        let given = self.given.fields();
        Fields {
            key: match self.key {
                Keeping::Keep => KEY,
                Keeping::New => given.key,
            },
            authority: match self.authority {
                Keeping::New if !moved => CERTIFICATE,
                Keeping::New | Keeping::Keep => given.authority,
            },
        }
    }

    pub(crate) fn touches(&self, current: &cluster::Model) -> Result<bool> {
        match self.key {
            Keeping::New => Ok(true),
            Keeping::Keep => Ok(self.kept(current)?.touches()),
        }
    }

    pub(crate) fn read(&self, current: &cluster::Model, cipher: &dyn SecretCipher) -> Result<Read> {
        if self.key == Keeping::Keep {
            let kept = self.kept(current)?;
            let names = if kept.touches() {
                Names::AddressAndKubernetes
            } else {
                Names::Address
            };
            return Ok(Read {
                contexts: Vec::new(),
                place: Some(Place {
                    address: kept.address,
                    authority: match kept.renewed {
                        Some(authority) => authority,
                        None => access::authority(current)?,
                    },
                    credential: access::unseal(current, cipher)?,
                    own_account: current.own_account,
                    names,
                }),
            });
        }
        let pasted = self.certificate()?;
        let Read { contexts, place } = self.given.read()?;
        let place = match place {
            Some(place) => {
                let authority = match pasted {
                    Some(authority) => authority,
                    None => stays(&place.authority, current)?,
                };
                Some(Place { authority, ..place })
            }
            None => None,
        };
        Ok(Read { contexts, place })
    }

    pub(crate) fn place(
        &self,
        current: &cluster::Model,
        cipher: &dyn SecretCipher,
    ) -> Result<Place> {
        self.given.settled(self.read(current, cipher)?)
    }

    pub(crate) fn renews_the_key(&self) -> bool {
        self.key == Keeping::New
    }

    fn kept(&self, current: &cluster::Model) -> Result<Kept> {
        if let Some(field) = self.given.pasted() {
            return Err(KeelError::validation(ERROR_UNCHOSEN).field(field));
        }
        let address = self.given.address(None)?;
        let moved = address.as_str() != current.server;
        let renewed = self
            .certificate()?
            .filter(|authority| authority.pem() != current.authority);
        if moved && renewed.is_none() && !access::authority(current)?.is_single() {
            return Err(KeelError::validation(ERROR_BUNDLE).field(SERVER));
        }
        match &renewed {
            Some(_) if moved => Err(KeelError::validation(ERROR_BOTH).field(KEY)),
            Some(authority) if !authority.is_single() => {
                Err(KeelError::validation(ERROR_SEVERAL).field(CERTIFICATE))
            }
            _ => Ok(Kept {
                address,
                moved,
                renewed,
            }),
        }
    }

    fn certificate(&self) -> Result<Option<Authority>> {
        match (self.authority, typed(self.certificate.as_ref())) {
            (Keeping::Keep, None) => Ok(None),
            (Keeping::Keep, Some(_)) => {
                Err(KeelError::validation(ERROR_UNCHOSEN).field(CERTIFICATE))
            }
            (Keeping::New, None) => Err(missing(CERTIFICATE)),
            (Keeping::New, Some(text)) => Authority::from_pem(text)
                .map(Some)
                .map_err(|_| KeelError::validation(ERROR_AUTHORITY).field(CERTIFICATE)),
        }
    }
}

impl Kept {
    fn touches(&self) -> bool {
        self.moved || self.renewed.is_some()
    }
}

fn stays(given: &Authority, current: &cluster::Model) -> Result<Authority> {
    let stored = access::authority(current)?;
    if stored.holds_the_same(given) {
        Ok(stored)
    } else {
        Err(KeelError::validation(ERROR_ANOTHER).field(CERTIFICATE))
    }
}

impl ContextRow {
    fn of(context: &FileContext) -> Self {
        let (server, reasons) = match &context.connection {
            Ok(connection) => (Some(connection.server.to_string()), Vec::new()),
            Err(reasons) => (
                None,
                reasons
                    .iter()
                    .map(|reason| format!("{ERROR_CONTEXT}.{}", reason.key()))
                    .collect(),
            ),
        };
        Self {
            name: context.name.clone(),
            current: context.current,
            server,
            reasons,
        }
    }
}

impl Place {
    pub(crate) fn print(&self) -> String {
        json!([self.address.as_str(), self.authority.pem()]).to_string()
    }

    pub(crate) fn client(self, server: Pinned) -> Result<Client, Error> {
        Client::named(server, &self.authority, self.credential, self.names)
    }
}

pub(crate) async fn declared_only<P: JsonSchema>(call: Call<Value>) -> Result<Before> {
    let schema = schema_for!(P);
    let declared = schema.get("properties").and_then(Value::as_object);
    let stranger = call
        .params()
        .as_object()
        .into_iter()
        .flatten()
        .map(|(name, _)| name)
        .find(|name| !declared.is_some_and(|declared| declared.contains_key(name.as_str())));
    match stranger {
        Some(name) => Err(KeelError::validation(ERROR_FIELD).field(name)),
        None => Ok(Before::Proceed),
    }
}

fn typed(secret: Option<&Secret>) -> Option<&str> {
    secret
        .map(Secret::expose)
        .filter(|text| !text.trim().is_empty())
}

fn named(namespaces: &[String]) -> Result<BTreeSet<Namespace>> {
    let parsed = namespaces.iter().enumerate().map(|(index, name)| {
        Namespace::parse(name.trim()).map_err(|_| {
            KeelError::validation(ERROR_NAMESPACE).field(format!("{NAMESPACES}[{index}]"))
        })
    });
    parsed.collect()
}

fn missing(field: &str) -> KeelError {
    KeelError::validation(ERROR_MISSING).field(field)
}

fn refused(field: &str, source: &str, reason: &str) -> KeelError {
    KeelError::validation(format!("kube.cluster.error.{source}.{reason}")).field(field)
}

#[cfg(test)]
mod tests {
    use keel::sdk::serde_json;
    use keel_kube_client::CertificateFault;
    use keel_kube_client::kubeconfig::Reason;

    use super::*;

    #[test]
    fn every_reason_of_the_client_has_its_words_in_both_dictionaries() {
        let contexts = [
            Reason::Name,
            Reason::Cluster,
            Reason::User,
            Reason::Exec,
            Reason::AuthProvider,
            Reason::AuthorityFile,
            Reason::ClientCertificateFile,
            Reason::ClientKeyFile,
            Reason::TokenFile,
            Reason::Insecure,
            Reason::Proxy,
            Reason::Password,
            Reason::Impersonation,
            Reason::ServerName,
            Reason::UnknownField,
            Reason::Server,
            Reason::Authority,
            Reason::Credential,
            Reason::TwoCredentials,
            Reason::Token,
            Reason::ClientCertificate,
        ]
        .map(|reason| format!("context.{}", reason.key()));
        let files = [
            kubeconfig::Refusal::TooLarge,
            kubeconfig::Refusal::Anchors,
            kubeconfig::Refusal::Unreadable,
            kubeconfig::Refusal::Empty,
            kubeconfig::Refusal::TooMany,
        ]
        .map(|refusal| format!("file.{}", refusal.key()));
        let answers = [
            account::Refusal::TooLarge,
            account::Refusal::Anchors,
            account::Refusal::Unreadable,
            account::Refusal::Kind,
            account::Refusal::Type,
            account::Refusal::NoToken,
            account::Refusal::Token,
            account::Refusal::Authority,
        ]
        .map(|refusal| format!("pasted.{}", refusal.key()));
        let certificates = [
            CertificateFault::UnknownIssuer,
            CertificateFault::WrongName,
            CertificateFault::NotKubernetes,
            CertificateFault::Expired,
            CertificateFault::NotYetValid,
            CertificateFault::Unacceptable,
            CertificateFault::Authority,
            CertificateFault::ClientCertificate,
            CertificateFault::ClientKey,
            CertificateFault::ClientRefused,
        ]
        .map(|fault| format!("certificate.{}", fault.key()));
        for text in [
            include_str!("../i18n/en.json"),
            include_str!("../i18n/ru.json"),
        ] {
            let words: Value = serde_json::from_str(text).expect("a dictionary");
            let errors = &words["kube"]["cluster"]["error"];
            for key in contexts
                .iter()
                .chain(&files)
                .chain(&answers)
                .chain(&certificates)
            {
                let nested = format!("/{}", key.replace('.', "/"));
                let text = errors.get(key).or_else(|| errors.pointer(&nested));
                assert!(text.is_some_and(Value::is_string), "{key}");
            }
        }
    }
}
