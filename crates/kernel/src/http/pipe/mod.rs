mod redeem;
mod relay;
mod tickets;
mod warrant;

use std::time::Duration;

use axum::extract::Request;
use axum::http::HeaderValue;
use axum::http::header::CACHE_CONTROL;
use axum::response::Response;
use keel_sdk::KeelError;

use super::Shared;
use super::auth::Caller;
use super::call::{body, finish, options, respond};
use super::live::Live;
use super::raw::refuse_guest;
use super::reply;
use crate::dispatcher::{CallOptions, OpenedPipe};

use tickets::{Holder, Journey};

pub(super) use redeem::serve;
pub(super) use tickets::Pipes;

pub const PIPE_PATH: &str = "/api/v1/pipe";

const NO_STORE: &str = "no-store";
const ERROR_UNAUTHENTICATED: &str = "keel.error.unauthenticated";
const ERROR_DRAINING: &str = "keel.error.pipe_draining";
const ERROR_TICKET: &str = "keel.error.pipe_ticket";
const TICKET_LIFE: Duration = Duration::from_secs(30);
const PER_PRINCIPAL: usize = 8;
const TOTAL: usize = 128;
const RESERVED: usize = 16;
const RECHECK: Duration = Duration::from_secs(60);
const PING: Duration = Duration::from_secs(30);
const SILENCE: Duration = Duration::from_secs(90);
const LIFETIME: Duration = Duration::from_secs(8 * 60 * 60);

#[derive(Clone, Debug)]
pub struct PipeOptions {
    pub ticket_life: Duration,
    pub per_principal: usize,
    pub total: usize,
    pub reserved: usize,
    pub recheck: Duration,
    pub ping: Duration,
    pub silence: Duration,
    pub lifetime: Duration,
}

impl Default for PipeOptions {
    fn default() -> Self {
        Self {
            ticket_life: TICKET_LIFE,
            per_principal: PER_PRINCIPAL,
            total: TOTAL,
            reserved: RESERVED,
            recheck: RECHECK,
            ping: PING,
            silence: SILENCE,
            lifetime: LIFETIME,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Reason {
    Unclaimed,
    Refused,
    Done,
    Left,
    Silent,
    Failed,
    Draining,
    Misused,
    Expired,
    Limit,
}

impl Reason {
    fn word(self) -> &'static str {
        match self {
            Reason::Unclaimed => "unclaimed",
            Reason::Refused => "refused",
            Reason::Done => "done",
            Reason::Left => "left",
            Reason::Silent => "silent",
            Reason::Failed => "failed",
            Reason::Draining => "draining",
            Reason::Misused => "misused",
            Reason::Expired => "expired",
            Reason::Limit => "limit",
        }
    }

    fn code(self) -> Option<u16> {
        match self {
            Reason::Unclaimed | Reason::Refused | Reason::Left => None,
            Reason::Done => Some(1000),
            Reason::Misused => Some(1003),
            Reason::Silent | Reason::Failed => Some(1011),
            Reason::Draining => Some(1012),
            Reason::Expired => Some(4001),
            Reason::Limit => Some(4002),
        }
    }
}

pub(super) async fn answer(
    state: &Shared,
    live: &Live,
    func: &str,
    caller: Caller,
    request: Request,
) -> Response {
    let mut response = match refuse_guest(&caller) {
        Some(refused) => refused,
        None => open(state, live, func, caller, request).await,
    };
    response
        .headers_mut()
        .insert(CACHE_CONTROL, HeaderValue::from_static(NO_STORE));
    response
}

async fn open(
    state: &Shared,
    live: &Live,
    func: &str,
    caller: Caller,
    request: Request,
) -> Response {
    let Caller {
        request_id,
        principal,
        client,
        zone,
    } = caller;
    let Some(holder) = Holder::of(request.headers(), &principal) else {
        return reply::error(
            KeelError::unauthenticated(ERROR_UNAUTHENTICATED),
            &request_id,
        );
    };
    let options = CallOptions {
        pipe: true,
        ..options(request.headers(), &request_id, client, zone)
    };
    let params = match body(request, state.options.body_limit).await {
        Ok(params) => params,
        Err(error) => return reply::error(error, &request_id),
    };
    let place = match state.pipes.reserve(&principal) {
        Ok(place) => place,
        Err(error) => return reply::error(error, &request_id),
    };
    let mut reply = live
        .dispatcher
        .call(principal.clone(), func, params, options)
        .await;
    let Some(OpenedPipe { stream, passage }) = reply.pipe.take() else {
        drop(place);
        return respond(state, live, &principal, reply).await;
    };
    let journey = Journey::new(live.dispatcher.clone(), passage, place);
    let response = match state.pipes.park(stream, journey, holder) {
        Ok(ticket) => reply::ok(ticket, &request_id, &principal),
        Err(error) => {
            tracing::error!(
                request_id,
                function = func,
                error = %error,
                source = ?std::error::Error::source(&error),
                "an opened byte stream got no ticket"
            );
            return reply::error(error, &request_id);
        }
    };
    finish(state, live, &principal, reply, response).await
}

#[cfg(test)]
mod tests {
    use super::Reason;

    #[test]
    fn every_end_names_its_reason_and_the_code_a_client_is_told() {
        let told = [
            (Reason::Unclaimed, "unclaimed", None),
            (Reason::Refused, "refused", None),
            (Reason::Done, "done", Some(1000)),
            (Reason::Left, "left", None),
            (Reason::Silent, "silent", Some(1011)),
            (Reason::Failed, "failed", Some(1011)),
            (Reason::Draining, "draining", Some(1012)),
            (Reason::Misused, "misused", Some(1003)),
            (Reason::Expired, "expired", Some(4001)),
            (Reason::Limit, "limit", Some(4002)),
        ];
        for (reason, word, code) in told {
            assert_eq!((reason.word(), reason.code()), (word, code));
        }
    }
}
