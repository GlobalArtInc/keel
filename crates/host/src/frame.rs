use keel_sdk::serde::{Deserialize, Serialize};
use keel_sdk::serde_json::{self, Value};
use keel_sdk::types::{ErrorCode, Id, without_value};
use keel_sdk::{KeelError, Result};

use crate::api::Origin;

const DETAIL: &str = "detail";
const NODE: &str = "node";
const OUTCOME: &str = "outcome";
const NOTHING_DONE: &str = "none";
const NOT_KNOWN: &str = "unknown";
const REQUEST_LIMIT: usize = 1024 * 1024;
const KEY_LIMIT: usize = 128;
const DETAIL_LIMIT: usize = 4 * 1024;
const CUT: &str = "…";
pub(crate) const ERROR_FRAME: &str = "host.error.frame";
pub(crate) const ERROR_ARGS: &str = "host.error.args";
pub(crate) const ERROR_UNREACHABLE: &str = "host.error.unreachable";
pub(crate) const ERROR_TIMEOUT: &str = "host.error.timeout";
pub(crate) const ERROR_POLICY: &str = "host.error.policy";
pub(crate) const ERROR_RELOAD_FAILED: &str = "host.error.reload_failed";
pub(crate) const ERROR_NOT_FOUND: &str = "host.error.not_found";
pub(crate) const ERROR_EXEC_FAILED: &str = "host.error.exec_failed";
const ERROR_RENDER_FAILED: &str = "host.error.render_failed";
const ERROR_VALIDATE_FAILED: &str = "host.error.validate_failed";
pub(crate) const ERROR_UNAVAILABLE: &str = "host.error.unavailable";
pub(crate) const ERROR_BUSY: &str = "host.error.busy";
const ERROR_CONFLICT: &str = "host.error.conflict";
const ERROR_NO_SPACE: &str = "host.error.no_space";
const ERROR_DOWNLOAD: &str = "host.error.download";
const ERROR_UNSUPPORTED: &str = "host.error.unsupported";
const ERROR_CONFIG_BROKEN: &str = "host.error.config_broken";
const ERROR_PORT: &str = "host.error.port";
const ERROR_HELD: &str = "host.error.held";
pub(crate) const ERROR_FOREIGN: &str = "host.error.foreign";
const ERROR_STOPPED: &str = "host.error.stopped";
const ERROR_UNKNOWN_OP: &str = "host.error.unknown_op";
const ERROR_OUTDATED: &str = "host.error.outdated";
const ERROR_FROZEN: &str = "host.error.frozen";

#[derive(Serialize)]
#[serde(crate = "keel_sdk::serde")]
struct Request<'a> {
    id: u64,
    op: &'a str,
    actor: Actor<'a>,
    request_id: &'a str,
    product: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    node: Option<String>,
    args: &'a Value,
}

#[derive(Serialize)]
#[serde(crate = "keel_sdk::serde")]
struct Actor<'a> {
    login: &'a str,
    level: &'a str,
}

#[derive(Deserialize)]
#[serde(crate = "keel_sdk::serde")]
struct Answer {
    id: u64,
    ok: bool,
    #[serde(default)]
    data: Option<Value>,
    #[serde(default)]
    error: Option<Failure>,
}

#[derive(Deserialize)]
#[serde(crate = "keel_sdk::serde")]
struct Failure {
    key: String,
    #[serde(default)]
    detail: String,
}

enum Said {
    Done(Value),
    Refused(Failure),
}

pub(crate) fn request(
    id: u64,
    origin: &Origin,
    node: Option<&Id>,
    op: &str,
    args: &Value,
) -> Result<Vec<u8>> {
    let request = Request {
        id,
        op,
        actor: Actor {
            login: &origin.login,
            level: origin.level.as_str(),
        },
        request_id: &origin.request_id,
        product: &origin.product,
        node: node.map(Id::to_string),
        args,
    };
    let mut line =
        serde_json::to_vec(&request).map_err(|error| undone(failure(ERROR_ARGS, error), origin))?;
    if origin.node().is_some() && line.len() > REQUEST_LIMIT {
        let detail = format!("the request of {op} is over {REQUEST_LIMIT} bytes");
        return Err(undone(failure(ERROR_ARGS, detail), origin));
    }
    line.push(b'\n');
    Ok(line)
}

