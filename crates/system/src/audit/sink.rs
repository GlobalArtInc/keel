use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::Duration;

use keel_sdk::prelude::*;
use keel_sdk::sea_orm::{DbErr, EntityTrait, RuntimeErr, Set, SqlxError};
use keel_sdk::system::{AuditEvent, AuditOutcome, AuditSink};
use keel_sdk::types::Via;
use tokio::sync::mpsc::error::TrySendError;
use tokio::sync::{mpsc, oneshot};
use tokio::time::Instant;

use super::entity::call;
use super::size::{WEIGHT_PER_BYTE, fit, fit_text, size, truncated, weight};
use crate::nul;

pub const CHANNEL_CAPACITY: usize = 10_000;
pub const CHANNEL_BYTES: usize = 64 << 20;
pub const EVENT_BYTES: usize = 64 << 10;
pub const GUEST_EVENT_BYTES: usize = 8 << 10;
pub const BATCH_ROWS: usize = 200;
pub const BATCH_WAIT: Duration = Duration::from_millis(250);
pub const STATUS_COMMITTED: &str = "committed";
pub const STATUS_FAILED: &str = "failed";
const CLAIMED_LOGIN_CHARS: usize = 64;

enum Message {
    Event(Box<Entry>),
    Flush(oneshot::Sender<()>),
    Stop(oneshot::Sender<()>),
}

struct Entry {
    row: call::ActiveModel,
    held: Option<Held>,
}

#[derive(Default)]
struct Budget {
    held: AtomicUsize,
}

impl Budget {
    fn hold(self: &Arc<Self>, bytes: usize) -> Option<Held> {
        self.held
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |held| {
                held.checked_add(bytes)
                    .filter(|total| *total <= CHANNEL_BYTES)
            })
            .ok()?;
        Some(Held {
            bytes,
            budget: self.clone(),
        })
    }

    fn is_half_spent(&self) -> bool {
        self.held.load(Ordering::Acquire) >= CHANNEL_BYTES / 2
    }
}

struct Held {
    bytes: usize,
    budget: Arc<Budget>,
}

impl Drop for Held {
    fn drop(&mut self) {
        self.budget.held.fetch_sub(self.bytes, Ordering::AcqRel);
    }
}

pub struct Sink {
    tx: mpsc::Sender<Message>,
    dropped: Arc<AtomicU64>,
    stripped: AtomicU64,
    budget: Arc<Budget>,
}

pub struct Worker {
    rx: mpsc::Receiver<Message>,
    dropped: Arc<AtomicU64>,
    budget: Arc<Budget>,
}

pub fn channel() -> (Arc<Sink>, Worker) {
    let (tx, rx) = mpsc::channel(CHANNEL_CAPACITY);
    let dropped = Arc::<AtomicU64>::default();
    let budget = Arc::<Budget>::default();
    (
        Arc::new(Sink {
            tx,
            dropped: dropped.clone(),
            stripped: AtomicU64::new(0),
            budget: budget.clone(),
        }),
        Worker {
            rx,
            dropped,
            budget,
        },
    )
}

impl Sink {
    pub fn dropped(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }

    pub fn stripped(&self) -> u64 {
        self.stripped.load(Ordering::Relaxed)
    }

    pub async fn flush(&self) -> Result<()> {
        self.signal(Message::Flush).await
    }

    pub async fn stop(&self) -> Result<()> {
        self.signal(Message::Stop).await
    }

    async fn signal(&self, message: fn(oneshot::Sender<()>) -> Message) -> Result<()> {
        let (done, waited) = oneshot::channel();
        self.tx
            .send(message(done))
            .await
            .map_err(|_| KeelError::internal("audit.error.not_running"))?;
        waited
            .await
            .map_err(|_| KeelError::internal("audit.error.not_running"))
    }
}

impl AuditSink for Sink {
    fn record(&self, event: AuditEvent) {
        let function = event.function.clone();
        let request_id = event.request_id.clone();
        let entry = Measured::of(event).within(&self.budget);
        let stripped = entry.held.is_none();
        let refused = match self.tx.try_send(Message::Event(Box::new(entry))) {
            Ok(()) if stripped => {
                let stripped = self.stripped.fetch_add(1, Ordering::Relaxed) + 1;
                tracing::warn!(
                    function,
                    request_id,
                    stripped,
                    "the audit channel is out of bytes; the event is recorded without its details"
                );
                return;
            }
            Ok(()) => return,
            Err(TrySendError::Full(_)) => "full",
            Err(TrySendError::Closed(_)) => "closed",
        };
        let dropped = self.dropped.fetch_add(1, Ordering::Relaxed) + 1;
        tracing::warn!(
            function,
            request_id,
            dropped,
            "the audit channel is {refused}; the event is dropped"
        );
    }
}

