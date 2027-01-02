use std::collections::HashMap;
use std::error::Error as StdError;
use std::sync::Arc;
use std::time::Duration;

use keel_sdk::chrono::{DateTime, Utc};
use keel_sdk::prelude::*;
use keel_sdk::sea_orm::sea_query::Expr;
use keel_sdk::sea_orm::{
    ColumnTrait, ConnectionTrait, DbBackend, EntityTrait, FromQueryResult, QueryFilter, Statement,
};
use keel_sdk::serde_json;
use keel_sdk::types::Event;
use reqwest::header::CONTENT_TYPE;
use reqwest::redirect::Policy;
use tokio::task::{self, JoinError, JoinSet};

use super::super::notify::api::{Problems, Raise, Severity};
use super::consumer::{STATE_DEAD, STATE_DELIVERED, STATE_FAILED};
use super::entity::{delivery, subscription};
use super::peer::HEADER as PEER_HEADER;
use super::signature::{self, EVENT_ID_HEADER, HEADER};
use super::started::{Lane, Started};
use super::targets;
use crate::nul;
use crate::withheld::Withheld;

pub const POLL: Duration = Duration::from_secs(1);
pub const PLACES: usize = 16;
pub const LINK_PLACES: usize = 4;
pub const ACCOUNT_PLACES: usize = 4;
pub const LADDER: [Duration; 5] = [
    Duration::from_secs(60),
    Duration::from_secs(5 * 60),
    Duration::from_secs(30 * 60),
    Duration::from_secs(2 * 60 * 60),
    Duration::from_secs(12 * 60 * 60),
];
pub const MAX_ATTEMPTS: i32 = LADDER.len() as i32 + 1;
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
pub const TIMEOUT: Duration = Duration::from_secs(30);
pub const BODY_CAP: usize = 1 << 20;
pub const ERROR_CAP: usize = 512;
pub const CONTENT_TYPE_JSON: &str = "application/json";
pub const PROBLEM_KEY: &str = "webhook.dead_letter";
pub const PROBLEM_SOURCE: &str = "webhook.delivery";
pub const ERROR_SUBSCRIPTION_GONE: &str = "webhook.error.subscription_gone";
pub const ERROR_EVENT_GONE: &str = "webhook.error.event_gone";
pub const ERROR_SECRET: &str = "webhook.error.secret";
pub const ERROR_CLIENT: &str = "webhook.error.client";
pub const ERROR_SEND: &str = "webhook.error.send";
pub const ERROR_STATUS: &str = "webhook.error.status";
pub const ERROR_INSTANCE: &str = "webhook.error.instance";

const HEAD: &str = "SELECT d.*, s.account_id AS holder FROM webhook_subscription s \
     CROSS JOIN LATERAL (SELECT count(*) AS places FROM unnest($5::text[]) AS flight(account) \
     WHERE flight.account = s.account_id) held CROSS JOIN LATERAL (\
     SELECT q.* FROM webhook_delivery q WHERE q.subscription_id = s.id \
     AND q.state IN ('pending', 'failed') AND q.next_at <= $1 AND q.id <> ALL($2) \
     ORDER BY q.next_at, q.id LIMIT 1) d \
     WHERE s.enabled AND (s.peer_id IS NOT NULL) = $3 AND s.id <> ALL($4) \
     AND held.places < $6 ORDER BY held.places, d.next_at, d.id LIMIT 1";

pub fn next_attempt_at(attempt: i32, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
    if attempt >= MAX_ATTEMPTS {
        return None;
    }
    let index = usize::try_from(attempt.saturating_sub(1)).unwrap_or_default();
    let wait = LADDER.get(index).copied()?;
    let wait = keel_sdk::chrono::Duration::from_std(wait).ok()?;
    Some(now + wait)
}

pub fn truncate(text: &str, cap: usize) -> String {
    if text.len() <= cap {
        return text.to_owned();
    }
    let mut end = cap;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_owned()
}

