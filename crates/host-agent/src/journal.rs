use std::error::Error;
use std::io;
use std::time::Duration;

use keel_types::Id;
use serde_json::Value;
use tracing_subscriber::EnvFilter;
use tracing_subscriber::filter::Directive;

use crate::ops::OP_PANEL_SEEN;
use crate::peer::{Caller, Peer};
use crate::protocol::{Failure, Request};
use crate::software;

const AUDIT: &str = "keel_host_agent::audit";
const DETAIL_LIMIT: usize = 1024;

#[derive(Debug, thiserror::Error)]
#[error("the journal could not be initialised: {0}")]
pub struct JournalError(#[source] Box<dyn Error + Send + Sync>);

pub fn init() -> Result<(), JournalError> {
    tracing_subscriber::fmt()
        .with_env_filter(filter(EnvFilter::try_from_default_env().ok())?)
        .with_writer(io::stderr)
        .with_ansi(false)
        .try_init()
        .map_err(JournalError)
}

fn filter(from_env: Option<EnvFilter>) -> Result<EnvFilter, JournalError> {
    let audit: Directive = format!("{AUDIT}=info")
        .parse()
        .map_err(|error| JournalError(Box::new(error)))?;
    Ok(from_env
        .unwrap_or_else(|| EnvFilter::new("info"))
        .add_directive(audit))
}

pub(crate) fn operation(
    peer: Peer,
    node: Option<Id>,
    request: &Request,
    class: Option<&str>,
    outcome: &Result<Value, Failure>,
    elapsed: Duration,
) {
    let routine = request.op == OP_PANEL_SEEN && request.args["revoked"] != true;
    if outcome.is_err() || !routine {
        record(peer, node, request, class, outcome, elapsed);
    }
}

pub(crate) fn record(
    peer: Peer,
    node: Option<Id>,
    request: &Request,
    class: Option<&str>,
    outcome: &Result<Value, Failure>,
    elapsed: Duration,
) {
    let elapsed_ms = elapsed.as_millis();
    let subject = software::subject(request);
    let program = subject.as_ref().map(|subject| subject.program);
    let modules = subject.as_ref().map(|subject| subject.modules.as_str());
    let job = subject
        .as_ref()
        .and(outcome.as_ref().ok())
        .and_then(|data| data.get("job"))
        .and_then(Value::as_str);
    match outcome {
        Ok(_) => tracing::info!(
            target: AUDIT,
            op = %request.op,
            actor = %request.actor.login,
            level = %request.actor.level,
            request_id = %request.request_id,
            product = %request.product,
            class = class.map(tracing::field::display),
            program = program.map(tracing::field::display),
            modules = modules.map(tracing::field::display),
            job = job.map(tracing::field::display),
            peer_uid = peer.uid,
            caller = %peer.caller,
            node = node.map(tracing::field::display),
            outcome = %"ok",
            elapsed_ms,
        ),
        Err(failure) => tracing::warn!(
            target: AUDIT,
            op = %request.op,
            actor = %request.actor.login,
            level = %request.actor.level,
            request_id = %request.request_id,
            product = %request.product,
            class = class.map(tracing::field::display),
            program = program.map(tracing::field::display),
            modules = modules.map(tracing::field::display),
            job = job.map(tracing::field::display),
            peer_uid = peer.uid,
            caller = %peer.caller,
            node = node.map(tracing::field::display),
            outcome = %failure.key,
            detail = ?clip(&failure.detail),
            elapsed_ms,
        ),
    }
}

pub(crate) fn returned_late(
    peer: Peer,
    node: Option<Id>,
    request: &Request,
    class: Option<&str>,
    outcome: &Result<Value, Failure>,
    elapsed: Duration,
) {
    let elapsed_ms = elapsed.as_millis();
    match outcome {
        Ok(_) => tracing::info!(
            target: AUDIT,
            op = %request.op,
            actor = %request.actor.login,
            level = %request.actor.level,
            request_id = %request.request_id,
            product = %request.product,
            class = class.map(tracing::field::display),
            peer_uid = peer.uid,
            caller = %peer.caller,
            node = node.map(tracing::field::display),
            outcome = %"returned_late",
            result = %"ok",
            elapsed_ms,
        ),
        Err(failure) => tracing::warn!(
            target: AUDIT,
            op = %request.op,
            actor = %request.actor.login,
            level = %request.actor.level,
            request_id = %request.request_id,
            product = %request.product,
            class = class.map(tracing::field::display),
            peer_uid = peer.uid,
            caller = %peer.caller,
            node = node.map(tracing::field::display),
            outcome = %"returned_late",
            result = %failure.key,
            detail = ?clip(&failure.detail),
            elapsed_ms,
        ),
    }
}

pub(crate) fn abandoned(
    peer: Peer,
    node: Option<Id>,
    request: &Request,
    class: Option<&str>,
    awaited: &str,
    elapsed: Duration,
) {
    let elapsed_ms = elapsed.as_millis();
    tracing::info!(
        target: AUDIT,
        op = %request.op,
        actor = %request.actor.login,
        level = %request.actor.level,
        request_id = %request.request_id,
        product = %request.product,
        class = class.map(tracing::field::display),
        peer_uid = peer.uid,
        caller = %peer.caller,
        node = node.map(tracing::field::display),
        outcome = %"abandoned",
        awaited = ?awaited,
        elapsed_ms,
    );
}

pub(crate) fn duty_panicked(
    product: &str,
    node: Option<Id>,
    duty: &str,
    request_id: &str,
    message: &str,
) {
    tracing::error!(
        target: AUDIT,
        duty = %duty,
        request_id = %request_id,
        product = %product,
        caller = %Caller::Agent,
        node = node.map(tracing::field::display),
        outcome = %"panicked",
        detail = ?clip(message),
    );
}

pub(crate) struct Stop<'a> {
    pub(crate) op: &'a str,
    pub(crate) actor: &'a str,
    pub(crate) request_id: &'a str,
    pub(crate) product: &'a str,
    pub(crate) node: Option<Id>,
    pub(crate) peer_uid: u32,
    pub(crate) user: &'a str,
    pub(crate) uid: u32,
    pub(crate) sigterm: usize,
    pub(crate) sigkill: usize,
    pub(crate) rounds: usize,
}