pub(crate) fn answer(id: u64, origin: &Origin, line: &[u8]) -> Result<Value> {
    match said(id, origin, line)? {
        Said::Done(data) => Ok(data),
        Said::Refused(refusal) => Err(refused(refusal, origin)),
    }
}

pub(crate) fn answer_of_node(
    id: u64,
    origin: &Origin,
    line: &[u8],
    op: &str,
    other: Option<&str>,
) -> Result<Value> {
    let refusal = match said(id, origin, line)? {
        Said::Done(data) => return Ok(data),
        Said::Refused(refusal) => limited(refusal, op, origin)?,
    };
    match (refusal.key.as_str(), other) {
        (ERROR_UNKNOWN_OP | ERROR_ARGS | ERROR_FRAME, Some(version)) => {
            Err(undone(failure(ERROR_OUTDATED, refusal.detail), origin)
                .param("op", op)
                .param("version", version))
        }
        _ => Err(refused(refusal, origin)),
    }
}

pub(crate) fn failure_of_job(key: String, detail: String, origin: &Origin) -> KeelError {
    let failed = Failure { key, detail };
    if origin.node().is_none() {
        return failure(&failed.key, failed.detail);
    }
    match limited(failed, "a job", origin) {
        Ok(Failure { key, detail }) => named(failure(&key, detail), origin),
        Err(unread) => unread,
    }
}

fn limited(refusal: Failure, what: &str, origin: &Origin) -> Result<Failure> {
    let Failure { key, mut detail } = refusal;
    if !is_key(&key) {
        let detail = format!("the node failed {what} with a key that is not one");
        return Err(unread(detail, origin));
    }
    if detail.len() > DETAIL_LIMIT {
        detail.truncate(detail.floor_char_boundary(DETAIL_LIMIT - CUT.len()));
        detail.push_str(CUT);
    }
    Ok(Failure { key, detail })
}

fn said(id: u64, origin: &Origin, line: &[u8]) -> Result<Said> {
    let answer: Answer =
        serde_json::from_slice(line).map_err(|error| unread(without_value(&error), origin))?;
    if answer.id != id {
        let detail = format!(
            "the agent answered the request {} to the request {id}",
            answer.id
        );
        return Err(unread(detail, origin));
    }
    match (answer.ok, answer.data, answer.error) {
        (true, data, _) => Ok(Said::Done(data.unwrap_or(Value::Null))),
        (false, _, Some(error)) => Ok(Said::Refused(error)),
        (false, _, None) => Err(unread(
            "the agent refused the request without an error",
            origin,
        )),
    }
}

fn refused(Failure { key, detail }: Failure, origin: &Origin) -> KeelError {
    let error = failure(&key, detail);
    match key.as_str() {
        ERROR_BUSY => undone(error, origin),
        ERROR_UNREACHABLE | ERROR_TIMEOUT | ERROR_OUTDATED | ERROR_FROZEN => unknown(error, origin),
        _ => named(error, origin),
    }
}

fn is_key(key: &str) -> bool {
    (1..=KEY_LIMIT).contains(&key.len())
        && key
            .bytes()
            .all(|byte| matches!(byte, b'a'..=b'z' | b'0'..=b'9' | b'_' | b'.'))
}

pub(crate) fn unread(detail: impl ToString, origin: &Origin) -> KeelError {
    unknown(failure(ERROR_FRAME, detail), origin)
}

pub(crate) fn undone(error: KeelError, origin: &Origin) -> KeelError {
    told(error, origin, NOTHING_DONE)
}

pub(crate) fn unknown(error: KeelError, origin: &Origin) -> KeelError {
    told(error, origin, NOT_KNOWN)
}

fn told(error: KeelError, origin: &Origin, outcome: &str) -> KeelError {
    match origin.node() {
        Some(_) => named(error, origin).param(OUTCOME, outcome),
        None => error,
    }
}

pub(crate) fn named(error: KeelError, origin: &Origin) -> KeelError {
    match origin.node() {
        Some(node) => error.param(NODE, node.to_string()),
        None => error,
    }
}

pub(crate) fn failure(key: &str, detail: impl ToString) -> KeelError {
    KeelError::with_key(code(key), key).param(DETAIL, detail.to_string())
}

