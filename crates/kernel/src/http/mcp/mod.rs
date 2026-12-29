mod answer;
mod pace;
mod rpc;
mod tools;

use std::net::{IpAddr, Ipv4Addr};
use std::sync::Arc;
use std::time::Instant;

use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::header::{
    ALLOW, CONTENT_LENGTH, CONTENT_TYPE, HeaderName, ORIGIN, RETRY_AFTER, WWW_AUTHENTICATE,
};
use axum::http::request::Parts;
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use futures::StreamExt;
use keel_sdk::runtime::Db;
use keel_sdk::system::{Client, assistant_enabled};
use keel_sdk::{KeelError, SettingsSource};
use keel_types::{AssistantScope, Level, Principal, Scope, Via};
use serde_json::Map;
use tokio::time::timeout;

use super::Shared;
use super::auth::{self, Identified, ON_BEHALF_OF, ON_BEHALF_REFUSED, Unidentified, Zone};
use super::live::Live;
use super::proxy;
use super::reply;
use rpc::{Era, Fault};
use tools::Desk;

pub(super) use pace::Pace;

const BODY_LIMIT: usize = 64 * 1024;
const JSON: &str = "application/json";
const METHOD_KEY: &str = "keel.error.assistant.method";
const CONTENT_TYPE_KEY: &str = "keel.error.assistant.content_type";
const RATE_KEY: &str = "keel.error.assistant.rate";

#[derive(Debug)]
struct Caller {
    principal: Principal,
    scope: AssistantScope,
    client: Client,
    zone: Zone,
}

#[derive(Debug)]
struct Refusal {
    status: StatusCode,
    error: KeelError,
    header: Option<(HeaderName, HeaderValue)>,
}

impl Refusal {
    fn new(status: StatusCode, error: KeelError) -> Self {
        Self {
            status,
            error,
            header: None,
        }
    }

    fn with(self, name: HeaderName, value: HeaderValue) -> Self {
        Self {
            header: Some((name, value)),
            ..self
        }
    }

    fn unauthenticated() -> Self {
        Self::new(
            StatusCode::UNAUTHORIZED,
            KeelError::unauthenticated("keel.error.unauthenticated"),
        )
        .with(WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"))
    }

    fn too_many(seconds: u64) -> Self {
        Self::new(
            StatusCode::TOO_MANY_REQUESTS,
            KeelError::rate_limited(RATE_KEY).param("seconds", seconds),
        )
        .with(RETRY_AFTER, HeaderValue::from(seconds))
    }

    fn unavailable() -> Self {
        Self::new(
            StatusCode::SERVICE_UNAVAILABLE,
            KeelError::unavailable("keel.error.unavailable"),
        )
    }

    fn too_large() -> Self {
        Self::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            KeelError::validation("keel.error.body_too_large").param("limit", BODY_LIMIT),
        )
    }

    fn broken(error: axum::Error) -> Self {
        Self::new(
            StatusCode::BAD_REQUEST,
            KeelError::validation("keel.error.body_not_json").source(error),
        )
    }

    fn respond(self, request_id: &str) -> Response {
        let mut response = reply::error(self.error, request_id);
        *response.status_mut() = self.status;
        if let Some((name, value)) = self.header {
            response.headers_mut().insert(name, value);
        }
        reply::uncached(response)
    }
}

pub(super) async fn serve(
    State(state): State<Arc<Shared>>,
    live: Live,
    request: Request,
) -> Response {
    let request_id = reply::request_id_in(request.extensions());
    let db = Db::from_connection(state.db.clone());
    let settings = live.registry.services().get::<dyn SettingsSource>();
    match assistant_enabled(settings.as_deref(), &db).await {
        Ok(true) => {}
        Ok(false) => return reply::error(super::unrouted(request.uri().path()), &request_id),
        Err(error) => {
            tracing::error!(
                request_id,
                error = ?error,
                "whether assistants may connect could not be read; the request is refused"
            );
            return Refusal::unavailable().respond(&request_id);
        }
    }
    let (parts, body) = request.into_parts();
    answered(&state, &live, &parts, body, &db, &request_id)
        .await
        .unwrap_or_else(|refusal| refusal.respond(&request_id))
}

async fn answered(
    state: &Shared,
    live: &Live,
    parts: &Parts,
    body: Body,
    db: &Db,
    request_id: &str,
) -> Result<Response, Refusal> {
    acceptable(state, parts)?;
    let caller = admitted(state, live, parts, db, request_id).await?;
    let turn = state.assistants.turn(caller.scope.token, Instant::now());
    let bytes = read(state, body).await?;
    let late = turn.as_ref().err().copied();
    let paced = |fault: Fault, id| match late {
        Some(seconds) => Err(Refusal::too_many(seconds)),
        None => Ok(fault.respond(id)),
    };
    let asked = match rpc::read(&bytes) {
        Ok(asked) => asked,
        Err(fault) => return paced(fault, None),
    };
    let era = match rpc::era(&asked, &parts.headers) {
        Ok(era) => era,
        Err(fault) => return paced(fault, asked.id),
    };
    if let Some(seconds) = late
        && (asked.method != rpc::TOOLS_CALL || asked.id.is_none())
    {
        return Err(Refusal::too_many(seconds));
    }
    let Some(id) = asked.id else {
        return Ok(reply::uncached(StatusCode::ACCEPTED.into_response()));
    };
    let result = match (era, asked.method.as_str()) {
        (Era::Legacy, rpc::INITIALIZE) => {
            rpc::handshake(&asked.params, &tools::instructions(&caller.scope))
        }
        (Era::Legacy, rpc::PING) => Map::new(),
        (Era::Modern, rpc::DISCOVER) => {
            rpc::cacheable(era, rpc::discovery(&tools::instructions(&caller.scope)))
        }
        (_, rpc::TOOLS_LIST) => rpc::cacheable(era, tools::list(&caller.scope)),
        (_, rpc::TOOLS_CALL) => {
            let desk = Desk {
                live,
                caller: &caller,
                patience: state.options.assistant_patience,
                request_id,
            };
            match tools::call(&desk, asked.params, turn).await {
                Ok(result) => rpc::finished(era, result),
                Err(fault) => return Ok(fault.respond(Some(id))),
            }
        }
        _ => return Ok(Fault::method(era).respond(Some(id))),
    };
    Ok(rpc::answered(id, result))
}

