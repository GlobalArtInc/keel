use std::collections::BTreeSet;

use keel::prelude::*;
use keel::sdk::schemars::schema_for;
use keel::sdk::system::SecretCipher;
use keel_kube_client::kubeconfig::{self, Context as FileContext};
use keel_kube_client::{
    Authority, Client, Credential, Error, Names, Namespace, Pinned, Scope, Server, account,
};

use crate::access::{self, Granted, READS_CAP, Rights};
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
const ERROR_NEW_KEY: &str = "kube.cluster.error.new_key";
const ERROR_BUNDLE: &str = "kube.cluster.error.bundle";
const ERROR_ANOTHER: &str = "kube.cluster.error.another_authority";
const ERROR_UNCHOSEN: &str = "kube.cluster.error.unchosen";
const ERROR_REPEATED: &str = "kube.cluster.error.repeated";
const ERROR_CROWD: &str = "kube.cluster.error.too_many";
const ERROR_NOT_GIVEN: &str = "kube.cluster.error.not_given";
pub(crate) const SERVER: &str = "server";
const CERTIFICATE: &str = "certificate";
const KEY: &str = "key";
const ANSWER: &str = "answer";
const KUBECONFIG: &str = "kubeconfig";
const CONTEXT: &str = "context";
const NAMESPACES: &str = "namespaces";
const READS: &str = "reads";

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
    #[serde(default)]
    #[schemars(extend("x-ui" = json!({ "control": "checkbox", "help": "kube.cluster.help.terminal" })))]
    terminal: bool,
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

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "lowercase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "ClusterReadsMode",
    rename_all = "lowercase"
)]
pub(crate) enum ReadsMode {
    All,
    Only,
    Except,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", deny_unknown_fields)]
#[schemars(crate = "keel::sdk::schemars", rename = "ClusterReads")]
pub(crate) struct ReadsChoice {
    mode: ReadsMode,
    #[serde(default)]
    #[schemars(length(max = READS_CAP))]
    namespaces: Vec<String>,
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
    #[serde(default)]
    #[schemars(extend("x-ui" = json!({ "control": "checkbox", "help": "kube.cluster.help.terminal" })))]
    terminal: bool,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    reads: Option<ReadsChoice>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Fields {
    pub key: &'static str,
    pub authority: &'static str,
}

struct Kept {
    address: Address,
    moved: bool,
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
            terminal: self.terminal,
            reads: Scope::All,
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
            terminal: self.terminal,
            reads: Scope::All,
        })
    }
}

impl ReadsChoice {
    pub(crate) fn of(reads: &Scope) -> Self {
        let (mode, names) = match reads {
            Scope::All => {
                return Self {
                    mode: ReadsMode::All,
                    namespaces: Vec::new(),
                };
            }
            Scope::Named(names) => (ReadsMode::Only, names),
            Scope::Except(names) => (ReadsMode::Except, names),
        };
        Self {
            mode,
            namespaces: names.iter().map(ToString::to_string).collect(),
        }
    }

    pub(crate) fn scope(&self, permitted: &Scope) -> Result<Scope> {
        let list = format!("{READS}.{NAMESPACES}");
        if self.namespaces.len() > READS_CAP {
            return Err(KeelError::validation(ERROR_CROWD)
                .field(list)
                .param("most", READS_CAP));
        }
        let mut names = BTreeSet::new();
        for (index, name) in self.namespaces.iter().enumerate() {
            let refused = |key: &str| KeelError::validation(key).field(format!("{list}[{index}]"));
            let name = Namespace::parse(name).map_err(|_| refused(ERROR_NAMESPACE))?;
            if !names.insert(name) {
                return Err(refused(ERROR_REPEATED));
            }
        }
        match self.mode {
            ReadsMode::All if names.is_empty() => Ok(Scope::All),
            ReadsMode::All => Err(KeelError::validation(ERROR_WHOLE).field(list)),
            ReadsMode::Only | ReadsMode::Except if names.is_empty() => Err(missing(&list)),
            ReadsMode::Except => Ok(Scope::Except(names)),
            ReadsMode::Only => match names.iter().find(|name| !permitted.covers(name)) {
                Some(outside) => Err(KeelError::validation(ERROR_NOT_GIVEN)
                    .field(READS)
                    .param("name", outside.as_str())),
                None => Ok(Scope::Named(names)),
            },
        }
    }
}

