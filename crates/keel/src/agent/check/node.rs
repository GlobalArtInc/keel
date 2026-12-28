use std::fs::{File, OpenOptions};
use std::io::{self, Read};
use std::net::SocketAddr;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::time::{Duration, Instant};

use keel_host_agent::Node;
use keel_link::pki::Fingerprint;
use keel_link::tls::{EnrolTls, TlsError};
use keel_sdk::AgentCheck;
use keel_sdk::chrono::{DateTime, SecondsFormat, Utc};
use keel_sdk::serde_json::{self, Value};
use nix::fcntl::OFlag;
use rustls::AlertDescription;
use serde::Deserialize;
use tokio::net::{TcpStream, lookup_host};
use tokio::time::timeout;
use zeroize::Zeroizing;

use super::{Findings, Found, Host, cut};

const IDENTITY: &str = "identity";
const LINK: &str = "link";
const PANEL: &str = "panel";

const IDENTITY_FILE: &str = "identity.json";
const IDENTITY_MODE: u32 = 0o600;
const IDENTITY_VERSION: u64 = 1;
const IDENTITY_LIMIT: u64 = 1024 * 1024;
const STATE_FILE: &str = "state.json";
const NOT_A_NODE: &str = "this server is not a node of a cluster";
const RECORDED_WITHIN: Duration = Duration::from_secs(180);
const ADDRESS_LIMIT: Duration = Duration::from_secs(3);
const PANEL_LIMIT: Duration = Duration::from_secs(10);

#[derive(Deserialize)]
struct Versioned {
    version: u64,
}

pub(super) fn identity(host: &Host, node: &Found) -> AgentCheck {
    let path = host.link.join(IDENTITY_FILE);
    let shown = path.display();
    let file = OpenOptions::new()
        .read(true)
        .custom_flags((OFlag::O_NOFOLLOW | OFlag::O_NONBLOCK).bits())
        .open(&path);
    let file = match file {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return match node {
                Ok(None) => AgentCheck::ok(IDENTITY, NOT_A_NODE),
                Ok(Some(node)) if node.node.is_none() => {
                    AgentCheck::ok(IDENTITY, "this server is not enrolled yet")
                }
                Ok(Some(_)) => AgentCheck::fail(
                    IDENTITY,
                    format!("node.yaml says that this node is enrolled, and {shown} is not there"),
                ),
                Err(_) => AgentCheck::fail(IDENTITY, format!("{shown} is not there")),
            };
        }
        Err(error) => return AgentCheck::fail(IDENTITY, format!("{shown}: {error}")),
    };
    match kept(host, file) {
        Ok(()) => AgentCheck::ok(
            IDENTITY,
            format!("{shown} belongs to {} alone and is read", host.user),
        ),
        Err(reason) => AgentCheck::fail(IDENTITY, format!("{shown} {reason}")),
    }
}

fn kept(host: &Host, file: File) -> Result<(), String> {
    let unread = |error: io::Error| format!("is not read: {error}");
    let meta = file.metadata().map_err(unread)?;
    if !meta.is_file() {
        return Err("is not a regular file".to_owned());
    }
    let mode = meta.mode() & 0o7777;
    if mode != IDENTITY_MODE {
        return Err(format!(
            "has the mode {mode:04o} and not {IDENTITY_MODE:04o}"
        ));
    }
    let owner = host
        .account()
        .map_err(|reason| format!("has an owner nobody can tell: {reason}"))?;
    if meta.uid() != owner {
        return Err(format!(
            "belongs to the uid {} and not to {}",
            meta.uid(),
            host.user
        ));
    }
    let mut content = Zeroizing::new(Vec::new());
    file.take(IDENTITY_LIMIT + 1)
        .read_to_end(&mut content)
        .map_err(unread)?;
    if content.len() as u64 > IDENTITY_LIMIT {
        return Err(format!("is over {IDENTITY_LIMIT} bytes"));
    }
    let Versioned { version } = serde_json::from_slice(&content).map_err(|error| {
        format!(
            "is not an identity in JSON: line {}, column {}",
            error.line(),
            error.column()
        )
    })?;
    if version != IDENTITY_VERSION {
        return Err(format!(
            "is of the version {version}, and this version of Keel reads the version {IDENTITY_VERSION} alone"
        ));
    }
    Ok(())
}

pub(super) fn named(node: &Found) -> AgentCheck {
    match node {
        Ok(None) => AgentCheck::ok(LINK, NOT_A_NODE),
        Ok(Some(node)) => match node.node {
            Some(id) => AgentCheck::ok(LINK, format!("the node {id} of the panel {}", node.panel)),
            None => AgentCheck::ok(
                LINK,
                format!("not enrolled yet at the panel {}", node.panel),
            ),
        },
        Err(error) => AgentCheck::fail(LINK, error.to_string()),
    }
}

