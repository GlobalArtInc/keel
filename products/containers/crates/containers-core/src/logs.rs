use std::time::Duration;

use keel::prelude::*;
use keel::sdk::Lines;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::futures::stream;
use keel::sdk::sea_orm::EntityTrait;
use keel::sdk::system::{AuditEvent, AuditOutcome, AuditSink, CallExt, Texts};
use keel::sdk::tokio;
use keel::sdk::tokio::sync::mpsc;
use keel::sdk::tokio::time::{Instant, sleep_until};
use keel_containers_servers::api::Fault;
use keel_host::api::{HostExecutor, Origin};

use crate::actions::ERROR_OFFER;
use crate::container::READ;
use crate::entity::container;
use crate::page::{NO_ANSWER, found, server_of};
use crate::poll::PRODUCT;
use crate::read;
use crate::text::say;
use crate::wire::{LogChunk, LogPage};

const LOGS: &str = "containers.container.logs";
const AGENT_LOGS: &str = "containers.logs";
const TAIL: u32 = 500;
const TAIL_MAX: u32 = 5000;
const QUEUE: usize = 64;
const PACE: Duration = Duration::from_secs(1);
const RECHECK: Duration = Duration::from_secs(3);
const STALLED: Duration = Duration::from_secs(30);
const NANOS_MAX: u32 = 999_999_999;
const ERROR_UNREAD: &str = "containers.container.error.log_unread";
const NOTE_BROKEN: &str = "containers.container.log.broken";
const NOTE_CHANGED: &str = "containers.container.log.changed";
const NOTE_UNCHECKED: &str = "containers.container.log.unchecked";
const MARK_CUT: &str = "containers.container.log.cut";

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "ContainersContainerLog")]
struct Asked {
    id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 1, max = TAIL_MAX))]
    tail: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    since: Option<DateTime<Utc>>,
}

struct Follow {
    db: Db,
    executor: Arc<dyn HostExecutor>,
    origin: Origin,
    texts: Arc<dyn Texts>,
    lang: String,
    row: container::Model,
    engine_id: String,
    after: Option<String>,
    lines: u32,
}

pub(crate) fn register(r: &mut Registrar) {
    r.stream(
        function::<Asked, LogLine>(LOGS)
            .access(Level::Admin, READ)
            .key("id")
            .unowned(),
        |call: Call<Asked>| async move {
            let started = Instant::now();
            let (follow, first) = admitted(&call).await?;
            tell(&call, &follow, started)?;
            let (tx, rx) = mpsc::channel(QUEUE);
            tokio::spawn(async move { follow.pump(first, started, &tx).await });
            Ok(Lines::new(stream::unfold(rx, |mut rx| async move {
                rx.recv().await.map(|line| (line, rx))
            })))
        },
    );
}

async fn admitted(call: &Call<Asked>) -> Result<(Follow, LogPage)> {
    let params = call.params();
    let row = found(call.db(), &params.id).await?;
    let Some(engine_id) = row.engine_id.clone() else {
        return Err(KeelError::conflict(ERROR_OFFER).param("name", row.name.as_str()));
    };
    let server = server_of(call, &row).await?;
    let texts = call.require::<dyn Texts>()?;
    let lang = call.principal().lang.clone();
    let unread = |key: &str, told: Value| {
        KeelError::unavailable(ERROR_UNREAD).param("reason", say(texts.as_ref(), &lang, key, told))
    };
    if !server.local {
        return Err(unread(NO_ANSWER, json!({})));
    }
    let after = params.since.and_then(place_of);
    let follow = Follow {
        db: call.db().clone(),
        executor: call.require::<dyn HostExecutor>()?,
        origin: Origin::new(PRODUCT, call.principal(), call.request_id()),
        texts: Arc::clone(&texts),
        lang: lang.clone(),
        row,
        engine_id,
        lines: params
            .tail
            .unwrap_or(if after.is_some() { TAIL_MAX } else { TAIL }),
        after,
    };
    let first = follow.ask().await.map_err(|error| {
        let Fault { key, params, .. } = read::fault(&error);
        unread(&key, Value::Object(params))
    })?;
    Ok((follow, first))
}

