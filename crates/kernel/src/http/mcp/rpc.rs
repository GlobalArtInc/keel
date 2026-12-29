use std::borrow::Cow;

use axum::Json;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde_json::{Map, Value, json};

use crate::http::reply;

pub(super) const MODERN: &str = "2026-07-28";
pub(super) const LEGACY: [&str; 2] = ["2025-11-25", "2025-06-18"];
pub(super) const INITIALIZE: &str = "initialize";
pub(super) const PING: &str = "ping";
pub(super) const DISCOVER: &str = "server/discover";
pub(super) const TOOLS_LIST: &str = "tools/list";
pub(super) const TOOLS_CALL: &str = "tools/call";
pub(super) const NAME: &str = "name";

const VERSION: &str = "2.0";
const PROTOCOL_HEADER: &str = "mcp-protocol-version";
const METHOD_HEADER: &str = "mcp-method";
const NAME_HEADER: &str = "mcp-name";
const META: &str = "_meta";
const META_PROTOCOL: &str = "io.modelcontextprotocol/protocolVersion";
const META_CAPABILITIES: &str = "io.modelcontextprotocol/clientCapabilities";
const META_SERVER: &str = "io.modelcontextprotocol/serverInfo";
const ENCODED_START: &str = "=?base64?";
const ENCODED_END: &str = "?=";
const TTL_MS: u64 = 60_000;

const PARSE_ERROR: i64 = -32700;
const INVALID_REQUEST: i64 = -32600;
const METHOD_NOT_FOUND: i64 = -32601;
const INVALID_PARAMS: i64 = -32602;
const HEADER_MISMATCH: i64 = -32020;
const UNSUPPORTED_VERSION: i64 = -32022;

#[derive(Debug)]
pub(super) struct Asked {
    pub(super) id: Option<Value>,
    pub(super) method: String,
    pub(super) params: Map<String, Value>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Era {
    Modern,
    Legacy,
}

#[derive(Debug)]
pub(super) struct Fault {
    status: StatusCode,
    code: i64,
    message: &'static str,
    data: Option<Box<Value>>,
}

impl Fault {
    fn refused(code: i64, message: &'static str) -> Self {
        Self {
            status: StatusCode::BAD_REQUEST,
            code,
            message,
            data: None,
        }
    }

    pub(super) fn params(message: &'static str) -> Self {
        Self {
            status: StatusCode::OK,
            code: INVALID_PARAMS,
            message,
            data: None,
        }
    }

    pub(super) fn method(era: Era) -> Self {
        Self {
            status: match era {
                Era::Modern => StatusCode::NOT_FOUND,
                Era::Legacy => StatusCode::OK,
            },
            code: METHOD_NOT_FOUND,
            message: "The method is not found",
            data: None,
        }
    }

    fn unsupported(requested: &str) -> Self {
        let supported: Vec<&str> = [MODERN].into_iter().chain(LEGACY).collect();
        Self {
            data: Some(Box::new(
                json!({ "supported": supported, "requested": requested }),
            )),
            ..Self::refused(UNSUPPORTED_VERSION, "The protocol version is not supported")
        }
    }