pub(super) fn link(host: &Host, node: &Found) -> AgentCheck {
    let id = match node {
        Ok(Some(node)) => match node.node {
            Some(id) => id,
            None => {
                return AgentCheck::warn(
                    LINK,
                    format!("not enrolled yet at the panel {}", node.panel),
                );
            }
        },
        _ => return named(node),
    };
    let mut findings = Findings::new(LINK);
    match keel_host_agent::state_file(&host.link.join(STATE_FILE)) {
        Ok(Some(state)) => match state.get("connected") {
            Some(Value::Bool(true)) => {}
            Some(Value::Bool(false)) => findings.warn(format!(
                "not connected to the panel since {}: {}",
                state
                    .get("since")
                    .and_then(Value::as_i64)
                    .and_then(DateTime::from_timestamp_millis)
                    .map_or_else(|| "a time it does not tell".to_owned(), stamp),
                cut(state
                    .get("reason")
                    .and_then(Value::as_str)
                    .unwrap_or("no reason is given")),
            )),
            _ => findings.fail(format!(
                "{STATE_FILE} does not say whether the node is connected"
            )),
        },
        Ok(None) => findings.warn("the service of the link has not run yet"),
        Err(failure) => findings.fail(failure.detail()),
    }
    match keel_host_agent::last_contact(&host.state) {
        Ok(contact) => {
            let contact = contact.unwrap_or_default();
            let fresh = contact.this_boot && contact.age.is_some_and(|age| age <= RECORDED_WITHIN);
            match (contact.revoked_at, contact.recorded_at) {
                (Some(at), _) => {
                    findings.fail(format!("the panel revoked this node at {}", stamp(at)));
                }
                (None, None) => findings.warn("the panel has not recorded this node yet"),
                (None, Some(at)) if !fresh => findings.warn(format!(
                    "the panel recorded this node last at {}",
                    stamp(at)
                )),
                (None, Some(_)) => {}
            }
        }
        Err(failure) => findings.fail(format!(
            "the last contact with the panel is not known: {}",
            failure.detail()
        )),
    }
    findings.finish(format!("the node {id} is connected to its panel"))
}

pub(super) async fn panel(node: &Found) -> AgentCheck {
    let node = match node {
        Ok(Some(node)) => node,
        Ok(None) => return AgentCheck::ok(PANEL, NOT_A_NODE),
        Err(_) => {
            return AgentCheck::fail(PANEL, "the panel is not known, node.yaml is not read");
        }
    };
    reached(node).await.param("panel", node.panel.as_str())
}

async fn reached(node: &Node) -> AgentCheck {
    let began = Instant::now();
    let secure = node
        .ca
        .parse::<Fingerprint>()
        .map_err(TlsError::from)
        .and_then(EnrolTls::new);
    let secure = match secure {
        Ok(secure) => secure,
        Err(error) => {
            return AgentCheck::fail(PANEL, format!("ca of node.yaml: {error}"));
        }
    };
    let panel = &node.panel;
    let addresses: Vec<SocketAddr> = match timeout(PANEL_LIMIT, lookup_host(panel)).await {
        Ok(Ok(addresses)) => addresses.collect(),
        Ok(Err(error)) => {
            return AgentCheck::fail(PANEL, format!("{panel} is not found: {error}"));
        }
        Err(_) => {
            return AgentCheck::fail(
                PANEL,
                format!("{panel} is not found: no answer within {PANEL_LIMIT:?}"),
            );
        }
    };
    if addresses.is_empty() {
        return AgentCheck::fail(PANEL, format!("{panel} has no address"));
    }
    tried(node, &addresses, &secure, began).await
}

enum Outcome {
    Panel(AgentCheck),
    Stranger(String),
    Silent(String),
}

async fn tried(
    node: &Node,
    addresses: &[SocketAddr],
    secure: &EnrolTls,
    began: Instant,
) -> AgentCheck {
    let (mut strangers, mut silent) = (Vec::new(), Vec::new());
    let mut panel = None;
    for &address in addresses {
        let allowed = ADDRESS_LIMIT.min(PANEL_LIMIT.saturating_sub(began.elapsed()));
        if allowed.is_zero() {
            silent.push(format!("{address} was not tried within {PANEL_LIMIT:?}"));
            continue;
        }
        match timeout(allowed, shown(node, address, secure)).await {
            Ok(Outcome::Panel(check)) => {
                panel = Some(check);
                break;
            }
            Ok(Outcome::Stranger(detail)) => strangers.push(detail),
            Ok(Outcome::Silent(detail)) => silent.push(detail),
            Err(_) => silent.push(format!("{address} did not answer within {allowed:?}")),
        }
    }
    let mut check = panel.unwrap_or_else(|| AgentCheck::fail(PANEL, ""));
    let details: Vec<String> = Some(check.detail)
        .filter(|detail| !detail.is_empty())
        .into_iter()
        .chain(strangers)
        .chain(silent)
        .collect();
    check.detail = cut(&details.join("; "));
    check
}