fn tell(call: &Call<Asked>, follow: &Follow, started: Instant) -> Result<()> {
    let params = json!({ "name": follow.row.name, "serverId": follow.row.server_id });
    let Ok(sink) = call.require::<dyn AuditSink>() else {
        tracing::warn!(container = %params, "a log was opened and there is no audit to name it");
        return Ok(());
    };
    sink.record(AuditEvent {
        request_id: call.request_id().to_owned(),
        function: LOGS.to_owned(),
        module: crate::MODULE.id.to_owned(),
        mode: call.mode(),
        principal: call.principal().clone(),
        client: call.client().cloned(),
        subject: Some(follow.row.id.clone()),
        params,
        result: None,
        nodes: Vec::new(),
        outcome: AuditOutcome::Committed,
        at: call.require::<dyn Clock>()?.now(),
        elapsed: started.elapsed(),
    });
    Ok(())
}

impl Follow {
    async fn ask(&self) -> Result<LogPage> {
        let host = self.executor.on(self.origin.clone());
        let args = json!({ "id": self.engine_id, "after": self.after, "lines": self.lines });
        read::ask(&host, AGENT_LOGS, args).await
    }

    async fn pump(mut self, mut page: LogPage, mut asked: Instant, tx: &mpsc::Sender<LogLine>) {
        let mut checked = asked;
        let mut at = None;
        let cut = say(self.texts.as_ref(), &self.lang, MARK_CUT, json!({}));
        loop {
            let is_empty = page.lines.is_empty();
            for chunk in page.lines {
                let line = shown(chunk, &mut at, &cut);
                if !sent(tx, line).await {
                    return;
                }
            }
            self.after = page.after;
            let is_over = !page.has_more && !self.row.running;
            let is_placeless = !is_empty && self.after.is_none();
            if is_over || is_placeless {
                return;
            }
            self.lines = TAIL_MAX;
            tokio::select! {
                () = tx.closed() => return,
                () = sleep_until(asked + PACE) => {}
            }
            if checked.elapsed() >= RECHECK {
                checked = Instant::now();
                match self.stands().await {
                    Ok(Some(is_running)) => self.row.running = is_running,
                    Ok(None) => return self.say(tx, NOTE_CHANGED, json!({})).await,
                    Err(error) => {
                        tracing::warn!(container = self.row.id, %error, "the container of an open log was not checked again");
                        return self.say(tx, NOTE_UNCHECKED, json!({})).await;
                    }
                }
            }
            asked = Instant::now();
            let answer = tokio::select! {
                () = tx.closed() => return,
                answer = self.ask() => answer,
            };
            page = match answer {
                Ok(page) => page,
                Err(error) => {
                    let Fault { key, params, .. } = read::fault(&error);
                    let reason = say(self.texts.as_ref(), &self.lang, &key, Value::Object(params));
                    return self.say(tx, NOTE_BROKEN, json!({ "reason": reason })).await;
                }
            };
        }
    }

    async fn stands(&self) -> Result<Option<bool>> {
        let now = container::Entity::find_by_id(self.row.id.as_str())
            .one(&self.db)
            .await?;
        Ok(now
            .filter(|now| now.engine_id.as_deref() == Some(self.engine_id.as_str()))
            .map(|now| now.running))
    }

    async fn say(&self, tx: &mpsc::Sender<LogLine>, key: &str, params: Value) {
        let text = say(self.texts.as_ref(), &self.lang, key, params);
        if !sent(tx, LogLine::new(LogLevel::Warn, text)).await {
            tracing::debug!(
                container = self.row.id,
                key,
                "a note of a log found no reader"
            );
        }
    }
}

fn shown(chunk: LogChunk, last: &mut Option<DateTime<Utc>>, cut: &str) -> LogLine {
    let read = chunk
        .at
        .and_then(|at| DateTime::parse_from_rfc3339(&at).ok())
        .map(|at| at.with_timezone(&Utc));
    let at = read.or(if chunk.is_continued { *last } else { None });
    *last = at;
    let level = if chunk.is_error {
        LogLevel::Error
    } else {
        LogLevel::Info
    };
    let text = if chunk.is_cut {
        format!("{} … {cut}", chunk.text)
    } else {
        chunk.text
    };
    let line = LogLine::new(level, text);
    match at {
        Some(at) => line.at(at),
        None => line,
    }
}

fn place_of(since: DateTime<Utc>) -> Option<String> {
    let seconds = u64::try_from(since.timestamp()).ok()?;
    let nanos = since.timestamp_subsec_nanos().min(NANOS_MAX);
    Some(format!("{seconds}.{nanos:09}:0"))
}

async fn sent(tx: &mpsc::Sender<LogLine>, line: LogLine) -> bool {
    tx.send_timeout(line, STALLED).await.is_ok()
}