fn code(key: &str) -> ErrorCode {
    match key {
        ERROR_POLICY => ErrorCode::Forbidden,
        ERROR_ARGS
        | ERROR_RENDER_FAILED
        | ERROR_VALIDATE_FAILED
        | ERROR_CONFIG_BROKEN
        | ERROR_UNSUPPORTED => ErrorCode::Validation,
        ERROR_NOT_FOUND => ErrorCode::NotFound,
        ERROR_BUSY | ERROR_CONFLICT | ERROR_PORT | ERROR_HELD | ERROR_FOREIGN | ERROR_STOPPED => {
            ErrorCode::Conflict
        }
        ERROR_UNAVAILABLE | ERROR_UNREACHABLE | ERROR_TIMEOUT | ERROR_NO_SPACE | ERROR_DOWNLOAD
        | ERROR_OUTDATED | ERROR_FROZEN => ErrorCode::Unavailable,
        _ => ErrorCode::Internal,
    }
}

#[cfg(test)]
mod tests {
    use keel_sdk::serde_json::json;
    use keel_sdk::types::Level;

    use super::*;

    fn origin() -> Origin {
        Origin {
            product: "dns".to_owned(),
            login: "alice".to_owned(),
            level: Level::User,
            request_id: "req-1a2b".to_owned(),
            node: None,
        }
    }

    fn there() -> Id {
        "01J9Q3W6B1R8N5X2K4T7M0V9Z3".parse().unwrap()
    }

    #[test]
    fn a_request_is_one_line_in_the_shape_of_the_protocol() {
        let line = request(
            1,
            &origin(),
            None,
            "host.template.apply",
            &json!({ "template": "bind/zone.j2" }),
        )
        .unwrap();
        assert_eq!(line.last(), Some(&b'\n'));
        assert_eq!(line.iter().filter(|byte| **byte == b'\n').count(), 1);
        let text = std::str::from_utf8(&line).unwrap().trim_end();
        assert_eq!(
            text,
            r#"{"id":1,"op":"host.template.apply","actor":{"login":"alice","level":"user"},"request_id":"req-1a2b","product":"dns","args":{"template":"bind/zone.j2"}}"#
        );
    }