struct Batch {
    rows: Vec<Entry>,
    waiters: Vec<oneshot::Sender<()>>,
    stop: Option<oneshot::Sender<()>>,
}

impl Batch {
    fn new() -> Self {
        Self {
            rows: Vec::with_capacity(BATCH_ROWS),
            waiters: Vec::new(),
            stop: None,
        }
    }

    fn take(&mut self, message: Message) {
        match message {
            Message::Event(entry) => self.rows.push(*entry),
            Message::Flush(done) => self.waiters.push(done),
            Message::Stop(done) => self.stop = Some(done),
        }
    }

    fn is_open(&self) -> bool {
        self.stop.is_none() && self.rows.len() < BATCH_ROWS
    }
}

impl Worker {
    pub async fn run(mut self, db: Db) {
        while let Some(first) = self.rx.recv().await {
            let batch = self.gather(first).await;
            write(&db, batch.rows, &self.dropped).await;
            for done in batch.waiters {
                let _ = done.send(());
            }
            if let Some(done) = batch.stop {
                let _ = done.send(());
                return;
            }
        }
    }

    async fn gather(&mut self, first: Message) -> Batch {
        let mut batch = Batch::new();
        batch.take(first);
        let deadline = Instant::now() + BATCH_WAIT;
        while batch.is_open() {
            let message = if self.budget.is_half_spent() {
                self.rx.try_recv().ok()
            } else {
                tokio::time::timeout_at(deadline, self.rx.recv())
                    .await
                    .ok()
                    .flatten()
            };
            match message {
                Some(message) => batch.take(message),
                None => break,
            }
        }
        if batch.stop.is_some() {
            self.rx.close();
            while let Some(message) = self.rx.recv().await {
                batch.take(message);
            }
        }
        batch
    }
}

async fn write(db: &Db, rows: Vec<Entry>, dropped: &AtomicU64) {
    let mut rows = rows.into_iter().peekable();
    while rows.peek().is_some() {
        let (chunk, _held): (Vec<call::ActiveModel>, Vec<Option<Held>>) = rows
            .by_ref()
            .take(BATCH_ROWS)
            .map(|entry| (entry.row, entry.held))
            .unzip();
        let Err(error) = insert(db, chunk.clone()).await else {
            continue;
        };
        if is_away(&error) {
            lost(chunk.len(), &error, dropped);
            continue;
        }
        tracing::warn!(
            count = chunk.len(),
            error = %error,
            "an audit batch could not be written; its rows are written one by one"
        );
        write_one_by_one(db, chunk, dropped).await;
    }
}

async fn write_one_by_one(db: &Db, rows: Vec<call::ActiveModel>, dropped: &AtomicU64) {
    let mut rows = rows.into_iter();
    while let Some(row) = rows.next() {
        let function = row.function.try_as_ref().cloned();
        let request_id = row.request_id.try_as_ref().cloned();
        let Err(error) = insert(db, vec![row]).await else {
            continue;
        };
        if is_away(&error) {
            return lost(rows.len() + 1, &error, dropped);
        }
        let dropped = dropped.fetch_add(1, Ordering::Relaxed) + 1;
        tracing::error!(
            function,
            request_id,
            dropped,
            error = %error,
            "an audit row could not be written; it is dropped"
        );
    }
}

fn lost(count: usize, error: &DbErr, dropped: &AtomicU64) {
    let dropped = dropped.fetch_add(count as u64, Ordering::Relaxed) + count as u64;
    tracing::error!(
        count,
        dropped,
        error = %error,
        "the database is away; the audit rows of this batch are dropped"
    );
}

async fn insert(db: &Db, rows: Vec<call::ActiveModel>) -> Result<(), DbErr> {
    call::Entity::insert_many(rows).exec(db).await.map(|_| ())
}