    pub(super) fn respond(self, id: Option<Value>) -> Response {
        let mut error = json!({ "code": self.code, "message": self.message });
        if let Some(data) = self.data {
            error["data"] = *data;
        }
        let id = id.unwrap_or(Value::Null);
        let body = Json(json!({ "jsonrpc": VERSION, "id": id, "error": error }));
        reply::uncached((self.status, body).into_response())
    }
}

pub(super) fn answered(id: Value, result: Map<String, Value>) -> Response {
    let body = Json(json!({ "jsonrpc": VERSION, "id": id, "result": result }));
    reply::uncached(body.into_response())
}

pub(super) fn read(bytes: &[u8]) -> Result<Asked, Fault> {
    let invalid = || Fault::refused(INVALID_REQUEST, "The body is not one JSON-RPC 2.0 request");
    let message: Value = serde_json::from_slice(bytes)
        .map_err(|_| Fault::refused(PARSE_ERROR, "The body is not JSON"))?;
    let Value::Object(mut message) = message else {
        return Err(invalid());
    };
    if message.get("jsonrpc").and_then(Value::as_str) != Some(VERSION) {
        return Err(invalid());
    }
    let id = match message.remove("id") {
        None => None,
        Some(id) if is_id(&id) => Some(id),
        Some(_) => return Err(invalid()),
    };
    let method = match message.remove("method") {
        Some(Value::String(method)) if !method.is_empty() => method,
        _ => return Err(invalid()),
    };
    let params = match message.remove("params") {
        None => Map::new(),
        Some(Value::Object(params)) => params,
        Some(_) => {
            return Err(Fault::refused(
                INVALID_PARAMS,
                "The params are not an object",
            ));
        }
    };
    Ok(Asked { id, method, params })
}

fn is_id(id: &Value) -> bool {
    match id {
        Value::String(_) => true,
        Value::Number(number) => number.is_i64() || number.is_u64(),
        _ => false,
    }
}

pub(super) fn era(asked: &Asked, headers: &HeaderMap) -> Result<Era, Fault> {
    let version = sole(headers, PROTOCOL_HEADER)?;
    let meta = asked.params.get(META).and_then(Value::as_object);
    if let Some(meta) = meta
        && let Some(requested) = meta.get(META_PROTOCOL)
    {
        modern(asked, meta, requested, version, headers)?;
        return Ok(Era::Modern);
    }
    if asked.method == INITIALIZE {
        return Ok(Era::Legacy);
    }
    match version {
        None => Err(Fault::refused(
            HEADER_MISMATCH,
            "The MCP-Protocol-Version header is missing",
        )),
        Some(version) if LEGACY.contains(&version) => Ok(Era::Legacy),
        Some(MODERN) => Err(Fault::refused(
            INVALID_PARAMS,
            "params._meta does not carry the protocol version",
        )),
        Some(version) => Err(Fault::unsupported(version)),
    }
}

fn modern(
    asked: &Asked,
    meta: &Map<String, Value>,
    requested: &Value,
    version: Option<&str>,
    headers: &HeaderMap,
) -> Result<(), Fault> {
    let Some(requested) = requested.as_str() else {
        return Err(Fault::refused(
            INVALID_PARAMS,
            "The protocol version in params._meta is not a string",
        ));
    };
    if requested != MODERN {
        return Err(Fault::unsupported(requested));
    }
    if version != Some(MODERN) {
        return Err(Fault::refused(
            HEADER_MISMATCH,
            "The MCP-Protocol-Version header does not match params._meta",
        ));
    }
    if sole(headers, METHOD_HEADER)? != Some(asked.method.as_str()) {
        return Err(Fault::refused(
            HEADER_MISMATCH,
            "The Mcp-Method header does not match the method",
        ));
    }
    if asked.method == TOOLS_CALL
        && let Some(name) = asked.params.get(NAME).and_then(Value::as_str)
        && sole(headers, NAME_HEADER)?.and_then(decoded).as_deref() != Some(name)
    {
        return Err(Fault::refused(
            HEADER_MISMATCH,
            "The Mcp-Name header does not match params.name",
        ));
    }
    if !meta.get(META_CAPABILITIES).is_some_and(Value::is_object) {
        return Err(Fault::refused(
            INVALID_PARAMS,
            "params._meta does not carry the client capabilities",
        ));
    }
    Ok(())
}

fn sole<'a>(headers: &'a HeaderMap, name: &str) -> Result<Option<&'a str>, Fault> {
    let mut values = headers.get_all(name).iter();
    let Some(value) = values.next() else {
        return Ok(None);
    };
    match (value.to_str(), values.next()) {
        (Ok(value), None) => Ok(Some(value.trim())),
        _ => Err(Fault::refused(
            HEADER_MISMATCH,
            "A protocol header is repeated or unreadable",
        )),
    }
}

