use std::pin::pin;
use std::time::Duration;

use keel::prelude::*;
use keel::sdk::Lines;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::futures::stream::{self, StreamExt};
use keel::sdk::system::{AuditEvent, AuditOutcome, AuditSink, CallExt, Texts};
use keel::sdk::tokio;
use keel::sdk::tokio::sync::mpsc;
use keel::sdk::tokio::time::{Instant, MissedTickBehavior, interval_at};
use keel_kube_client::{Client, Error, LogQuery, Name};

use crate::api::Clusters;
use crate::workload_page::{LIMIT, Place, fault, opened, within};

pub(crate) const LOG: &str = "kube.workload.log";
const LOGS: &str = "kube.workload.logs";
const TAIL: u32 = 500;
const TAIL_MAX: u32 = 5000;
const NAME_MAX: usize = 253;
const QUEUE: usize = 64;
const RECHECK: Duration = Duration::from_secs(3);
const STALLED: Duration = Duration::from_secs(30);
const POD: &str = "pod";
const CONTAINER: &str = "container";
const ERROR_POD: &str = "kube.workload.error.pod";
const ERROR_CONTAINER: &str = "kube.workload.error.container";
const ERROR_UNREAD: &str = "kube.workload.error.unread";
const NOTE_CUT: &str = "kube.workload.log.cut";
const NOTE_CHANGED: &str = "kube.workload.log.changed";
const NOTE_UNCHECKED: &str = "kube.workload.log.unchecked";
const NOTE_QUIET: &str = "kube.workload.log.quiet";
const NOTE_BROKEN: &str = "kube.workload.log.broken";

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
pub(crate) struct WorkloadLog {
    id: Id,
    #[schemars(length(min = 1, max = NAME_MAX))]
    pod: String,
    #[schemars(length(min = 1, max = NAME_MAX))]
    container: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 1, max = TAIL_MAX))]
    tail: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    since: Option<DateTime<Utc>>,
    #[serde(default)]
    previous: bool,
}

struct Tail {
    place: Place,
    db: Db,
    client: Client,
    pod: Name,
    container: Name,
    query: LogQuery,
    texts: Arc<dyn Texts>,
    lang: String,
}

pub(crate) fn register(r: &mut Registrar) {
    r.stream(
        function::<WorkloadLog, LogLine>(LOG)
            .access(Level::Admin, LOGS)
            .key("id")
            .unowned(),
        |call: Call<WorkloadLog>| async move {
            let started = Instant::now();
            let tail = admitted(&call).await?;
            tell(&call, &tail, started)?;
            let (tx, rx) = mpsc::channel(QUEUE);
            tokio::spawn(async move { tail.pump(&tx).await });
            Ok(Lines::new(stream::unfold(rx, |mut rx| async move {
                rx.recv().await.map(|line| (line, rx))
            })))
        },
    );
}

async fn admitted(call: &Call<WorkloadLog>) -> Result<Tail> {
    let params = call.params();
    let stranger = |field: &str, key: &str| KeelError::validation(key).field(field);
    let pod = Name::parse(&params.pod).map_err(|_| stranger(POD, ERROR_POD))?;
    let container =
        Name::parse(&params.container).map_err(|_| stranger(CONTAINER, ERROR_CONTAINER))?;
    let place = Place::read(call.db(), &params.id).await?;
    place.readable().map_err(|key| {
        KeelError::forbidden(key)
            .param("cluster", place.cluster.name.as_str())
            .param("namespace", place.namespace.as_str())
    })?;
    let texts = call.require::<dyn Texts>()?;
    let lang = call.principal().lang.clone();
    let unread = |key: &str| {
        KeelError::unavailable(ERROR_UNREAD).param("reason", words(texts.as_ref(), &lang, key))
    };
    let until = Instant::now() + LIMIT;
    let clusters = call.require::<dyn Clusters>()?;
    let client = opened(clusters.as_ref(), call.db(), &place.cluster.id, until)
        .await?
        .map_err(|key| unread(&key))?;
    let pods = within(
        until,
        client.pods(place.kind, &place.namespace, &place.name),
    )
    .await
    .map_err(|error| unread(&fault(&error)))?;
    let own = pods
        .iter()
        .find(|own| own.name == pod.as_str() && own.namespace == place.namespace.as_str())
        .ok_or_else(|| stranger(POD, ERROR_POD))?;
    if !own
        .containers
        .iter()
        .any(|own| own.name == container.as_str())
    {
        return Err(stranger(CONTAINER, ERROR_CONTAINER));
    }
    let query = LogQuery {
        follow: !params.previous,
        tail: params.tail.or(Some(if params.since.is_some() {
            TAIL_MAX
        } else {
            TAIL
        })),
        since: params.since,
        previous: params.previous,
        timestamps: true,
    };
    Ok(Tail {
        place,
        db: call.db().clone(),
        client,
        pod,
        container,
        query,
        texts,
        lang,
    })
}