fn is_away(error: &DbErr) -> bool {
    matches!(
        error,
        DbErr::ConnectionAcquire(_)
            | DbErr::Conn(_)
            | DbErr::Exec(RuntimeErr::SqlxError(SqlxError::Io(_)))
            | DbErr::Query(RuntimeErr::SqlxError(SqlxError::Io(_)))
    )
}

struct Measured {
    row: call::ActiveModel,
    params_bytes: usize,
    result_bytes: Option<usize>,
}

impl Measured {
    fn of(event: AuditEvent) -> Self {
        let principal = event.principal;
        let limit = if principal.level == Level::Guest {
            GUEST_EVENT_BYTES
        } else {
            EVENT_BYTES
        };
        let (status, error_code, error_key) = match event.outcome {
            AuditOutcome::Committed => (STATUS_COMMITTED, None, None),
            AuditOutcome::Failed { error } => (
                STATUS_FAILED,
                Some(error.code.as_str().to_owned()),
                Some(nul::text(error.key)),
            ),
        };
        let actor = principal.actor.as_deref();
        let login = claimed_login(&event.function, &principal, &event.params)
            .unwrap_or_else(|| principal.login.clone());
        let params_bytes = size(&event.params);
        let result_bytes = event.result.as_ref().map(size);
        let subject = event
            .subject
            .map(|subject| nul::text(fit_text(subject, limit)));
        let mark = weight(&truncated(0));
        let room = (limit * WEIGHT_PER_BYTE)
            .saturating_sub(subject.as_ref().map_or(0, String::len) + mark);
        let params = nul::json(fit(event.params, params_bytes, limit, room));
        let room = room.saturating_sub(weight(&params)) + mark;
        let after = event
            .result
            .zip(result_bytes)
            .map(|(result, bytes)| nul::json(fit(result, bytes, limit, room)));
        let row = call::ActiveModel {
            id: Set(Id::generate().to_string()),
            at: Set(event.at),
            request_id: Set(nul::text(event.request_id)),
            function: Set(nul::text(event.function)),
            module: Set(nul::text(event.module)),
            principal_id: Set((principal.level != Level::Guest).then(|| principal.id.to_string())),
            principal_login: Set(nul::text(login)),
            account_id: Set(principal.account_id.to_string()),
            actor_principal_id: Set(actor.map(|actor| actor.id.to_string())),
            actor_login: Set(actor.map(|actor| nul::text(actor.login.as_str()))),
            via: Set(nul::text(caller_text(&principal))),
            ip: Set(event
                .client
                .and_then(|client| client.ip)
                .map(|ip| ip.to_string())),
            params_redacted: Set(params),
            subject: Set(subject),
            after: Set(after),
            status: Set(status.to_owned()),
            error_code: Set(error_code),
            error_key: Set(error_key),
            elapsed_ms: Set(i64::try_from(event.elapsed.as_millis()).unwrap_or(i64::MAX)),
            nodes: Set(event.nodes.iter().map(Id::to_string).collect()),
        };
        Self {
            row,
            params_bytes,
            result_bytes,
        }
    }

    fn weight(&self) -> usize {
        let params = self.row.params_redacted.try_as_ref().map(weight);
        let after = self.row.after.try_as_ref().and_then(Option::as_ref);
        let subject = self.row.subject.try_as_ref().and_then(Option::as_ref);
        params.unwrap_or_default()
            + after.map(weight).unwrap_or_default()
            + subject.map(String::len).unwrap_or_default()
    }

    fn within(mut self, budget: &Arc<Budget>) -> Entry {
        let held = budget.hold(self.weight());
        if held.is_none() {
            self.row.params_redacted = Set(truncated(self.params_bytes));
            self.row.after = Set(self.result_bytes.map(truncated));
            self.row.subject = Set(self
                .row
                .subject
                .take()
                .flatten()
                .map(|subject| fit_text(subject, 0)));
        }
        Entry {
            row: self.row,
            held,
        }
    }
}

fn claimed_login(function: &str, principal: &Principal, params: &Value) -> Option<String> {
    if function != super::SIGN_IN || principal.level != Level::Guest {
        return None;
    }
    let claimed = params.get("login")?.as_str()?;
    (!claimed.is_empty()).then(|| claimed.chars().take(CLAIMED_LOGIN_CHARS).collect())
}

fn caller_text(principal: &Principal) -> String {
    match principal.assistant_token() {
        Some(token) => format!("assistant:{token}"),
        None => via_text(&principal.via),
    }
}