    #[test]
    fn a_request_names_the_node_only_when_it_leaves_this_host() {
        let (node, args) = (there(), json!({ "template": "bind/zone.j2" }));
        let sent = |origin: &Origin, node: Option<&Id>| {
            let line = request(1, origin, node, "host.template.apply", &args).unwrap();
            String::from_utf8(line).unwrap()
        };
        let here = sent(&origin(), None);
        assert_eq!(sent(&origin().at(node), None), here);
        assert_eq!(
            sent(&origin().at(node), Some(&node)),
            here.replace(r#""args""#, r#""node":"01J9Q3W6B1R8N5X2K4T7M0V9Z3","args""#)
        );
    }

    #[test]
    fn a_request_to_a_node_is_no_longer_than_a_line_the_agent_reads() {
        let node = there();
        let length = |origin: &Origin, fill: usize| {
            request(
                1,
                origin,
                origin.node(),
                "probe.put",
                &json!("x".repeat(fill)),
            )
            .map(|line| line.len())
        };
        let empty = length(&origin().at(node), 0).unwrap();
        let fits = REQUEST_LIMIT + 1 - empty;
        assert_eq!(length(&origin().at(node), fits).unwrap(), REQUEST_LIMIT + 1);
        let error = length(&origin().at(node), fits + 1).unwrap_err();
        assert_eq!(error.key(), ERROR_ARGS);
        assert_eq!(error.params()[OUTCOME], NOTHING_DONE);
        assert_eq!(error.params()[NODE], node.to_string());
        assert!(length(&origin(), REQUEST_LIMIT).is_ok());
    }

    #[test]
    fn an_answer_yields_its_data_or_its_keyed_error_with_the_detail() {
        let answer = |id: u64, line: &[u8]| answer(id, &origin(), line);
        assert_eq!(
            answer(1, br#"{"id":1,"ok":true,"data":{"changed":true}}"#).unwrap(),
            json!({ "changed": true })
        );
        let error = answer(
            2,
            br#"{"id":2,"ok":false,"error":{"key":"host.error.validate_failed","detail":"nginx: [emerg] unknown directive"}}"#,
        )
        .unwrap_err();
        assert_eq!(error.code(), ErrorCode::Validation);
        assert_eq!(error.key(), "host.error.validate_failed");
        assert_eq!(
            error.params()[DETAIL],
            json!("nginx: [emerg] unknown directive")
        );
        let other = answer(3, br#"{"id":4,"ok":true,"data":null}"#).unwrap_err();
        assert_eq!(other.key(), ERROR_FRAME);
        assert_eq!(
            answer(5, b"not json").unwrap_err().code(),
            ErrorCode::Internal
        );
        let unfit = answer(5, br#"{"id":5,"ok":"hunter2"}"#).unwrap_err();
        assert_eq!(unfit.params()[DETAIL], "invalid type, expected a boolean");
        assert_eq!(
            answer(6, br#"{"id":6,"ok":false}"#).unwrap_err().key(),
            ERROR_FRAME
        );
    }

    #[test]
    fn every_key_of_the_agent_maps_to_the_code_its_envelope_carries() {
        let expected = [
            ("host.error.policy", ErrorCode::Forbidden),
            ("host.error.args", ErrorCode::Validation),
            ("host.error.render_failed", ErrorCode::Validation),
            ("host.error.validate_failed", ErrorCode::Validation),
            ("host.error.config_broken", ErrorCode::Validation),
            ("host.error.not_found", ErrorCode::NotFound),
            ("host.error.unavailable", ErrorCode::Unavailable),
            ("host.error.unreachable", ErrorCode::Unavailable),
            ("host.error.timeout", ErrorCode::Unavailable),
            ("host.error.unsupported", ErrorCode::Validation),
            ("host.error.busy", ErrorCode::Conflict),
            ("host.error.conflict", ErrorCode::Conflict),
            ("host.error.no_space", ErrorCode::Unavailable),
            ("host.error.download", ErrorCode::Unavailable),
            ("host.error.port", ErrorCode::Conflict),
            ("host.error.held", ErrorCode::Conflict),
            ("host.error.foreign", ErrorCode::Conflict),
            ("host.error.stopped", ErrorCode::Conflict),
            ("host.error.outdated", ErrorCode::Unavailable),
            ("host.error.frozen", ErrorCode::Unavailable),
            ("host.error.interrupted", ErrorCode::Internal),
            (ERROR_RELOAD_FAILED, ErrorCode::Internal),
            ("host.error.exec_failed", ErrorCode::Internal),
            ("host.error.io", ErrorCode::Internal),
            ("host.error.frame", ErrorCode::Internal),
            ("host.error.unknown_op", ErrorCode::Internal),
            ("vm.error.domain", ErrorCode::Internal),
        ];
        for (key, code) in expected {
            let error = failure(key, "detail");
            assert_eq!(error.code(), code, "{key}");
            assert_eq!(error.key(), key);
        }
    }

    #[test]
    fn a_refusal_of_a_call_on_a_node_tells_whether_the_same_request_may_be_sent_again() {
        let line = |key: &str| {
            json!({ "id": 1, "ok": false, "error": { "key": key, "detail": "no" } }).to_string()
        };
        let cases = [
            (line("host.error.busy"), Some(NOTHING_DONE)),
            (line("host.error.timeout"), Some(NOT_KNOWN)),
            (line("host.error.unreachable"), Some(NOT_KNOWN)),
            (line("host.error.outdated"), Some(NOT_KNOWN)),
            (line("host.error.frozen"), Some(NOT_KNOWN)),
            (line("host.error.frame"), None),
            (line("host.error.policy"), None),
            (line("vm.machine.error.epoch"), None),
            ("not json".to_owned(), Some(NOT_KNOWN)),
            (r#"{"id":2,"ok":true}"#.to_owned(), Some(NOT_KNOWN)),
            (r#"{"id":1,"ok":false}"#.to_owned(), Some(NOT_KNOWN)),
        ];
        let node = there();
        for (line, outcome) in cases {
            let error = answer(1, &origin().at(node), line.as_bytes()).unwrap_err();
            let told = error.params().get(OUTCOME).and_then(Value::as_str);
            assert_eq!(told, outcome, "{line}");
            assert_eq!(error.params()[NODE], node.to_string(), "{line}");
            let plain = answer(1, &origin(), line.as_bytes()).unwrap_err();
            assert_eq!(plain.key(), error.key(), "{line}");
            let params: Vec<&str> = plain.params().keys().map(String::as_str).collect();
            assert_eq!(params, [DETAIL], "{line}");
        }
    }
}
