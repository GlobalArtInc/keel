use std::time::Duration;

use keel::prelude::*;
use keel::sdk::terminal::SIDE_MAX;
use keel::sdk::tokio::time::Instant;
use keel::types::ErrorCode;
use keel_kube_client::{Container, ContainerState, Error, Name, Shell, Size};

use crate::access::is_withheld_for;
use crate::api::Clusters;
use crate::log_tail::{CONTAINER, ERROR_CONTAINER, NAME_MAX, Voice};
use crate::object_facts::{self, POD};
use crate::object_page::{ID_MAX, object};
use crate::object_place::{AddressKind, Gate, ObjectAddress, Refusal};
use crate::probe;
use crate::terminal_session::Session;
use crate::workload_page::{clean, opened, within};

pub(crate) const OPEN: &str = "kube.pod.terminal";
const LOOK: Duration = Duration::from_secs(10);
const VERBS: [&str; 2] = ["create", "get"];
const UNREACHABLE: &str = "kube.cluster.error.unreachable";
const ERROR_KIND: &str = "kube.object.action.kind";
const ERROR_GONE: &str = "kube.object.error.gone";
const ERROR_NOT_RUNNING: &str = "kube.pod.terminal.error.not_running";
const ERROR_NO_WEBSOCKET: &str = "kube.pod.terminal.error.no_websocket";
const ERROR_REFUSED: &str = "kube.pod.terminal.error.refused";
const ERROR_RIGHT: &str = "kube.pod.terminal.error.right";
const ERROR_RIGHT_FOREIGN: &str = "kube.pod.terminal.error.right_foreign";
const ERROR_UNOPENED: &str = "kube.pod.terminal.error.unopened";