impl Reach {
    pub(crate) fn of(scope: &Scope) -> Self {
        match scope {
            Scope::All => Self::All,
            Scope::Named(_) | Scope::Except(_) => Self::Named,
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
    pub(crate) fn granted(&self, current: &cluster::Model) -> Result<Granted> {
        let granted = self.wanted.granted()?;
        let reads = match &self.reads {
            Some(chosen) => chosen.scope(&granted.permitted())?,
            None => access::chosen(current)?,
        };
        Ok(Granted { reads, ..granted })
    }

    pub(crate) fn fields(&self) -> Fields {
        let given = self.given.fields();
        match (self.key, self.authority) {
            (Keeping::Keep, _) => Fields { key: KEY, ..given },
            (Keeping::New, Keeping::Keep) => given,
            (Keeping::New, Keeping::New) => Fields {
                authority: CERTIFICATE,
                ..given
            },
        }
    }

    pub(crate) fn touches(&self, current: &cluster::Model) -> Result<bool> {
        match self.key {
            Keeping::New => Ok(true),
            Keeping::Keep => Ok(self.kept(current)?.moved),
        }
    }

    pub(crate) fn read(&self, current: &cluster::Model, cipher: &dyn SecretCipher) -> Result<Read> {
        if self.key == Keeping::Keep {
            let kept = self.kept(current)?;
            let names = if kept.moved {
                Names::AddressAndKubernetes
            } else {
                Names::Address
            };
            return Ok(Read {
                contexts: Vec::new(),
                place: Some(Place {
                    address: kept.address,
                    authority: access::authority(current)?,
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
                    Some(pasted) => access::same_authority(current, &pasted).unwrap_or(pasted),
                    None => access::same_authority(current, &place.authority)
                        .ok_or_else(|| KeelError::validation(ERROR_ANOTHER).field(CERTIFICATE))?,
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
        let another = self
            .certificate()?
            .is_some_and(|pasted| access::same_authority(current, &pasted).is_none());
        if another {
            return Err(KeelError::validation(ERROR_NEW_KEY).field(KEY));
        }
        let moved = address.as_str() != current.server;
        if moved && !access::authority(current)?.is_single() {
            return Err(KeelError::validation(ERROR_BUNDLE).field(SERVER));
        }
        Ok(Kept { address, moved })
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
    fn what_to_read_is_a_mode_with_names_that_the_account_is_given() {
        let named = |names: &[&str]| -> BTreeSet<Namespace> {
            let named = |name: &&str| Namespace::parse(name).expect("a namespace");
            names.iter().map(named).collect()
        };
        let many: Vec<String> = (0..=READS_CAP).map(|place| format!("n{place}")).collect();
        let refusal = |field: &str, key: &str| Err((field.to_owned(), key.to_owned()));
        let list = "reads.namespaces";
        for (mode, names, expected) in [
            ("all", json!([]), Ok(Scope::All)),
            ("all", json!(["shop"]), refusal(list, ERROR_WHOLE)),
            ("only", json!(["shop"]), Ok(Scope::Named(named(&["shop"])))),
            (
                "only",
                json!(["shop", "bank"]),
                refusal("reads", ERROR_NOT_GIVEN),
            ),
            (
                "except",
                json!(["bank"]),
                Ok(Scope::Except(named(&["bank"]))),
            ),
            ("only", json!([]), refusal(list, ERROR_MISSING)),
            ("except", json!([]), refusal(list, ERROR_MISSING)),
            (
                "except",
                json!(["shop", "Shop"]),
                refusal("reads.namespaces[1]", ERROR_NAMESPACE),
            ),
            (
                "except",
                json!(["shop", "shop"]),
                refusal("reads.namespaces[1]", ERROR_REPEATED),
            ),
            ("except", json!(many), refusal(list, ERROR_CROWD)),
        ] {
            let chosen = json!({ "mode": mode, "namespaces": names });
            let choice: ReadsChoice = serde_json::from_value(chosen.clone()).expect("a choice");
            let scope = choice.scope(&Scope::Named(named(&["shop"])));
            if let Ok(scope) = &scope {
                assert_eq!(ReadsChoice::of(scope), choice);
            }
            let scope = scope.map_err(|error| {
                let field = error.field_path().unwrap_or_default();
                (field.to_owned(), error.key().to_owned())
            });
            assert_eq!(scope, expected, "{chosen}");
        }
    }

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