pub(crate) fn processes_stopped(stop: &Stop<'_>) {
    tracing::info!(
        target: AUDIT,
        op = %stop.op,
        actor = %stop.actor,
        request_id = %stop.request_id,
        product = %stop.product,
        peer_uid = stop.peer_uid,
        node = stop.node.map(tracing::field::display),
        user = %stop.user,
        uid = stop.uid,
        sigterm = stop.sigterm,
        sigkill = stop.sigkill,
        rounds = stop.rounds,
        outcome = %"processes_stopped",
    );
}

pub(crate) struct SoftwareEnd<'a> {
    pub(crate) op: &'a str,
    pub(crate) actor: &'a str,
    pub(crate) level: &'a str,
    pub(crate) request_id: &'a str,
    pub(crate) product: &'a str,
    pub(crate) node: Option<Id>,
    pub(crate) program: &'a str,
    pub(crate) modules: &'a str,
    pub(crate) job: &'a str,
    pub(crate) error: Option<&'a Failure>,
    pub(crate) elapsed: Duration,
}

pub(crate) fn software_ended(end: &SoftwareEnd<'_>) {
    let elapsed_ms = end.elapsed.as_millis();
    match end.error {
        None => tracing::info!(
            target: AUDIT,
            op = %end.op,
            actor = %end.actor,
            level = %end.level,
            request_id = %end.request_id,
            product = %end.product,
            program = %end.program,
            modules = %end.modules,
            job = %end.job,
            node = end.node.map(tracing::field::display),
            outcome = %"software_done",
            elapsed_ms,
        ),
        Some(failure) => tracing::warn!(
            target: AUDIT,
            op = %end.op,
            actor = %end.actor,
            level = %end.level,
            request_id = %end.request_id,
            product = %end.product,
            program = %end.program,
            modules = %end.modules,
            job = %end.job,
            node = end.node.map(tracing::field::display),
            outcome = %failure.key,
            detail = ?clip(&failure.detail),
            elapsed_ms,
        ),
    }
}

pub(crate) fn frame(peer: Peer, node: Option<Id>, id: u64, failure: &Failure) {
    tracing::warn!(
        target: AUDIT,
        op = "-",
        actor = "-",
        level = "-",
        request_id = "-",
        product = "-",
        peer_uid = peer.uid,
        caller = %peer.caller,
        node = node.map(tracing::field::display),
        id,
        outcome = %failure.key,
        detail = ?clip(&failure.detail),
    );
}