pub fn describe(error: &(dyn StdError + 'static)) -> String {
    let mut text = error.to_string();
    let mut source = error.source();
    while let Some(inner) = source {
        let line = inner.to_string();
        if !text.contains(&line) {
            text.push_str(": ");
            text.push_str(&line);
        }
        source = inner.source();
    }
    text
}

pub fn reason_of(error: &KeelError) -> String {
    let reason = error.params().get("reason").and_then(Value::as_str);
    match reason {
        Some(reason) => format!("{}: {reason}", error.key()),
        None => error.key().to_owned(),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Failed {
    pub status: Option<u16>,
    pub error: String,
}

impl From<KeelError> for Failed {
    fn from(error: KeelError) -> Self {
        Failed {
            status: None,
            error: reason_of(&error),
        }
    }
}

pub async fn run(started: Arc<Started>, lane: Lane) {
    let mut flights = Flights::new(lane);
    loop {
        if let Err(error) = flights.fill(&started).await {
            tracing::error!(error = %error, "the webhook sender could not read its deliveries");
        }
        tokio::select! {
            Some(landed) = flights.running.join_next_with_id() => {
                flights.land(landed, started.seams.clock.now());
            }
            () = started.woken(lane) => {}
            () = tokio::time::sleep(POLL) => {}
        }
    }
}

struct Flight {
    delivery: String,
    subscription: String,
    account: String,
}

struct Flights {
    lane: Lane,
    running: JoinSet<Result<()>>,
    rows: HashMap<task::Id, Flight>,
    withheld: Withheld,
}

impl Flights {
    fn new(lane: Lane) -> Self {
        Self {
            lane,
            running: JoinSet::new(),
            rows: HashMap::new(),
            withheld: Withheld::default(),
        }
    }

    fn places(&self) -> usize {
        match self.lane {
            Lane::Links => LINK_PLACES,
            Lane::Clients => PLACES - LINK_PLACES,
        }
    }

    async fn fill(&mut self, started: &Arc<Started>) -> Result<()> {
        while self.rows.len() < self.places() {
            let Some((row, account)) = self.next(started).await? else {
                return Ok(());
            };
            let flight = Flight {
                delivery: row.id.clone(),
                subscription: row.subscription_id.clone(),
                account,
            };
            let started = started.clone();
            let running = self
                .running
                .spawn(async move { attempt(&started, row).await });
            self.rows.insert(running.id(), flight);
        }
        Ok(())
    }

    async fn next(&self, started: &Started) -> Result<Option<(delivery::Model, String)>> {
        let now = started.seams.clock.now();
        let (busy, accounts): (Vec<String>, Vec<String>) = self
            .rows
            .values()
            .map(|flight| (flight.subscription.clone(), flight.account.clone()))
            .unzip();
        let head = Statement::from_sql_and_values(
            DbBackend::Postgres,
            HEAD,
            [
                now.into(),
                self.withheld.ids(now).into(),
                (self.lane == Lane::Links).into(),
                busy.into(),
                accounts.into(),
                (ACCOUNT_PLACES as i64).into(),
            ],
        );
        let Some(found) = started.db().query_one(head).await? else {
            return Ok(None);
        };
        let row = delivery::Model::from_query_result(&found, "")?;
        Ok(Some((row, found.try_get("", "holder")?)))
    }

    fn land(&mut self, landed: Result<(task::Id, Result<()>), JoinError>, now: DateTime<Utc>) {
        let (id, outcome) = match landed {
            Ok(landed) => landed,
            Err(error) => (
                error.id(),
                Err(KeelError::internal(ERROR_SEND).source(error)),
            ),
        };
        let Some(Flight { delivery, .. }) = self.rows.remove(&id) else {
            tracing::error!(task = %id, "a delivery the sender does not know has ended");
            return;
        };
        match outcome {
            Ok(()) => self.withheld.release(&delivery),
            Err(error) => {
                tracing::error!(delivery, error = %error, "the outcome of a delivery could not be written; it is left out and the others go on");
                self.withheld.hold(delivery, now, next_attempt_at);
            }
        }
    }
}

async fn attempt(started: &Started, row: delivery::Model) -> Result<()> {
    let subscription = subscription::Entity::find_by_id(row.subscription_id.clone())
        .one(started.db())
        .await?;
    let Some(subscription) = subscription else {
        settle(
            started,
            &row,
            None,
            Err(Failed {
                status: None,
                error: ERROR_SUBSCRIPTION_GONE.to_owned(),
            }),
        )
        .await?;
        return Ok(());
    };
    let outcome = post(started, &row, &subscription).await;
    settle(started, &row, Some(&subscription), outcome).await
}

async fn settle(
    started: &Started,
    row: &delivery::Model,
    subscription: Option<&subscription::Model>,
    outcome: Result<u16, Failed>,
) -> Result<()> {
    let now = started.seams.clock.now();
    let attempt = row.attempt + 1;
    match outcome {
        Ok(status) => {
            delivery::Entity::update_many()
                .filter(delivery::Column::Id.eq(row.id.clone()))
                .col_expr(delivery::Column::State, Expr::value(STATE_DELIVERED))
                .col_expr(delivery::Column::Attempt, Expr::value(attempt))
                .col_expr(
                    delivery::Column::LastStatus,
                    Expr::value(Some(i32::from(status))),
                )
                .col_expr(delivery::Column::LastError, Expr::value(None::<String>))
                .col_expr(delivery::Column::DeliveredAt, Expr::value(Some(now)))
                .exec(started.db())
                .await?;
            tracing::info!(
                delivery = row.id,
                subscription = row.subscription_id,
                event = row.event_id,
                status,
                "delivered"
            );
            if row.attempt >= MAX_ATTEMPTS
                && let Some(subscription) = subscription
            {
                revive(started, subscription).await;
            }
        }
        Err(failed) => {
            let error = truncate(&failed.error, ERROR_CAP);
            tracing::warn!(
                delivery = row.id,
                subscription = row.subscription_id,
                attempt,
                status = failed.status,
                error,
                "the delivery failed"
            );
            let next = next_attempt_at(attempt, now);
            let state = if next.is_some() {
                STATE_FAILED
            } else {
                STATE_DEAD
            };
            delivery::Entity::update_many()
                .filter(delivery::Column::Id.eq(row.id.clone()))
                .col_expr(delivery::Column::State, Expr::value(state))
                .col_expr(delivery::Column::Attempt, Expr::value(attempt))
                .col_expr(delivery::Column::NextAt, Expr::value(next.unwrap_or(now)))
                .col_expr(
                    delivery::Column::LastStatus,
                    Expr::value(failed.status.map(i32::from)),
                )
                .col_expr(
                    delivery::Column::LastError,
                    Expr::value(Some(error.clone())),
                )
                .exec(started.db())
                .await?;
            if next.is_none()
                && let Some(subscription) = subscription
            {
                dead_letter(started, row, subscription, &error).await;
            }
        }
    }
    Ok(())
}

async fn dead_letter(
    started: &Started,
    row: &delivery::Model,
    subscription: &subscription::Model,
    error: &str,
) {
    let raise = Raise::new(PROBLEM_KEY, &subscription.id, Severity::Warning)
        .params(json!({
            "subscription": subscription.id,
            "name": subscription.name,
            "url": subscription.url,
            "delivery": row.id,
            "event": row.event_id,
            "type": row.kind,
            "error": error,
        }))
        .map(|raise| raise.source(PROBLEM_SOURCE))
        .map(|raise| match subscription.account_id.parse::<Id>() {
            Ok(account) => raise.account(account),
            Err(_) => raise,
        });
    let raised = match raise {
        Ok(raise) => Problems::raise(started.seams.caller.as_ref(), raise).await,
        Err(error) => Err(error),
    };
    if let Err(error) = raised {
        tracing::error!(delivery = row.id, error = %error, "the dead letter could not be raised as a problem");
    }
}

async fn revive(started: &Started, subscription: &subscription::Model) {
    if let Err(error) =
        Problems::clear(started.seams.caller.as_ref(), PROBLEM_KEY, &subscription.id).await
    {
        tracing::error!(subscription = subscription.id, error = %error, "the dead letter could not be cleared");
    }
}

async fn event_of(started: &Started, row: &delivery::Model) -> Result<Event, Failed> {
    let before = u64::try_from(row.seq).unwrap_or_default().saturating_sub(1);
    let events = started.seams.subscriber.after(before, 1).await?;
    events
        .into_iter()
        .find(|event| event.id.to_string() == row.event_id)
        .ok_or_else(|| Failed {
            status: None,
            error: ERROR_EVENT_GONE.to_owned(),
        })
}

async fn post(
    started: &Started,
    row: &delivery::Model,
    subscription: &subscription::Model,
) -> Result<u16, Failed> {
    let event = event_of(started, row).await?;
    let body = serde_json::to_vec(&event).map_err(|error| Failed {
        status: None,
        error: describe(&error),
    })?;
    let peer = match &subscription.peer_id {
        Some(_) => Some(started.seams.instance.ok_or_else(|| Failed {
            status: None,
            error: ERROR_INSTANCE.to_owned(),
        })?),
        None => None,
    };
    let allow_private = started.admits_private(subscription).await?;
    let target = targets::check(
        &subscription.url,
        allow_private,
        started.seams.resolver.as_ref(),
    )
    .await?;
    let secret = started
        .seams
        .cipher
        .open(&subscription.secret)
        .map_err(|error| Failed {
            status: None,
            error: format!("{ERROR_SECRET}: {}", reason_of(&error)),
        })?;
    let t = started.seams.clock.now().timestamp();
    let signature = signature::sign(&secret, t, &body).map_err(|error| Failed {
        status: None,
        error: format!("{ERROR_SECRET}: {error}"),
    })?;
    let mut builder = reqwest::Client::builder()
        .redirect(Policy::none())
        .connect_timeout(CONNECT_TIMEOUT)
        .timeout(TIMEOUT);
    if target.pinned {
        builder = builder.resolve_to_addrs(&target.host, &target.addrs);
    }
    let client = builder.build().map_err(|error| Failed {
        status: None,
        error: format!("{ERROR_CLIENT}: {}", describe(&error)),
    })?;
    let mut request = client
        .post(target.url.clone())
        .header(CONTENT_TYPE, CONTENT_TYPE_JSON)
        .header(EVENT_ID_HEADER, event.id.to_string())
        .header(HEADER, signature);
    if let Some(instance) = peer {
        request = request.header(PEER_HEADER, instance.to_string());
    }
    let response = request.body(body).send().await.map_err(|error| Failed {
        status: None,
        error: format!("{ERROR_SEND}: {}", describe(&error)),
    })?;
    let status = response.status().as_u16();
    let success = response.status().is_success();
    let snippet = drain(response).await;
    if success {
        Ok(status)
    } else {
        Err(Failed {
            status: Some(status),
            error: format!("{ERROR_STATUS}: {status} {snippet}"),
        })
    }
}

async fn drain(mut response: reqwest::Response) -> String {
    let mut read = Vec::new();
    while read.len() < BODY_CAP {
        match response.chunk().await {
            Ok(Some(chunk)) => {
                read.extend_from_slice(&chunk[..chunk.len().min(BODY_CAP - read.len())])
            }
            Ok(None) | Err(_) => break,
        }
    }
    let text = nul::text(String::from_utf8_lossy(&read));
    truncate(text.trim(), ERROR_CAP / 2)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_ladder_waits_a_minute_then_longer_and_ends_after_the_sixth_attempt() {
        let now: DateTime<Utc> = "2026-09-15T10:00:00Z".parse().expect("an instant");
        let waits: Vec<Option<i64>> = (1..=MAX_ATTEMPTS)
            .map(|attempt| next_attempt_at(attempt, now).map(|at| (at - now).num_seconds()))
            .collect();
        assert_eq!(
            waits,
            [
                Some(60),
                Some(300),
                Some(1800),
                Some(7200),
                Some(43200),
                None
            ]
        );
        assert_eq!(MAX_ATTEMPTS, 6);
    }

    #[tokio::test]
    async fn a_nul_in_the_answer_of_a_target_is_replaced() {
        let answer = axum::http::Response::new("a\0b");
        assert_eq!(drain(answer.into()).await, "a\u{fffd}b");
    }

    #[test]
    fn an_error_text_is_cut_at_a_character_boundary_and_a_failure_names_its_key_and_reason() {
        assert_eq!(truncate("short", 512), "short");
        let long = "é".repeat(300);
        let cut = truncate(&long, 512);
        assert_eq!(cut.len(), 512);
        assert_eq!(cut.chars().count(), 256);
        assert_eq!(truncate("abc", 2), "ab");
        let error = KeelError::validation(targets::ERROR_URL_PRIVATE)
            .field("url")
            .param("reason", "private_address");
        assert_eq!(
            Failed::from(error),
            Failed {
                status: None,
                error: "webhook.error.url_private: private_address".to_owned()
            }
        );
        let bare = KeelError::not_found(ERROR_EVENT_GONE);
        assert_eq!(reason_of(&bare), ERROR_EVENT_GONE);
        let io = std::io::Error::other("connection refused");
        assert_eq!(describe(&io), "connection refused");
    }
}
