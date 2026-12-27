use std::fmt;

use crate::address::Server;
use crate::credential::{Bearer, Credential, SecretText};
use crate::document::{self, Fault, Fields, Node, decoded};
use crate::tls::{Authority, holds_key, identity};

const CONTEXT_CAP: usize = 100;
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
    pub connection: Result<Connection, Vec<Reason>>,
}

#[derive(Debug)]
pub struct Connection {
    pub server: Server,
    pub authority: Authority,
    pub credential: Credential,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum Refusal {
    #[error("the kubeconfig is too large")]
    TooLarge,
    #[error("the anchors of the kubeconfig unfold into too much")]
    Anchors,
    #[error("the kubeconfig cannot be read")]
    Unreadable,
    #[error("the kubeconfig names no context")]
    Empty,
    #[error("the kubeconfig names too many contexts")]
    TooMany,
}

impl Refusal {
    pub fn key(self) -> &'static str {
        match self {
            Self::TooLarge => "too_large",
            Self::Anchors => "anchors",
            Self::Unreadable => "unreadable",
            Self::Empty => "empty",
            Self::TooMany => "too_many",
        }
    }
}

impl From<Fault> for Refusal {
    fn from(fault: Fault) -> Self {
        match fault {
            Fault::TooLarge => Self::TooLarge,
            Fault::Unfolds => Self::Anchors,
            Fault::Unreadable => Self::Unreadable,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reason {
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

impl fmt::Display for Reason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.key())
    }
}

pub fn read(text: &str) -> Result<Vec<Context>, Refusal> {
    let root = document::read(text)?;
    let section = |key: &str| match root.get(key) {
        None | Some(Node::Null) => Ok(&[][..]),
        Some(Node::List(entries)) => Ok(entries.as_slice()),
        Some(_) => Err(Refusal::Unreadable),
    };
    let contexts = section("contexts")?;
    let clusters = section("clusters")?;
    let users = section("users")?;
    let current = root.get("current-context").and_then(Node::text);
    if contexts.is_empty() {
        return Err(Refusal::Empty);
    }
    if contexts.len() > CONTEXT_CAP {
        return Err(Refusal::TooMany);
    }
    let named = |entry: &Node| entry.entry("name").and_then(Node::text).map(str::to_owned);
    let names: Vec<Option<String>> = contexts.iter().map(named).collect();
    Ok(contexts
        .iter()
        .zip(&names)
        .map(|(entry, name)| {
            let shown: String = name
                .iter()
                .flat_map(|name| name.chars())
                .filter(|sign| !sign.is_control())
                .take(NAME_CAP)
                .collect();
            let alone = names.iter().filter(|other| *other == name).count() == 1;
            let sound = alone && !shown.is_empty() && name.as_ref() == Some(&shown);
            Context {
                current: sound && current == Some(shown.as_str()),
                connection: if sound {
                    connection(entry, clusters, users)
                } else {
                    Err(vec![Reason::Name])
                },
                name: shown,
            }
        })
        .collect())
}

fn connection(entry: &Node, clusters: &[Node], users: &[Node]) -> Result<Connection, Vec<Reason>> {
    let links = entry.entry("context");
    let mut reasons = Vec::new();
    let mut place = None;
    match links.and_then(|links| linked(clusters, links, "cluster")) {
        None => reasons.push(Reason::Cluster),
        Some(cluster) => {
            let foreign = check(cluster, &CLUSTER_REFUSED, &CLUSTER_KNOWN);
            if foreign.is_empty() {
                match (server(cluster), authority(cluster)) {
                    (Some(server), Some(authority)) => place = Some((server, authority)),
                    (server, authority) => {
                        reasons.extend(server.is_none().then_some(Reason::Server));
                        reasons.extend(authority.is_none().then_some(Reason::Authority));
                    }
                }
            }
            reasons.extend(foreign);
        }
    }
    let mut key = None;
    match links.and_then(|links| linked(users, links, "user")) {
        None => reasons.push(Reason::User),
        Some(user) => {
            let foreign = check(user, &USER_REFUSED, &USER_KNOWN);
            if foreign.is_empty() {
                match credential(user) {
                    Ok(credential) => key = Some(credential),
                    Err(reason) => reasons.push(reason),
                }
            }
            reasons.extend(foreign);
        }
    }
    match (place, key) {
        (Some((server, authority)), Some(credential)) => Ok(Connection {
            server,
            authority,
            credential,
        }),
        _ => Err(reasons),
    }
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

fn check(fields: &Fields, refused: &[(&str, Reason)], known: &[&str]) -> Vec<Reason> {
    let mut reasons = Vec::new();
    for (key, value) in fields {
        if value.is_unset() || known.contains(&key.as_str()) {
            continue;
        }
        let reason = refused
            .iter()
            .find(|(refused, _)| refused == key)
            .map_or(Reason::UnknownField, |(_, reason)| *reason);
        if !reasons.contains(&reason) {
            reasons.push(reason);
        }
    }
    reasons
}

fn server(cluster: &Fields) -> Option<Server> {
    Server::parse(cluster.get("server")?.text()?).ok()
}

fn authority(cluster: &Fields) -> Option<Authority> {
    let pem = decoded(cluster.get("certificate-authority-data")?.text()?)?;
    Authority::from_pem(&pem).ok()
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
            let cert = pem(cert)
                .filter(|cert| !holds_key(cert))
                .ok_or(Reason::ClientCertificate)?
                .to_string();
            let key = SecretText::from(pem(key).ok_or(Reason::ClientCertificate)?);
            identity(&cert, &key).map_err(|_| Reason::ClientCertificate)?;
            Ok(Credential::ClientCertificate { cert, key })
        }
        (None, _, _) => Err(Reason::ClientCertificate),
        (Some(_), _, _) => Err(Reason::TwoCredentials),
    }
}