fn decoded(value: &str) -> Option<Cow<'_, str>> {
    let Some(encoded) = value
        .strip_prefix(ENCODED_START)
        .and_then(|rest| rest.strip_suffix(ENCODED_END))
    else {
        return Some(Cow::Borrowed(value));
    };
    let bytes = STANDARD.decode(encoded).ok()?;
    String::from_utf8(bytes).ok().map(Cow::Owned)
}

pub(super) fn handshake(params: &Map<String, Value>, instructions: &str) -> Map<String, Value> {
    let asked = params.get("protocolVersion").and_then(Value::as_str);
    let version = LEGACY
        .into_iter()
        .find(|known| asked == Some(*known))
        .unwrap_or(LEGACY[0]);
    object([
        ("protocolVersion", json!(version)),
        ("capabilities", capabilities()),
        ("serverInfo", server()),
        ("instructions", json!(instructions)),
    ])
}

pub(super) fn discovery(instructions: &str) -> Map<String, Value> {
    let supported: Vec<&str> = [MODERN].into_iter().chain(LEGACY).collect();
    object([
        ("supportedVersions", json!(supported)),
        ("capabilities", capabilities()),
        ("instructions", json!(instructions)),
    ])
}

pub(super) fn finished(era: Era, mut result: Map<String, Value>) -> Map<String, Value> {
    if era == Era::Modern {
        result.insert("resultType".to_owned(), json!("complete"));
        result.insert(META.to_owned(), json!({ META_SERVER: server() }));
    }
    result
}

pub(super) fn cacheable(era: Era, mut result: Map<String, Value>) -> Map<String, Value> {
    if era == Era::Modern {
        result.insert("ttlMs".to_owned(), json!(TTL_MS));
        result.insert("cacheScope".to_owned(), json!("private"));
    }
    finished(era, result)
}

pub(super) fn object<const N: usize>(members: [(&str, Value); N]) -> Map<String, Value> {
    members
        .into_iter()
        .map(|(name, value)| (name.to_owned(), value))
        .collect()
}

fn capabilities() -> Value {
    json!({ "tools": {} })
}

fn server() -> Value {
    json!({ "name": "keel", "title": "Keel", "version": env!("CARGO_PKG_VERSION") })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_in_a_header_is_plain_or_base64_and_a_broken_encoding_is_no_name() {
        assert_eq!(decoded("keel_read").as_deref(), Some("keel_read"));
        assert_eq!(
            decoded("=?base64?a2VlbF9yZWFk?=").as_deref(),
            Some("keel_read")
        );
        assert_eq!(decoded("=?base64?a2Vl*?="), None);
        assert_eq!(decoded("=?base64?/w==?="), None);
    }

    #[test]
    fn only_one_request_with_a_plain_id_is_read() {
        let code = |body: &str| read(body.as_bytes()).map_err(|fault| fault.code);
        for body in [
            "[]",
            "7",
            r#"{ "id": 1, "method": "ping" }"#,
            r#"{ "jsonrpc": "2.0", "id": null, "method": "ping" }"#,
            r#"{ "jsonrpc": "2.0", "id": 1.5, "method": "ping" }"#,
            r#"{ "jsonrpc": "2.0", "id": 1, "result": {} }"#,
        ] {
            assert_eq!(code(body).err(), Some(INVALID_REQUEST), "{body}");
        }
        assert_eq!(code("{").err(), Some(PARSE_ERROR));
        assert_eq!(
            code(r#"{ "jsonrpc": "2.0", "id": 1, "method": "ping", "params": [] }"#).err(),
            Some(INVALID_PARAMS)
        );
        let asked = read(br#"{ "jsonrpc": "2.0", "method": "notifications/initialized" }"#)
            .expect("a notification");
        assert_eq!(asked.id, None);
    }
}
