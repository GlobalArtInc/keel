use std::cell::Cell;
use std::collections::BTreeMap;
use std::fmt;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde::de::{DeserializeSeed, Error as _, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer};
use zeroize::Zeroizing;

use crate::address::Server;
use crate::credential::{Bearer, Credential, SecretText};
use crate::tls::{Authority, identity};

const TEXT_CAP: usize = 256 << 10;
const CONTEXT_CAP: usize = 100;
const FLOW_CAP: usize = 1024;
const NAME_CAP: usize = 253;
const CLUSTER_REFUSED: [(&str, Reason); 4] = [
    ("insecure-skip-tls-verify", Reason::Insecure),
    ("certificate-authority", Reason::AuthorityFile),
    ("proxy-url", Reason::Proxy),
    ("tls-server-name", Reason::ServerName),
];
const CLUSTER_KNOWN: [&str; 4] = [
    "server",
    "certificate-authority-data",
    "disable-compression",
    "extensions",
];
const USER_REFUSED: [(&str, Reason); 11] = [
    ("exec", Reason::Exec),
    ("auth-provider", Reason::AuthProvider),
    ("client-certificate", Reason::ClientCertificateFile),
    ("client-key", Reason::ClientKeyFile),
    ("tokenFile", Reason::TokenFile),
    ("username", Reason::Password),
    ("password", Reason::Password),
    ("as", Reason::Impersonation),
    ("as-uid", Reason::Impersonation),
    ("as-groups", Reason::Impersonation),
    ("as-user-extra", Reason::Impersonation),
];
const USER_KNOWN: [&str; 4] = [
    "token",
    "client-certificate-data",
    "client-key-data",
    "extensions",
];

#[derive(Debug)]
pub struct Context {
    pub name: String,
    pub current: bool,
    pub server: Server,
    pub authority: Authority,
    pub credential: Credential,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refusal {
    pub context: Option<String>,
    pub reason: Reason,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reason {
    TooLarge,
    Unreadable,
    Empty,
    TooMany,
    Name,
    Cluster,
    User,
    Exec,
    AuthProvider,
    AuthorityFile,
    ClientCertificateFile,
    ClientKeyFile,
    TokenFile,
    Insecure,
    Proxy,
    Password,
    Impersonation,
    ServerName,
    UnknownField,
    Server,
    Authority,
    Credential,
    TwoCredentials,
    Token,
    ClientCertificate,
}

impl Reason {
    pub fn key(self) -> &'static str {
        match self {
            Self::TooLarge => "too_large",
            Self::Unreadable => "unreadable",
            Self::Empty => "empty",
            Self::TooMany => "too_many",
            Self::Name => "name",
            Self::Cluster => "cluster",
            Self::User => "user",
            Self::Exec => "exec",
            Self::AuthProvider => "auth_provider",
            Self::AuthorityFile => "certificate_authority",
            Self::ClientCertificateFile => "client_certificate",
            Self::ClientKeyFile => "client_key",
            Self::TokenFile => "token_file",
            Self::Insecure => "insecure_skip_tls_verify",
            Self::Proxy => "proxy_url",
            Self::Password => "username_password",
            Self::Impersonation => "impersonation",
            Self::ServerName => "tls_server_name",
            Self::UnknownField => "unknown_field",
            Self::Server => "server",
            Self::Authority => "certificate_authority_data",
            Self::Credential => "no_credential",
            Self::TwoCredentials => "two_credentials",
            Self::Token => "token",
            Self::ClientCertificate => "client_certificate_data",
        }
    }
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "the kubeconfig is refused: {}", self.reason.key())?;
        match &self.context {
            Some(context) => write!(f, " in the context {context}"),
            None => Ok(()),
        }
    }
}

impl std::error::Error for Refusal {}

