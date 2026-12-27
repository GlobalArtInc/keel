use std::sync::Arc;

use axum::extract::State;
use axum::extract::ws::WebSocketUpgrade;
use axum::extract::ws::rejection::WebSocketUpgradeRejection;
use axum::http::header::{ORIGIN, SEC_WEBSOCKET_ACCEPT, SEC_WEBSOCKET_KEY};
use axum::http::{HeaderMap, HeaderValue, Version};
use axum::response::Response;
use keel_sdk::KeelError;
use keel_sdk::system::Credential;
use keel_types::Level;
use tokio::sync::{oneshot, watch};
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::handshake::derive_accept_key;

use super::tickets::{Holder, Parked, is_ticket};
use super::warrant::{Lapse, Warrant};
use super::{ERROR_DRAINING, ERROR_TICKET, ERROR_UNAUTHENTICATED, PipeOptions, Reason, relay};
use crate::http::auth::{self, Caller};
use crate::http::events::draining;
use crate::http::live::Live;
use crate::http::{Shared, reply};

const PROTOCOL: &str = "keel.pipe.1";
const FRAME_LIMIT: usize = 64 * 1024;
const WRITE_LIMIT: usize = 256 * 1024;
const ERROR_UPGRADE: &str = "keel.error.pipe_upgrade";
const ERROR_CROSS_SITE: &str = "keel.error.cross_site";
const ERROR_INTERNAL: &str = "keel.error.internal";

pub(in crate::http) async fn serve(
    State(state): State<Arc<Shared>>,
    live: Live,
    caller: Caller,
    version: Version,
    headers: HeaderMap,
    upgrade: Result<WebSocketUpgrade, WebSocketUpgradeRejection>,
) -> Response {
    let request_id = caller.request_id.clone();
    match redeem(&state, live, caller, version, &headers, upgrade).await {
        Ok(response) => response,
        Err(error) => reply::error(error, &request_id),
    }
}

async fn redeem(
    state: &Shared,
    live: Live,
    caller: Caller,
    version: Version,
    headers: &HeaderMap,
    upgrade: Result<WebSocketUpgrade, WebSocketUpgradeRejection>,
) -> Result<Response, KeelError> {
    let Caller {
        request_id,
        principal,
        client,
        ..
    } = caller;
    let upgrade =
        upgrade.map_err(|rejection| KeelError::validation(ERROR_UPGRADE).source(rejection))?;
    let unauthenticated = || KeelError::unauthenticated(ERROR_UNAUTHENTICATED);
    let holder = Holder::of(headers, &principal)
        .filter(|_| principal.level != Level::Guest)
        .ok_or_else(unauthenticated)?;
    if state.readiness.is_draining() {
        return Err(KeelError::unavailable(ERROR_DRAINING));
    }
    if by_cookie(headers) && !names_origin(headers) {
        return Err(KeelError::forbidden(ERROR_CROSS_SITE));
    }
    let refused = |cause: &str| {
        tracing::debug!(
            request_id,
            principal = %principal.id,
            cause,
            "a ticket of a byte stream was refused"
        );
        KeelError::forbidden(ERROR_TICKET)
    };
    let ticket = offered(upgrade.requested_protocols()).ok_or_else(|| refused("malformed"))?;
    let proof = proof_over_http2(version, headers)?;
    let ip = client.ip.map(tracing::field::display);
    let mut warrant =
        Warrant::of(state, live, headers, principal.clone(), client).ok_or_else(unauthenticated)?;
    let parked = state
        .pipes
        .claim(ticket)
        .ok_or_else(|| refused("unknown"))?;
    if parked.holder != holder {
        tracing::warn!(
            request_id,
            principal = %principal.id,
            ip,
            opening = parked.journey.passage().request_id(),
            function = parked.journey.passage().function(),
            "a ticket of a byte stream was presented by another caller and is spent"
        );
        parked.journey.ends(Reason::Refused);
        tokio::spawn(async move { parked.close() });
        return Err(KeelError::forbidden(ERROR_TICKET));
    }
    let mut drained = state.readiness.drained();
    let checked = tokio::select! {
        biased;
        () = draining(&mut drained) => {
            Err((Reason::Draining, KeelError::unavailable(ERROR_DRAINING)))
        }
        checked = warrant.prove(parked.journey.passage()) => checked.map_err(|lapse| match lapse {
            Lapse::Lost(error) => (Reason::Refused, error),
            Lapse::Unread(error) => (Reason::Failed, error),
        }),
    };
    if let Err((reason, error)) = checked {
        parked.journey.ends(reason);
        parked.close();
        return Err(error);
    }
    let options = state.options.pipes.clone();
    let mut response = accept(upgrade, parked, warrant, drained, options);
    if let Some(proof) = proof {
        response.headers_mut().insert(SEC_WEBSOCKET_ACCEPT, proof);
    }
    Ok(response)
}