#[derive(Clone, Copy, Default, Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "lowercase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "lowercase")]
enum TerminalShell {
    #[default]
    Auto,
    Sh,
    Bash,
    Ash,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct PodTerminal {
    #[schemars(length(min = 1, max = ID_MAX))]
    id: String,
    #[schemars(length(min = 1, max = NAME_MAX))]
    container: String,
    #[serde(default)]
    shell: TerminalShell,
    #[schemars(range(min = 1, max = SIDE_MAX))]
    columns: u16,
    #[schemars(range(min = 1, max = SIDE_MAX))]
    rows: u16,
}

impl From<TerminalShell> for Shell {
    fn from(shell: TerminalShell) -> Self {
        match shell {
            TerminalShell::Auto => Self::Auto,
            TerminalShell::Sh => Self::Sh,
            TerminalShell::Bash => Self::Bash,
            TerminalShell::Ash => Self::Ash,
        }
    }
}

pub(crate) fn register(r: &mut Registrar) {
    r.pipe(
        function::<PodTerminal, PipeTicket>(OPEN)
            .access(Level::Admin, OPEN)
            .key("id")
            .unowned(),
        |call: Call<PodTerminal>| async move { shell(&call).await },
    );
}

async fn shell(call: &Call<PodTerminal>) -> Result<ByteStream> {
    let params = call.params();
    let gone = || KeelError::not_found(ERROR_GONE);
    let size = Size::new(params.columns, params.rows)
        .map_err(|_| KeelError::new(ErrorCode::Validation))?;
    let address = ObjectAddress::parse(&params.id)?;
    let gate = Gate::object(call.db(), &address, None).await??;
    let namespace = match (&address.kind, &address.namespace) {
        (AddressKind::Known(entry), Some(namespace)) if entry.id == POD => namespace,
        _ => return Err(KeelError::validation(ERROR_KIND).field("id")),
    };
    gate.terminal(&address)?;
    let pod = Name::parse(address.name.as_str()).map_err(|_| gone())?;
    let voice = Voice::of(call)?;
    let until = Instant::now() + LOOK;
    let clusters = call.require::<dyn Clusters>()?;
    let client = opened(clusters.as_ref(), call.db(), &gate.row().id, until)
        .await?
        .map_err(|key| unopened(&voice, &key))?;
    let live = within(until, object(&client, &address))
        .await
        .map_err(|error| match gate.refusal(&error) {
            Refusal::Absent => gone(),
            Refusal::Silent(reason) => unopened(&voice, &reason),
            refusal => refusal.into(),
        })?;
    let container = ["/spec/containers", "/spec/initContainers"]
        .into_iter()
        .flat_map(|list| object_facts::parts(live.value(), list))
        .filter_map(|own| object_facts::text(own, "/name"))
        .find(|name| *name == params.container)
        .and_then(|name| Name::parse(name).ok())
        .ok_or_else(|| KeelError::validation(ERROR_CONTAINER).field(CONTAINER))?;
    let state = client
        .pod(&live)
        .map_err(|error| unopened(&voice, &probe::reason(&error)))?;
    if !is_running(&state.containers, &container) {
        return Err(KeelError::conflict(ERROR_NOT_RUNNING).param(CONTAINER, container.as_str()));
    }
    let terminal = client
        .exec(namespace, &pod, &container, params.shell.into(), size)
        .await
        .map_err(|error| unlet(&error, gate.row().own_account, &voice))?;
    let session = Session {
        ground: gate.row().clone(),
        db: call.db().clone(),
        subject: address.to_string(),
        voice,
    };
    Ok(session.open(terminal))
}

fn is_running(containers: &[Container], wanted: &Name) -> bool {
    containers.iter().any(|container| {
        container.name == wanted.as_str()
            && matches!(container.state, ContainerState::Running { .. })
    })
}

fn unopened(voice: &Voice, reason: &str) -> KeelError {
    KeelError::unavailable(ERROR_UNOPENED).param("reason", voice.words(reason, &json!({})))
}

fn unlet(error: &Error, is_own: bool, voice: &Voice) -> KeelError {
    let refused = |text: &str| KeelError::unavailable(ERROR_REFUSED).param("text", clean(text));
    match error.cause() {
        Error::Forbidden { .. } if is_withheld_for(error, &VERBS) => {
            KeelError::unavailable(if is_own {
                ERROR_RIGHT
            } else {
                ERROR_RIGHT_FOREIGN
            })
        }
        Error::Forbidden { text, .. }
        | Error::Invalid {
            status: Some(_),
            text,
            ..
        } => refused(text),
        Error::NotFound { .. } => KeelError::not_found(ERROR_GONE),
        Error::NoWebSocket(cause) => match cause.cause() {
            Error::Unreachable { .. } | Error::Timeout { .. } => {
                unopened(voice, &probe::reason(cause))
            }
            cause if cause.status().is_some_and(|status| status >= 500) => {
                unopened(voice, UNREACHABLE)
            }
            _ => KeelError::unavailable(ERROR_NO_WEBSOCKET),
        },
        cause => unopened(voice, &probe::reason(cause)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn boxed(error: Error) -> Error {
        Error::NoWebSocket(Box::new(error))
    }

    fn broken(status: Option<u16>) -> Error {
        let text = "example".to_owned();
        Error::Broken { status, text }
    }

    #[test]
    fn a_cluster_that_is_silent_is_told_from_a_way_that_lets_no_websocket_through() {
        let silent = |key: &str| (ERROR_UNOPENED, Some(json!(key)));
        let lost = Error::Unreachable {
            sent: false,
            text: "example".to_owned(),
        };
        for (error, expected) in [
            (boxed(lost), silent(UNREACHABLE)),
            (
                boxed(Error::Timeout { sent: true }),
                silent("kube.cluster.error.timeout"),
            ),
            (boxed(broken(Some(503))), silent(UNREACHABLE)),
            (boxed(broken(Some(200))), (ERROR_NO_WEBSOCKET, None)),
            (boxed(broken(None)), (ERROR_NO_WEBSOCKET, None)),
        ] {
            let told = unlet(&error, true, &Voice::of_keys());
            let reason = told.params().get("reason").cloned();
            assert_eq!((told.key(), reason), expected, "{error:?}");
        }
    }

    #[test]
    fn a_right_the_account_lacks_is_told_from_a_refusal_of_the_cluster() {
        let missing = |verb: &str| format!("User \"keel\" cannot {verb} resource \"pods/exec\"");
        for (text, own, key) in [
            (missing("get"), true, ERROR_RIGHT),
            (missing("create"), true, ERROR_RIGHT),
            (missing("create"), false, ERROR_RIGHT_FOREIGN),
            (
                "denied the request: no\u{7}".to_owned(),
                true,
                ERROR_REFUSED,
            ),
        ] {
            for verb in VERBS {
                let error = Error::Forbidden {
                    verb,
                    resource: "pods/exec".to_owned(),
                    namespace: Some("shop".to_owned()),
                    text: text.clone(),
                };
                let told = unlet(&error, own, &Voice::of_keys());
                assert_eq!(told.key(), key, "{text}");
                let shown = told.params().get("text").and_then(Value::as_str);
                assert!(shown.is_none_or(|shown| !shown.contains('\u{7}')));
            }
        }
    }
}