pub fn read(text: &str) -> Result<Vec<Context>, Refusal> {
    let whole = |reason| Refusal {
        context: None,
        reason,
    };
    if text.len() > TEXT_CAP {
        return Err(whole(Reason::TooLarge));
    }
    let flows = text.bytes().filter(|byte| matches!(byte, b'{' | b'['));
    if flows.count() > FLOW_CAP {
        return Err(whole(Reason::Unreadable));
    }
    let budget = Cell::new(text.len() * 2 + 64);
    let root = Loader { budget: &budget }
        .deserialize(serde_yaml_ng::Deserializer::from_str(text))
        .map_err(|_| whole(Reason::Unreadable))?;
    let Node::Map(root) = root else {
        return Err(whole(Reason::Unreadable));
    };
    let section = |key: &str| match root.get(key) {
        None | Some(Node::Null) => Ok(&[][..]),
        Some(Node::List(entries)) => Ok(entries.as_slice()),
        Some(_) => Err(whole(Reason::Unreadable)),
    };
    let contexts = section("contexts")?;
    let clusters = section("clusters")?;
    let users = section("users")?;
    let current = root.get("current-context").and_then(Node::text);
    if contexts.is_empty() {
        return Err(whole(Reason::Empty));
    }
    if contexts.len() > CONTEXT_CAP {
        return Err(whole(Reason::TooMany));
    }
    let mut found: Vec<Context> = Vec::with_capacity(contexts.len());
    for entry in contexts {
        let name = entry
            .entry("name")
            .and_then(Node::text)
            .filter(|name| name.len() <= NAME_CAP && !name.contains(char::is_control))
            .ok_or_else(|| whole(Reason::Name))?;
        let refused = |reason| Refusal {
            context: Some(name.to_owned()),
            reason,
        };
        if found.iter().any(|context| context.name == name) {
            return Err(refused(Reason::Name));
        }
        let (server, authority, credential) = entry
            .entry("context")
            .ok_or(Reason::Cluster)
            .and_then(|links| {
                let cluster = linked(clusters, links, "cluster").ok_or(Reason::Cluster)?;
                let user = linked(users, links, "user").ok_or(Reason::User)?;
                check(cluster, &CLUSTER_REFUSED, &CLUSTER_KNOWN)?;
                check(user, &USER_REFUSED, &USER_KNOWN)?;
                let (server, authority) = place(cluster)?;
                Ok((server, authority, credential(user)?))
            })
            .map_err(refused)?;
        found.push(Context {
            name: name.to_owned(),
            current: current == Some(name),
            server,
            authority,
            credential,
        });
    }
    Ok(found)
}

fn linked<'a>(entries: &'a [Node], links: &Node, kind: &str) -> Option<&'a Fields> {
    let wanted = links.entry(kind)?.text()?;
    let mut matching = entries
        .iter()
        .filter(|entry| entry.entry("name").and_then(Node::text) == Some(wanted));
    let entry = matching.next()?;
    if matching.next().is_some() {
        return None;
    }
    match entry.entry(kind)? {
        Node::Map(fields) => Some(fields),
        _ => None,
    }
}

fn check(fields: &Fields, refused: &[(&str, Reason)], known: &[&str]) -> Result<(), Reason> {
    for (key, reason) in refused {
        if fields.get(*key).is_some_and(|value| !value.is_unset()) {
            return Err(*reason);
        }
    }
    let foreign = fields.iter().any(|(key, value)| {
        !value.is_unset()
            && !known.contains(&key.as_str())
            && !refused.iter().any(|(refused, _)| refused == key)
    });
    if foreign {
        return Err(Reason::UnknownField);
    }
    Ok(())
}

fn place(cluster: &Fields) -> Result<(Server, Authority), Reason> {
    let server = cluster
        .get("server")
        .and_then(Node::text)
        .and_then(|text| Server::parse(text).ok())
        .ok_or(Reason::Server)?;
    let authority = cluster
        .get("certificate-authority-data")
        .and_then(Node::text)
        .and_then(decoded)
        .and_then(|pem| Authority::from_pem(&pem).ok())
        .ok_or(Reason::Authority)?;
    Ok((server, authority))
}

fn credential(user: &Fields) -> Result<Credential, Reason> {
    let filled = |key: &str| user.get(key).filter(|value| !value.is_unset());
    let token = filled("token");
    let cert = filled("client-certificate-data");
    let key = filled("client-key-data");
    match (token, cert, key) {
        (None, None, None) => Err(Reason::Credential),
        (Some(token), None, None) => {
            let token = SecretText::new(token.text().ok_or(Reason::Token)?);
            Bearer::of(&token).ok_or(Reason::Token)?;
            Ok(Credential::Token(token))
        }
        (None, Some(cert), Some(key)) => {
            let pem = |node: &Node| node.text().and_then(decoded);
            let cert = pem(cert).ok_or(Reason::ClientCertificate)?.to_string();
            let key = SecretText::from(pem(key).ok_or(Reason::ClientCertificate)?);
            identity(&cert, &key).map_err(|_| Reason::ClientCertificate)?;
            Ok(Credential::ClientCertificate { cert, key })
        }
        (None, _, _) => Err(Reason::ClientCertificate),
        (Some(_), _, _) => Err(Reason::TwoCredentials),
    }
}