fn tell(call: &Call<WorkloadLog>, tail: &Tail, started: Instant) -> Result<()> {
    let mut params = tail.place.named();
    params.insert(POD.to_owned(), json!(tail.pod.as_str()));
    params.insert(CONTAINER.to_owned(), json!(tail.container.as_str()));
    let params = Value::Object(params);
    let Ok(sink) = call.require::<dyn AuditSink>() else {
        tracing::warn!(workload = %params, "a log was opened and there is no audit to name it");
        return Ok(());
    };
    sink.record(AuditEvent {
        request_id: call.request_id().to_owned(),
        function: LOG.to_owned(),
        module: crate::MODULE.id.to_owned(),
        mode: call.mode(),
        principal: call.principal().clone(),
        client: call.client().cloned(),
        subject: Some(tail.place.row.id.clone()),
        params,
        result: None,
        outcome: AuditOutcome::Committed,
        at: call.require::<dyn Clock>()?.now(),
        elapsed: started.elapsed(),
    });
    Ok(())
}

impl Tail {
    async fn pump(self, tx: &mpsc::Sender<LogLine>) {
        let mut lines = pin!(self.client.logs(
            &self.place.namespace,
            &self.pod,
            &self.container,
            &self.query
        ));
        let mut check = interval_at(Instant::now() + RECHECK, RECHECK);
        check.set_missed_tick_behavior(MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                biased;
                () = tx.closed() => return,
                _ = check.tick() => {
                    let note = match self.place.stands(&self.db).await {
                        Ok(true) => continue,
                        Ok(false) => NOTE_CHANGED,
                        Err(error) => {
                            tracing::warn!(workload = self.place.row.id, error = %error, "the access of an open log was not checked again");
                            NOTE_UNCHECKED
                        }
                    };
                    self.say(tx, LogLevel::Error, note, json!({})).await;
                    return;
                }
                line = lines.next() => match line {
                    None => return,
                    Some(Ok(line)) => {
                        let told = LogLine { at: line.at, level: LogLevel::Info, text: line.text };
                        if !sent(tx, told).await {
                            return;
                        }
                        if line.cut && !self.say(tx, LogLevel::Warn, NOTE_CUT, json!({})).await {
                            return;
                        }
                    }
                    Some(Err(error)) => {
                        let reason = words(self.texts.as_ref(), &self.lang, &fault(&error));
                        let told = json!({ "reason": reason });
                        let (level, note) = ending(self.query.follow, &error);
                        self.say(tx, level, note, told).await;
                        return;
                    }
                },
            }
        }
    }

    async fn say(
        &self,
        tx: &mpsc::Sender<LogLine>,
        level: LogLevel,
        key: &str,
        params: Value,
    ) -> bool {
        let text = self
            .texts
            .text(&self.lang, key, &params)
            .unwrap_or_else(|| key.to_owned());
        sent(tx, LogLine::new(level, text)).await
    }
}

fn ending(follow: bool, error: &Error) -> (LogLevel, &'static str) {
    match error {
        Error::Timeout { sent: true } if follow => (LogLevel::Debug, NOTE_QUIET),
        _ => (LogLevel::Error, NOTE_BROKEN),
    }
}

async fn sent(tx: &mpsc::Sender<LogLine>, line: LogLine) -> bool {
    tx.send_timeout(line, STALLED).await.is_ok()
}

fn words(texts: &dyn Texts, lang: &str, key: &str) -> String {
    texts
        .text(lang, key, &json!({}))
        .unwrap_or_else(|| key.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_followed_log_that_stays_quiet_ends_without_an_error() {
        let quiet = Error::Timeout { sent: true };
        assert_eq!(ending(true, &quiet), (LogLevel::Debug, NOTE_QUIET));
        for (follow, error) in [
            (false, quiet),
            (true, Error::Timeout { sent: false }),
            (true, Error::TooLarge),
        ] {
            assert_eq!(ending(follow, &error), (LogLevel::Error, NOTE_BROKEN));
        }
    }
}