async fn shown(node: &Node, address: SocketAddr, secure: &EnrolTls) -> Outcome {
    let stream = match TcpStream::connect(address).await {
        Ok(stream) => stream,
        Err(error) => return Outcome::Silent(format!("{address} does not answer: {error}")),
    };
    match secure.connect(stream).await {
        Ok(panel) => match node.instance {
            Some(own) if own.to_string() != panel.instance => {
                Outcome::Stranger(format!("{address} is the panel of another installation"))
            }
            _ => Outcome::Panel(AgentCheck::ok(
                PANEL,
                format!("{address} answers and shows the authority node.yaml names"),
            )),
        },
        Err(error) if is_closed_to_strangers(&error) => {
            let detail = format!(
                "{address} answers; whose panel it is was not compared here, since a panel shows its authority only while a server is invited"
            );
            Outcome::Panel(match node.node {
                Some(_) => AgentCheck::ok(PANEL, detail),
                None => AgentCheck::warn(PANEL, detail),
            })
        }
        Err(error) => Outcome::Stranger(format!(
            "{address} is not the panel node.yaml names: {error}"
        )),
    }
}

fn is_closed_to_strangers(error: &TlsError) -> bool {
    let TlsError::Handshake(error) = error else {
        return false;
    };
    matches!(
        error
            .get_ref()
            .and_then(|error| error.downcast_ref::<rustls::Error>()),
        Some(rustls::Error::AlertReceived(
            AlertDescription::NoApplicationProtocol
        ))
    )
}

fn stamp(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Secs, true)
}

#[cfg(test)]
mod tests {
    use std::fs::{self, Permissions};
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::sync::Arc;
    use std::time::SystemTime;

    use keel_link::pki::Authority;
    use keel_link::tls::PanelTls;
    use keel_sdk::CheckStatus::{Fail, Ok as Fine, Warn};
    use keel_sdk::serde_json::json;
    use tokio::net::TcpListener;

    use super::super::testing::{INSTANCE, NODE, SECRET, Site};
    use super::*;

    fn found(host: &Host) -> Found {
        Node::load(&host.node)
    }

    #[test]
    fn the_identity_belongs_to_the_service_alone_and_nothing_of_it_is_told() {
        let site = Site::new();
        let host = &site.host;
        let path = host.link.join(IDENTITY_FILE);
        let checked = || {
            let check = identity(host, &found(host));
            assert!(!format!("{check:?}").contains(SECRET), "{check:?}");
            check
        };
        assert_eq!(checked().status, Fine);

        fs::set_permissions(&path, Permissions::from_mode(0o640)).unwrap();
        assert!(checked().detail.contains("has the mode 0640"));
        assert_eq!(checked().status, Fail);
        fs::set_permissions(&path, Permissions::from_mode(0o600)).unwrap();

        let foreign = Host {
            user: "root".to_owned(),
            ..host.clone()
        };
        let is_root = nix::unistd::geteuid().is_root();
        let owned = identity(&foreign, &found(host));
        assert_eq!(owned.status, if is_root { Fine } else { Fail });

        for broken in [
            format!("\"{SECRET}\""),
            format!("{{ \"version\": \"{SECRET}\" }}"),
            format!("{{ \"version\": 1, \"{SECRET}"),
            "{ \"version\": 2 }".to_owned(),
        ] {
            fs::write(&path, broken).unwrap();
            assert_eq!(checked().status, Fail);
        }
        fs::rename(&path, host.link.join("other")).unwrap();
        symlink(host.link.join("other"), &path).unwrap();
        assert_eq!(checked().status, Fail);
        fs::remove_file(&path).unwrap();
        assert_eq!(checked().status, Fail);
        site.node(None, "panel.example.net:1501", "c");
        assert_eq!(checked().status, Fine);
        fs::remove_file(&host.node).unwrap();
        assert_eq!(checked().status, Fine);
    }