fn decoded(text: &str) -> Option<Zeroizing<String>> {
    let packed: Zeroizing<String> = Zeroizing::new(text.split_ascii_whitespace().collect());
    let raw = STANDARD.decode(packed.as_bytes()).ok()?;
    match String::from_utf8(raw) {
        Ok(text) => Some(Zeroizing::new(text)),
        Err(error) => {
            drop(Zeroizing::new(error.into_bytes()));
            None
        }
    }
}

type Fields = BTreeMap<String, Node>;

enum Node {
    Null,
    Flag(bool),
    Text(Zeroizing<String>),
    Number,
    List(Vec<Node>),
    Map(Fields),
}

impl Node {
    fn text(&self) -> Option<&str> {
        match self {
            Self::Text(text) => Some(text),
            _ => None,
        }
    }

    fn entry(&self, key: &str) -> Option<&Node> {
        match self {
            Self::Map(fields) => fields.get(key),
            _ => None,
        }
    }

    fn is_unset(&self) -> bool {
        match self {
            Self::Null | Self::Flag(false) => true,
            Self::Text(text) => text.is_empty(),
            _ => false,
        }
    }
}

#[derive(Clone, Copy)]
struct Loader<'b> {
    budget: &'b Cell<usize>,
}

impl Loader<'_> {
    fn spend<E: serde::de::Error>(self, amount: usize) -> Result<(), E> {
        let left = self
            .budget
            .get()
            .checked_sub(amount + 1)
            .ok_or_else(|| E::custom("the file unfolds into more than it holds"))?;
        self.budget.set(left);
        Ok(())
    }
}

impl<'de> DeserializeSeed<'de> for Loader<'_> {
    type Value = Node;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Node, D::Error> {
        deserializer.deserialize_any(self)
    }
}

struct Key<'b>(Loader<'b>);

impl<'de> DeserializeSeed<'de> for Key<'_> {
    type Value = String;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<String, D::Error> {
        let key = String::deserialize(deserializer)?;
        self.0.spend(key.len())?;
        Ok(key)
    }
}

impl<'de> Visitor<'de> for Loader<'_> {
    type Value = Node;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a plain value")
    }

    fn visit_unit<E: serde::de::Error>(self) -> Result<Node, E> {
        self.spend(0)?;
        Ok(Node::Null)
    }

    fn visit_none<E: serde::de::Error>(self) -> Result<Node, E> {
        self.visit_unit()
    }

    fn visit_bool<E: serde::de::Error>(self, value: bool) -> Result<Node, E> {
        self.spend(0)?;
        Ok(Node::Flag(value))
    }

    fn visit_i64<E: serde::de::Error>(self, _: i64) -> Result<Node, E> {
        self.spend(0)?;
        Ok(Node::Number)
    }

    fn visit_u64<E: serde::de::Error>(self, _: u64) -> Result<Node, E> {
        self.spend(0)?;
        Ok(Node::Number)
    }

    fn visit_i128<E: serde::de::Error>(self, _: i128) -> Result<Node, E> {
        self.spend(0)?;
        Ok(Node::Number)
    }

    fn visit_u128<E: serde::de::Error>(self, _: u128) -> Result<Node, E> {
        self.spend(0)?;
        Ok(Node::Number)
    }

    fn visit_f64<E: serde::de::Error>(self, _: f64) -> Result<Node, E> {
        self.spend(0)?;
        Ok(Node::Number)
    }

    fn visit_str<E: serde::de::Error>(self, value: &str) -> Result<Node, E> {
        self.spend(value.len())?;
        Ok(Node::Text(Zeroizing::new(value.to_owned())))
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut entries: A) -> Result<Node, A::Error> {
        self.spend(0)?;
        let mut list = Vec::new();
        while let Some(entry) = entries.next_element_seed(self)? {
            list.push(entry);
        }
        Ok(Node::List(list))
    }

    fn visit_map<A: MapAccess<'de>>(self, mut entries: A) -> Result<Node, A::Error> {
        self.spend(0)?;
        let mut fields = Fields::new();
        while let Some(key) = entries.next_key_seed(Key(self))? {
            let value = entries.next_value_seed(self)?;
            if fields.insert(key, value).is_some() {
                return Err(A::Error::custom("a field is written twice"));
            }
        }
        Ok(Node::Map(fields))
    }
}