pub fn via_text(via: &Via) -> String {
    match via {
        Via::Http => "http".to_owned(),
        Via::Socket => "socket".to_owned(),
        Via::Internal => "internal".to_owned(),
        Via::Su => "su".to_owned(),
        Via::Plugin(id) => format!("plugin:{id}"),
        Via::Peer(id) => format!("peer:{id}"),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use std::time::Duration;

    use keel_sdk::sea_orm::ActiveValue;
    use keel_sdk::system::Client;
    use keel_sdk::types::{AssistantScope, CallError, ErrorCode, Scope};

    use super::*;

    fn principal(level: Level, login: &str) -> Principal {
        Principal {
            id: "01J9Q3W6B1R8N5X2K4T7M0V9A1".parse().expect("an id"),
            login: login.to_owned(),
            level,
            account_id: "01J8A0000000000000000000A1".parse().expect("an id"),
            role: "owner".into(),
            actor: None,
            scope: Scope::Full,
            assistant: None,
            via: Via::Http,
            external_id: None,
            origin: None,
            lang: "en".into(),
            grants: BTreeMap::new(),
        }
    }

    fn event(principal: Principal, outcome: AuditOutcome) -> AuditEvent {
        AuditEvent {
            request_id: "req-1".into(),
            function: "note.edit".into(),
            module: "note".into(),
            mode: Mode::Write,
            principal,
            client: Some(Client {
                ip: Some("10.0.0.7".parse().expect("an address")),
                user_agent: None,
                session: None,
                ..Client::default()
            }),
            params: json!({ "id": "n1", "password": "***" }),
            subject: Some("n1".into()),
            result: Some(json!({ "id": "n1" })),
            nodes: Vec::new(),
            outcome,
            at: "2026-09-13T20:00:00Z".parse().expect("an instant"),
            elapsed: Duration::from_millis(1234),
        }
    }

    fn row_of(event: AuditEvent) -> call::ActiveModel {
        Measured::of(event).row
    }

    fn set<T>(value: &ActiveValue<T>) -> T
    where
        T: Clone + Into<keel_sdk::sea_orm::Value>,
    {
        match value {
            ActiveValue::Set(value) | ActiveValue::Unchanged(value) => value.clone(),
            ActiveValue::NotSet => panic!("the column is not set"),
        }
    }

    #[test]
    fn a_row_carries_both_sides_of_the_call_and_a_guest_has_no_principal_id() {
        let mut delegated = principal(Level::User, "a1");
        let mut actor = principal(Level::Admin, "admin");
        actor.via = Via::Su;
        delegated.actor = Some(Box::new(actor));
        let row = row_of(event(delegated, AuditOutcome::Committed));
        assert_eq!(set(&row.principal_login), "a1");
        assert_eq!(
            set(&row.principal_id).as_deref(),
            Some("01J9Q3W6B1R8N5X2K4T7M0V9A1")
        );
        assert_eq!(set(&row.actor_login).as_deref(), Some("admin"));
        assert_eq!(
            set(&row.actor_principal_id).as_deref(),
            Some("01J9Q3W6B1R8N5X2K4T7M0V9A1")
        );
        assert_eq!(set(&row.via), "http");
        assert_eq!(set(&row.ip).as_deref(), Some("10.0.0.7"));
        assert_eq!(set(&row.status), STATUS_COMMITTED);
        assert_eq!(set(&row.error_code), None);
        assert_eq!(set(&row.subject).as_deref(), Some("n1"));
        assert_eq!(set(&row.after), Some(json!({ "id": "n1" })));
        assert_eq!(set(&row.elapsed_ms), 1234);

        let mut guest = principal(Level::Guest, "guest");
        guest.via = Via::Socket;
        let failed = AuditOutcome::Failed {
            error: CallError {
                key: "auth.error.credentials".into(),
                ..CallError::new(ErrorCode::Unauthenticated)
            },
        };
        let row = row_of(event(guest, failed));
        assert_eq!(set(&row.principal_id), None);
        assert_eq!(set(&row.actor_login), None);
        assert_eq!(set(&row.via), "socket");
        assert_eq!(set(&row.status), STATUS_FAILED);
        assert_eq!(set(&row.error_code).as_deref(), Some("unauthenticated"));
        assert_eq!(
            set(&row.error_key).as_deref(),
            Some("auth.error.credentials")
        );
    }

    #[test]
    fn a_guest_sign_in_names_the_claimed_login_cut_to_64_characters_and_other_calls_keep_the_guest()
    {
        let mut claim = event(principal(Level::Guest, "guest"), AuditOutcome::Committed);
        claim.function = "auth.login".into();
        claim.params = json!({ "login": "alice", "password": "***" });
        let row = row_of(claim.clone());
        assert_eq!(set(&row.principal_login), "alice");
        assert_eq!(set(&row.principal_id), None);

        claim.params = json!({ "login": "é".repeat(80), "password": "***" });
        assert_eq!(set(&row_of(claim.clone()).principal_login), "é".repeat(64));

        for params in [
            json!({ "password": "***" }),
            json!({ "login": 7 }),
            json!({ "login": "" }),
        ] {
            claim.params = params;
            assert_eq!(set(&row_of(claim.clone()).principal_login), "guest");
        }

        let mut other = event(principal(Level::Guest, "guest"), AuditOutcome::Committed);
        other.params = json!({ "login": "alice" });
        assert_eq!(set(&row_of(other).principal_login), "guest");

        let mut known = event(principal(Level::User, "a1"), AuditOutcome::Committed);
        known.function = "auth.login".into();
        known.params = json!({ "login": "alice" });
        assert_eq!(set(&row_of(known).principal_login), "a1");
    }

    #[test]
    fn a_nul_is_replaced_in_every_text_and_in_the_keys_and_values_of_the_json() {
        let mut claim = event(principal(Level::Guest, "guest"), AuditOutcome::Committed);
        claim.function = "auth.login".into();
        claim.request_id = "req\0".into();
        claim.params = json!({ "login": "nul\0probe", "k\0": [{ "deep": "\0" }], "n": 1 });
        claim.subject = Some("s\0".into());
        claim.result = Some(json!({ "id": "\0" }));
        let row = row_of(claim);
        assert_eq!(set(&row.request_id), "req\u{fffd}");
        assert_eq!(set(&row.principal_login), "nul\u{fffd}probe");
        assert_eq!(set(&row.subject).as_deref(), Some("s\u{fffd}"));
        assert_eq!(set(&row.after), Some(json!({ "id": "\u{fffd}" })));
        assert_eq!(
            set(&row.params_redacted),
            json!({ "login": "nul\u{fffd}probe", "k\u{fffd}": [{ "deep": "\u{fffd}" }], "n": 1 })
        );
    }

    #[test]
    fn a_guest_keeps_8_kib_and_a_signed_in_caller_64_and_neither_a_secret_nor_the_login_is_lost() {
        let params = |bytes: usize| json!({ "login": "alice", "password": "***", "note": "x".repeat(bytes) });
        let cut = json!({
            "login": "alice",
            "password": "***",
            "note": format!("{}…", "x".repeat(super::super::size::CUT_CHARS)),
        });
        for (level, kept, over) in [
            (Level::Guest, 8000, 8 << 10),
            (Level::User, 65_000, 64 << 10),
        ] {
            let mut claim = event(principal(level, "someone"), AuditOutcome::Committed);
            claim.function = "auth.login".into();
            claim.params = params(kept);
            claim.result = Some(params(over));
            let row = row_of(claim.clone());
            assert_eq!(set(&row.params_redacted), claim.params, "{level}");
            assert_eq!(set(&row.after), Some(cut.clone()), "{level}");
        }
        let mut claim = event(principal(Level::Guest, "guest"), AuditOutcome::Committed);
        claim.function = "auth.login".into();
        let ids = json!(vec![0; 9000]);
        claim.params = json!({ "login": "alice", "ids": ids });
        let row = row_of(claim);
        assert_eq!(
            set(&row.params_redacted),
            json!({ "login": "alice", "ids": { "truncated": size(&ids) } })
        );
        assert_eq!(set(&row.principal_login), "alice");
    }

    #[test]
    fn an_event_weighs_at_most_four_times_its_limit_whatever_its_bodies_are_made_of() {
        for (level, limit) in [
            (Level::Guest, GUEST_EVENT_BYTES),
            (Level::User, EVENT_BYTES),
        ] {
            let mut heavy = event(principal(level, "someone"), AuditOutcome::Committed);
            let zeros = json!(vec![0; limit / 2 - 10]);
            heavy.params = json!({ "ids": zeros });
            heavy.result = Some(json!({ "ids": zeros }));
            heavy.subject = Some("s".repeat(limit));
            assert!(size(&heavy.params) <= limit);
            let measured = Measured::of(heavy);
            assert!(measured.weight() <= limit * WEIGHT_PER_BYTE, "{level}");
            assert_eq!(
                set(&measured.row.params_redacted),
                json!({ "ids": { "truncated": size(&zeros) } }),
                "{level}"
            );
        }
    }

    #[test]
    fn a_hundred_lists_of_small_numbers_leave_the_next_event_its_bodies() {
        let (sink, mut worker) = channel();
        let mut heavy = event(principal(Level::User, "a1"), AuditOutcome::Committed);
        heavy.params = json!({ "ids": vec![0; 32_000] });
        for _ in 0..100 {
            sink.record(heavy.clone());
        }
        let ordinary = event(principal(Level::User, "a2"), AuditOutcome::Committed);
        sink.record(ordinary.clone());
        let mut last = None;
        while let Ok(Message::Event(entry)) = worker.rx.try_recv() {
            last = Some(entry.row);
        }
        let last = last.expect("the ordinary event");
        assert_eq!(set(&last.principal_login), "a2");
        assert_eq!(set(&last.params_redacted), ordinary.params);
        assert_eq!(set(&last.after), ordinary.result);
    }

    #[tokio::test]
    async fn a_batch_closes_without_its_wait_once_half_of_the_budget_is_held() {
        let (sink, mut worker) = channel();
        for (held, waits) in [
            (CHANNEL_BYTES / 2 - (64 << 10), true),
            (CHANNEL_BYTES / 2, false),
        ] {
            for _ in 0..3 {
                sink.record(event(principal(Level::User, "a1"), AuditOutcome::Committed));
            }
            let _others = sink.budget.hold(held).expect("the budget is free");
            let first = worker.rx.recv().await.expect("an event");
            let started = Instant::now();
            let batch = worker.gather(first).await;
            assert_eq!(batch.rows.len(), 3, "{held}");
            assert_eq!(started.elapsed() >= BATCH_WAIT, waits, "{held}");
        }
    }

    #[test]
    fn an_event_over_the_budget_goes_without_its_bodies_and_the_budget_comes_back() {
        let (sink, mut worker) = channel();
        let mut heavy = event(principal(Level::User, "a1"), AuditOutcome::Committed);
        heavy.params = json!({ "ids": vec![0; 3000] });
        let bytes = size(&heavy.params);
        let fitting = CHANNEL_BYTES / Measured::of(heavy.clone()).weight();
        for _ in 0..fitting + 5 {
            sink.record(heavy.clone());
        }
        assert_eq!(sink.dropped(), 0);
        assert!(sink.budget.held.load(Ordering::Acquire) <= CHANNEL_BYTES);
        let mut bodies = Vec::new();
        while let Ok(Message::Event(entry)) = worker.rx.try_recv() {
            bodies.push(set(&entry.row.params_redacted));
            if bodies.len() == fitting + 5 {
                assert_eq!(set(&entry.row.after), Some(json!({ "truncated": 11 })));
                assert_eq!(set(&entry.row.function), "note.edit");
            }
        }
        assert_eq!(bodies.len(), fitting + 5);
        assert_eq!(bodies[0], heavy.params);
        assert_eq!(bodies[fitting + 4], json!({ "truncated": bytes }));
        assert_eq!(sink.stripped(), 5);
        assert_eq!(sink.budget.held.load(Ordering::Acquire), 0);
        heavy.params = json!({ "ids": vec![0; EVENT_BYTES] });
        sink.record(heavy);
        sink.record(event(principal(Level::User, "a1"), AuditOutcome::Committed));
        assert_eq!(sink.stripped(), 5);
    }

    #[tokio::test]
    async fn a_batch_waits_for_an_absent_database_once_and_counts_each_of_its_rows() {
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .and_then(|listener| listener.local_addr())
            .expect("a port is free")
            .port();
        let patience = Duration::from_secs(2);
        let mut options = keel_sdk::sea_orm::ConnectOptions::new(format!(
            "postgres://keel:keel@127.0.0.1:{port}/keel"
        ));
        options.connect_lazy(true).acquire_timeout(patience);
        let connection = keel_sdk::sea_orm::Database::connect(options)
            .await
            .expect("a lazy pool");
        let (sink, worker) = channel();
        for _ in 0..3 {
            sink.record(event(principal(Level::User, "a1"), AuditOutcome::Committed));
        }
        let running = tokio::spawn(worker.run(Db::from_connection(connection)));
        let started = Instant::now();
        sink.flush().await.expect("the worker answers the flush");
        assert_eq!(sink.dropped(), 3);
        sink.stop().await.expect("the worker stops");
        assert!(started.elapsed() >= patience, "{:?}", started.elapsed());
        assert!(started.elapsed() < patience * 2, "{:?}", started.elapsed());
        running.await.expect("the worker ends");
        assert_eq!(sink.budget.held.load(Ordering::Acquire), 0);
    }

    #[test]
    fn a_lost_connection_is_told_from_a_row_the_database_refuses() {
        let io = || SqlxError::Io(std::io::Error::other("reset"));
        assert!(is_away(&DbErr::Exec(RuntimeErr::SqlxError(io()))));
        assert!(is_away(&DbErr::Conn(RuntimeErr::SqlxError(io()))));
        assert!(!is_away(&DbErr::Exec(RuntimeErr::Internal("row".into()))));
        assert!(!is_away(&DbErr::Query(RuntimeErr::SqlxError(
            SqlxError::RowNotFound
        ))));
    }

    #[test]
    fn via_is_written_as_a_word_and_plugins_and_peers_carry_their_id() {
        assert_eq!(via_text(&Via::Internal), "internal");
        assert_eq!(via_text(&Via::Su), "su");
        assert_eq!(via_text(&Via::Plugin("backup".into())), "plugin:backup");
        assert_eq!(
            via_text(&Via::Peer(
                "01J8A0000000000000000000A1".parse().expect("an id")
            )),
            "peer:01J8A0000000000000000000A1"
        );
    }

    #[test]
    fn a_call_of_an_assistant_names_its_token_however_it_arrived() {
        let token: Id = "01J8A0000000000000000000A1".parse().expect("an id");
        let mark = AssistantScope {
            token,
            change: false,
            remove: false,
        };
        let mut caller = principal(Level::User, "a1");
        caller.assistant = Some(mark);
        for (scope, via) in [
            (Scope::Assistant(mark), Via::Http),
            (Scope::Assistant(mark), Via::Internal),
            (Scope::Functions(vec!["note.edit".into()]), Via::Internal),
            (Scope::Full, Via::Internal),
        ] {
            caller.scope = scope;
            caller.via = via;
            let row = row_of(event(caller.clone(), AuditOutcome::Committed));
            assert_eq!(set(&row.via), format!("assistant:{token}"));
        }
    }

    #[test]
    fn an_event_without_its_details_is_counted_only_when_the_channel_takes_it() {
        let (sink, worker) = channel();
        let _others = sink.budget.hold(CHANNEL_BYTES).expect("the budget is free");
        let ordinary = event(principal(Level::User, "a1"), AuditOutcome::Committed);
        for _ in 0..CHANNEL_CAPACITY {
            sink.record(ordinary.clone());
        }
        let taken = CHANNEL_CAPACITY as u64;
        assert_eq!((sink.stripped(), sink.dropped()), (taken, 0));
        sink.record(ordinary.clone());
        assert_eq!((sink.stripped(), sink.dropped()), (taken, 1));
        drop(worker);
        sink.record(ordinary);
        assert_eq!((sink.stripped(), sink.dropped()), (taken, 2));
    }

    #[tokio::test]
    async fn a_full_channel_drops_the_event_and_counts_it() {
        let (sink, worker) = channel();
        for _ in 0..CHANNEL_CAPACITY {
            sink.record(event(principal(Level::User, "a1"), AuditOutcome::Committed));
        }
        assert_eq!(sink.dropped(), 0);
        sink.record(event(principal(Level::User, "a1"), AuditOutcome::Committed));
        assert_eq!(sink.dropped(), 1);
        drop(worker);
        sink.record(event(principal(Level::User, "a1"), AuditOutcome::Committed));
        assert_eq!(sink.dropped(), 2);
        let error = sink.flush().await.expect_err("the worker is gone");
        assert_eq!(error.key(), "audit.error.not_running");
    }
}