pub(crate) fn refused_peer(peer: Option<u32>, admitted: u32, reason: &str) {
    match peer {
        Some(peer) => tracing::warn!(
            target: AUDIT,
            peer_uid = peer,
            admitted_uid = admitted,
            outcome = %"refused",
            reason = %reason,
        ),
        None => tracing::warn!(
            target: AUDIT,
            peer_uid = "-",
            admitted_uid = admitted,
            outcome = %"refused",
            reason = %reason,
        ),
    }
}

pub(crate) fn clip(detail: &str) -> &str {
    match detail.char_indices().nth(DETAIL_LIMIT) {
        Some((end, _)) => &detail[..end],
        None => detail,
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use serde_json::json;
    use tracing::Level;
    use tracing_subscriber::layer::SubscriberExt;

    use super::*;
    use crate::peer::Caller;
    use crate::protocol::Actor;

    #[derive(Clone, Default)]
    struct Buffer(Arc<Mutex<Vec<u8>>>);

    impl io::Write for Buffer {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    fn recorded(work: impl FnOnce()) -> String {
        let buffer = Buffer::default();
        let writer = buffer.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_writer(move || writer.clone())
            .with_ansi(false)
            .without_time()
            .finish();
        tracing::subscriber::with_default(subscriber, work);
        let bytes = buffer.0.lock().unwrap().clone();
        String::from_utf8(bytes).unwrap()
    }

    #[test]
    fn a_software_change_is_recorded_with_its_program_modules_and_job_and_again_at_its_end() {
        let request = |op: &str, args: Value| Request {
            id: 1,
            op: op.to_owned(),
            actor: Actor {
                login: "alice".to_owned(),
                level: "admin".to_owned(),
            },
            request_id: "req-1".to_owned(),
            product: "panel".to_owned(),
            node: None,
            args,
        };
        let peer = Peer {
            uid: 0,
            caller: Caller::Link,
        };
        let node = Id::generate();
        let install = request(
            "host.software.install",
            json!({ "program": "php", "modules": ["zip", "gd"] }),
        );
        let text = recorded(|| {
            operation(
                peer,
                Some(node),
                &install,
                None,
                &Ok(json!({ "job": "00676c0f2a1b2c3d" })),
                Duration::ZERO,
            );
        });
        let caller = format!("peer_uid=0 caller=link node={node} outcome=ok");
        let changed = format!("program=php modules=gd,zip job=00676c0f2a1b2c3d {caller}");
        assert!(text.contains(&changed), "{text}");
        let get = request("host.pkg.get", json!({ "name": "nginx" }));
        let text = recorded(|| operation(peer, None, &get, None, &Ok(json!({})), Duration::ZERO));
        assert!(!text.contains("program="), "{text}");
        assert!(!text.contains("node="), "{text}");
        let failure = Failure::new("host.error.interrupted", "the unit ended");
        let end = |node, error| SoftwareEnd {
            op: "host.software.install",
            actor: "alice",
            level: "admin",
            request_id: "req-1",
            product: "panel",
            node,
            program: "php",
            modules: "gd,zip",
            job: "00676c0f2a1b2c3d",
            error,
            elapsed: Duration::from_secs(5),
        };
        let text = recorded(|| {
            software_ended(&end(None, None));
            software_ended(&end(Some(node), None));
            software_ended(&end(Some(node), Some(&failure)));
        });
        let lines: Vec<&str> = text.lines().collect();
        let of_the_node = format!("job=00676c0f2a1b2c3d node={node} ");
        assert_eq!(lines.len(), 3, "{text}");
        assert!(lines[0].contains("job=00676c0f2a1b2c3d outcome=software_done elapsed_ms=5000"));
        assert!(
            lines[1].contains(&format!("{of_the_node}outcome=software_done")),
            "{text}"
        );
        assert!(lines[2].contains(&format!(
            "{of_the_node}outcome=host.error.interrupted detail=\"the unit ended\""
        )));
    }

    #[test]
    fn the_audit_target_stays_on_whatever_the_environment_filters() {
        let filter = filter(Some(EnvFilter::new("error"))).unwrap();
        let subscriber = tracing_subscriber::registry().with(filter);
        tracing::subscriber::with_default(subscriber, || {
            assert!(tracing::enabled!(target: AUDIT, Level::INFO));
            assert!(!tracing::enabled!(target: "keel_host_agent::agent", Level::INFO));
        });
    }
}