fn acceptable(state: &Shared, parts: &Parts) -> Result<(), Refusal> {
    let headers = &parts.headers;
    if parts.method != Method::POST {
        return Err(Refusal::new(
            StatusCode::METHOD_NOT_ALLOWED,
            KeelError::validation(METHOD_KEY),
        )
        .with(ALLOW, HeaderValue::from_static("POST")));
    }
    let trusted = &state.options.trusted_proxies;
    let trusted_peer = proxy::is_trusted(proxy::peer(&parts.extensions), trusted);
    let authority = proxy::authority(headers, &parts.uri, trusted_peer);
    if unclear_origin(headers) || auth::cross_site(&parts.method, headers, authority) {
        return Err(Refusal::new(
            StatusCode::FORBIDDEN,
            KeelError::forbidden("keel.error.cross_site"),
        ));
    }
    if headers.contains_key(ON_BEHALF_OF) {
        return Err(Refusal::new(
            StatusCode::FORBIDDEN,
            KeelError::forbidden(ON_BEHALF_REFUSED),
        ));
    }
    if !is_json(headers) {
        return Err(Refusal::new(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            KeelError::validation(CONTENT_TYPE_KEY),
        ));
    }
    let declared = headers
        .get(CONTENT_LENGTH)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<usize>().ok());
    if declared.is_some_and(|length| length > BODY_LIMIT) {
        return Err(Refusal::too_large());
    }
    Ok(())
}

fn unclear_origin(headers: &HeaderMap) -> bool {
    let mut origins = headers.get_all(ORIGIN).iter();
    origins
        .next()
        .is_some_and(|origin| origin.to_str().is_err())
        || origins.next().is_some()
}

fn is_json(headers: &HeaderMap) -> bool {
    headers
        .get(CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .is_some_and(|kind| kind.trim().eq_ignore_ascii_case(JSON))
}

async fn admitted(
    state: &Shared,
    live: &Live,
    parts: &Parts,
    db: &Db,
    request_id: &str,
) -> Result<Caller, Refusal> {
    let client = auth::client(
        &parts.headers,
        &parts.extensions,
        &state.options.trusted_proxies,
    );
    let Some(credential) = auth::assistant_credential(&parts.headers) else {
        return Err(Refusal::unauthenticated());
    };
    let address = client.ip.unwrap_or(IpAddr::V4(Ipv4Addr::UNSPECIFIED));
    state
        .assistants
        .knock(address, Instant::now())
        .map_err(Refusal::too_many)?;
    let Identified {
        principal,
        client,
        zone,
    } = match auth::identify(live, &credential, None, client, db).await {
        Ok(identified) => identified,
        Err(Unidentified::Refused(error)) if auth::refuses(&error) => {
            return Err(Refusal::unauthenticated());
        }
        Err(Unidentified::Refused(error) | Unidentified::Unread(error)) => {
            state.assistants.known(address);
            tracing::error!(
                request_id,
                error = ?error,
                "the token of an assistant could not be checked; the request is refused"
            );
            return Err(Refusal::unavailable());
        }
    };
    let Some(scope) = own_scope(&principal) else {
        tracing::error!(
            request_id,
            "an authenticator answered an assistant with another kind of access; the request is refused"
        );
        return Err(Refusal::unauthenticated());
    };
    state.assistants.known(address);
    Ok(Caller {
        principal,
        scope,
        client,
        zone,
    })
}

fn own_scope(principal: &Principal) -> Option<AssistantScope> {
    match &principal.scope {
        Scope::Assistant(scope)
            if principal.assistant.as_ref() == Some(scope)
                && principal.via == Via::Http
                && principal.actor.is_none()
                && principal.level != Level::Guest =>
        {
            Some(*scope)
        }
        _ => None,
    }
}

async fn read(state: &Shared, body: Body) -> Result<Vec<u8>, Refusal> {
    timeout(state.options.guest_patience, collected(body))
        .await
        .unwrap_or_else(|_| {
            Err(Refusal::new(
                StatusCode::REQUEST_TIMEOUT,
                KeelError::unavailable("keel.error.timeout"),
            ))
        })
}

async fn collected(body: Body) -> Result<Vec<u8>, Refusal> {
    let mut stream = body.into_data_stream();
    let mut bytes = Vec::new();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(Refusal::broken)?;
        if bytes.len().saturating_add(chunk.len()) > BODY_LIMIT {
            return Err(Refusal::too_large());
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}