    #[test]
    fn the_link_is_fine_while_the_panel_records_the_node_and_failed_once_it_is_revoked() {
        let site = Site::new();
        let host = &site.host;
        let checked = || link(host, &found(host));
        let known = if cfg!(target_os = "linux") {
            Fine
        } else {
            Warn
        };
        assert_eq!(checked().status, known, "{:?}", checked());

        site.write(
            "link/state.json",
            &json!({ "connected": false, "since": 1800000000000_u64, "reason": "refused" })
                .to_string(),
        );
        let off = checked();
        assert_eq!(off.status, Warn);
        assert!(
            off.detail
                .contains("not connected to the panel since 2027-01-15T08:00:00Z: refused"),
            "{off:?}"
        );
        site.contact(Some(1800000001000));
        let revoked = checked();
        assert_eq!(revoked.status, Fail);
        assert!(revoked.detail.contains("revoked this node at 2027-01-15"));
        site.write("state/contact.json", "{}");
        assert_eq!(checked().status, Fail);
        fs::remove_file(host.state.join("contact.json")).unwrap();
        site.write("link/state.json", "[]");
        assert_eq!(checked().status, Fail);
        fs::remove_file(host.link.join(STATE_FILE)).unwrap();
        assert_eq!(checked().status, Warn);

        site.node(None, "panel.example.net:1501", "c");
        assert_eq!(checked().status, Warn);
        site.write("etc/keel/node.yaml", "version: 2\n");
        assert_eq!(checked().status, Fail);
        fs::remove_file(&host.node).unwrap();
        assert_eq!(checked().status, Fine);
    }

    #[tokio::test]
    async fn the_panel_is_found_answers_and_shows_the_authority_of_the_node() {
        let site = Site::new();
        let host = &site.host;
        let now = SystemTime::now();
        let authority = Authority::create(INSTANCE, now).unwrap();
        let tls = Arc::new(PanelTls::new(&authority, Arc::new(SystemTime::now)).unwrap());
        let serve = async |enrolling: bool| {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap().to_string();
            let tls = tls.clone();
            tokio::spawn(async move {
                while let Ok((stream, _)) = listener.accept().await {
                    let _ = tls.accept(stream, enrolling).await;
                }
            });
            address
        };
        let own = format!("sha256:{}", authority.fingerprint());
        let another = Authority::create(INSTANCE, now).unwrap().fingerprint();
        let another = format!("sha256:{another}");
        let (inviting, closed) = (serve(true).await, serve(false).await);
        let silent = {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            listener.local_addr().unwrap().to_string()
        };
        for (id, address, ca, status, detail) in [
            (Some(NODE), &inviting, &own, Fine, "shows the authority"),
            (Some(NODE), &inviting, &another, Fail, "is not the panel"),
            (Some(NODE), &closed, &own, Fine, "was not compared"),
            (None, &closed, &own, Warn, "was not compared"),
            (Some(NODE), &silent, &own, Fail, "does not answer"),
            (Some(NODE), &"panel".to_owned(), &own, Fail, "is not found"),
            (
                Some(NODE),
                &inviting,
                &"c".to_owned(),
                Fail,
                "ca of node.yaml",
            ),
        ] {
            site.node(id, address, ca);
            let check = panel(&found(host)).await;
            assert_eq!(check.status, status, "{check:?}");
            assert!(check.detail.contains(detail), "{check:?}");
        }
        assert_eq!(panel(&Ok(None)).await.status, Fine);

        site.node(Some(NODE), &inviting, &own);
        let node = found(host).unwrap().unwrap();
        let secure = |ca: &str| EnrolTls::new(ca.parse().unwrap()).unwrap();
        let [silent, inviting] = [&silent, &inviting].map(|at| at.parse::<SocketAddr>().unwrap());
        for addresses in [[inviting, silent], [silent, inviting]] {
            let check = tried(&node, &addresses, &secure(&another), Instant::now()).await;
            assert_eq!(check.status, Fail);
            let stranger = check.detail.find("is not the panel").unwrap();
            let refused = check.detail.find("does not answer").unwrap();
            assert!(stranger < refused, "{check:?}");
        }
        let check = tried(&node, &[silent, inviting], &secure(&own), Instant::now()).await;
        assert_eq!(check.status, Fine);
        assert!(
            check.detail.contains("shows the authority")
                && check.detail.contains("does not answer"),
            "{check:?}"
        );
    }

    #[test]
    fn the_start_reads_the_numbers_of_the_node() {
        let site = Site::new();
        let numbered = named(&found(&site.host));
        assert_eq!(numbered.status, Fine);
        assert!(numbered.detail.contains(NODE), "{numbered:?}");
        site.write("etc/keel/node.yaml", "panel: 1\n");
        assert_eq!(named(&found(&site.host)).status, Fail);
    }
}