fn accept(
    mut upgrade: WebSocketUpgrade,
    parked: Parked,
    warrant: Warrant,
    mut drained: watch::Receiver<bool>,
    options: PipeOptions,
) -> Response {
    let (arrive, arrived) = oneshot::channel();
    tokio::spawn(async move {
        let socket = tokio::select! {
            biased;
            arrived = timeout(options.ticket_life, arrived) => arrived.ok().and_then(Result::ok),
            () = draining(&mut drained) => {
                parked.journey.ends(Reason::Draining);
                None
            }
        };
        let Some(socket) = socket else {
            tracing::debug!(
                request_id = parked.journey.passage().request_id(),
                function = parked.journey.passage().function(),
                "the handshake of a byte stream did not finish"
            );
            parked.close();
            return;
        };
        let Parked {
            stream, journey, ..
        } = parked;
        relay::run(socket, stream, journey, warrant, drained, options).await;
    });
    upgrade.set_selected_protocol(HeaderValue::from_static(PROTOCOL));
    upgrade
        .max_message_size(FRAME_LIMIT)
        .max_frame_size(FRAME_LIMIT)
        .write_buffer_size(0)
        .max_write_buffer_size(WRITE_LIMIT)
        .on_upgrade(async move |socket| drop(arrive.send(socket)))
}

fn proof_over_http2(
    version: Version,
    headers: &HeaderMap,
) -> Result<Option<HeaderValue>, KeelError> {
    if version != Version::HTTP_2 {
        return Ok(None);
    }
    // https://www.rfc-editor.org/rfc/rfc6455#section-4.2.2
    headers
        .get(SEC_WEBSOCKET_KEY)
        .map(|key| HeaderValue::try_from(derive_accept_key(key.as_bytes())))
        .transpose()
        .map_err(|error| KeelError::internal(ERROR_INTERNAL).source(error))
}

fn by_cookie(headers: &HeaderMap) -> bool {
    matches!(auth::credential(headers), Some(Credential::Session(_)))
}

fn names_origin(headers: &HeaderMap) -> bool {
    headers
        .get(ORIGIN)
        .is_some_and(|origin| origin.to_str().is_ok())
}

fn offered<'a>(protocols: impl Iterator<Item = &'a HeaderValue>) -> Option<&'a str> {
    let mut named = false;
    let mut ticket = None;
    for protocol in protocols {
        match protocol.to_str().ok()? {
            PROTOCOL if !named => named = true,
            offer if ticket.is_none() && is_ticket(offer) => ticket = Some(offer),
            _ => return None,
        }
    }
    ticket.filter(|_| named)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ticket_of(offers: &[&str]) -> Option<String> {
        let offers: Vec<HeaderValue> = offers
            .iter()
            .map(|offer| HeaderValue::from_str(offer).expect("a header value"))
            .collect();
        offered(offers.iter()).map(str::to_owned)
    }

    #[test]
    fn a_handshake_offers_the_protocol_and_one_ticket_and_nothing_else() {
        let ticket = "0f".repeat(32);
        assert_eq!(ticket_of(&[PROTOCOL, &ticket]).as_ref(), Some(&ticket));
        assert_eq!(ticket_of(&[&ticket, PROTOCOL]).as_ref(), Some(&ticket));
        let other = "1f".repeat(32);
        let long = format!("{ticket}0");
        let foreign = "0g".repeat(32);
        for offers in [
            &[] as &[&str],
            &[PROTOCOL],
            &[&ticket],
            &[PROTOCOL, &long],
            &[PROTOCOL, &foreign],
            &[PROTOCOL, &ticket, &other],
            &[PROTOCOL, &ticket, "chat"],
            &["keel.pipe.2", &ticket],
            &[PROTOCOL, &ticket, ""],
        ] {
            assert_eq!(ticket_of(offers), None, "{offers:?}");
        }
    }
}
