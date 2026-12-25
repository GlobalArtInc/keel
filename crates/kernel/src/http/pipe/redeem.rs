use std::sync::Arc;
use std::time::Duration;

use axum::extract::State;
use axum::extract::ws::WebSocketUpgrade;
use axum::extract::ws::rejection::WebSocketUpgradeRejection;
use axum::http::header::ORIGIN;
use axum::http::{HeaderMap, HeaderValue};
use axum::response::Response;
use keel_sdk::KeelError;
use keel_sdk::system::Credential;
use keel_types::{ErrorCode, Level};
use tokio::sync::oneshot;

use super::tickets::{Holder, Parked, is_ticket};
use super::{ERROR_DRAINING, ERROR_UNAUTHENTICATED, Reason, relay};
use crate::http::auth::{self, Caller};
use crate::http::live::Live;
use crate::http::{Shared, reply};

const PROTOCOL: &str = "keel.pipe.1";
const FRAME_LIMIT: usize = 64 * 1024;
const WRITE_LIMIT: usize = 256 * 1024;
const READMIT_LIMIT: Duration = Duration::from_secs(10);
const ERROR_UPGRADE: &str = "keel.error.pipe_upgrade";
const ERROR_CROSS_SITE: &str = "keel.error.cross_site";
const ERROR_TICKET: &str = "keel.error.pipe_ticket";
const ERROR_TIMEOUT: &str = "keel.error.timeout";

pub(in crate::http) async fn serve(
    State(state): State<Arc<Shared>>,
    live: Live,
    caller: Caller,
    headers: HeaderMap,
    upgrade: Result<WebSocketUpgrade, WebSocketUpgradeRejection>,
) -> Response {
    let request_id = caller.request_id.clone();
    match redeem(&state, &live, caller, &headers, upgrade).await {
        Ok(response) => response,
        Err(error) => reply::error(error, &request_id),
    }
}

async fn redeem(
    state: &Shared,
    live: &Live,
    caller: Caller,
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
    let holder = Holder::of(headers, &principal)
        .filter(|_| principal.level != Level::Guest)
        .ok_or_else(|| KeelError::unauthenticated(ERROR_UNAUTHENTICATED))?;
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
    let parked = state
        .pipes
        .claim(ticket)
        .ok_or_else(|| refused("unknown"))?;
    if parked.holder != holder {
        parked.journey.ends(Reason::Refused);
        tokio::spawn(async move { parked.close() });
        return Err(refused("another holder"));
    }
    let passage = parked.journey.passage();
    let readmitted = live.dispatcher.readmit(passage, &principal, &client);
    if let Err(error) = tokio::time::timeout(READMIT_LIMIT, readmitted)
        .await
        .unwrap_or_else(|_| Err(KeelError::unavailable(ERROR_TIMEOUT)))
    {
        if refuses(&error) {
            parked.journey.ends(Reason::Refused);
        } else {
            tracing::warn!(
                request_id,
                principal = %principal.id,
                function = passage.function(),
                error = %error,
                "the access to a byte stream could not be checked again"
            );
        }
        parked.close();
        return Err(error);
    }
    Ok(accept(upgrade, parked, state.options.pipes.ticket_life))
}

fn accept(mut upgrade: WebSocketUpgrade, parked: Parked, patience: Duration) -> Response {
    let (arrive, arrived) = oneshot::channel();
    tokio::spawn(async move {
        let Ok(Ok(socket)) = tokio::time::timeout(patience, arrived).await else {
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
        relay::run(socket, stream, journey).await;
    });
    upgrade.set_selected_protocol(HeaderValue::from_static(PROTOCOL));
    upgrade
        .max_message_size(FRAME_LIMIT)
        .max_frame_size(FRAME_LIMIT)
        .write_buffer_size(0)
        .max_write_buffer_size(WRITE_LIMIT)
        .on_upgrade(async move |socket| drop(arrive.send(socket)))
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

fn refuses(error: &KeelError) -> bool {
    !matches!(
        error.code(),
        ErrorCode::Unavailable | ErrorCode::Peer | ErrorCode::Internal
    )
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

    #[test]
    fn a_right_that_is_gone_refuses_a_ticket_and_one_that_could_not_be_read_fails_it() {
        for gone in [
            KeelError::not_found("keel.error.not_found"),
            KeelError::forbidden("keel.error.permission"),
            KeelError::license("keel.error.feature"),
            KeelError::conflict("probe.error.busy"),
        ] {
            assert!(refuses(&gone), "{gone:?}");
        }
        for unread in [
            KeelError::internal("keel.error.db"),
            KeelError::unavailable("keel.error.timeout"),
        ] {
            assert!(!refuses(&unread), "{unread:?}");
        }
    }
}
