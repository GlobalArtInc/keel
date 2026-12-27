use std::pin::pin;
use std::time::Duration;

use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::futures::stream::{self, StreamExt};
use keel::sdk::serde_json::Map;
use keel::sdk::system::{AuditEvent, AuditOutcome, AuditSink, CallExt, Texts};
use keel::sdk::tokio;
use keel::sdk::tokio::sync::mpsc;
use keel::sdk::tokio::time::{Instant, MissedTickBehavior, interval_at};
use keel_kube_client::{Client, Error, LogQuery, Name, Namespace};

use crate::workload_page::fault;

pub(crate) const TAIL_MAX: u32 = 5000;
pub(crate) const NAME_MAX: usize = 253;
pub(crate) const CONTAINER: &str = "container";
pub(crate) const ERROR_CONTAINER: &str = "kube.workload.error.container";
const TAIL: u32 = 500;
const QUEUE: usize = 64;
const RECHECK: Duration = Duration::from_secs(3);
const STALLED: Duration = Duration::from_secs(30);
const POD: &str = "pod";
const ERROR_UNREAD: &str = "kube.workload.error.unread";
const NOTE_CUT: &str = "kube.workload.log.cut";
const NOTE_CHANGED: &str = "kube.workload.log.changed";
const NOTE_UNCHECKED: &str = "kube.workload.log.unchecked";
const NOTE_QUIET: &str = "kube.workload.log.quiet";
const NOTE_BROKEN: &str = "kube.workload.log.broken";

pub(crate) trait Ground: Send + Sync + 'static {
    fn holds(&self, db: &Db) -> impl Future<Output = Result<bool>> + Send;
}

pub(crate) struct Voice {
    texts: Arc<dyn Texts>,
    lang: String,
}

pub(crate) struct Tail<G> {
    pub ground: G,
    pub subject: String,
    pub db: Db,
    pub client: Client,
    pub namespace: Namespace,
    pub pod: Name,
    pub container: Name,
    pub query: LogQuery,
    pub voice: Voice,
}

pub(crate) fn asked(
    tail: Option<u32>,
    since: Option<DateTime<Utc>>,
    previous: bool,
    follow: bool,
) -> LogQuery {
    LogQuery {
        follow: follow && !previous,
        tail: tail.or(Some(if since.is_some() { TAIL_MAX } else { TAIL })),
        since,
        previous,
        timestamps: true,
    }
}

impl Voice {
    pub(crate) fn of<P>(call: &Call<P>) -> Result<Self> {
        Ok(Self {
            texts: call.require::<dyn Texts>()?,
            lang: call.principal().lang.clone(),
        })
    }

    pub(crate) fn unread(&self, key: &str) -> KeelError {
        KeelError::unavailable(ERROR_UNREAD).param("reason", self.words(key, &json!({})))
    }

    pub(crate) fn words(&self, key: &str, params: &Value) -> String {
        self.texts
            .text(&self.lang, key, params)
            .unwrap_or_else(|| key.to_owned())
    }
}

#[cfg(test)]
impl Voice {
    pub(crate) fn of_keys() -> Self {
        struct Keys;

        impl Texts for Keys {
            fn text(&self, _: &str, key: &str, params: &Value) -> Option<String> {
                let params = params.as_object()?.iter().map(|(name, value)| {
                    let shown = value.as_str().map(str::to_owned);
                    format!(" {name}={}", shown.unwrap_or_else(|| value.to_string()))
                });
                Some([key.to_owned()].into_iter().chain(params).collect())
            }
        }

        Self {
            texts: Arc::new(Keys),
            lang: "en".to_owned(),
        }
    }
}

impl<G: Ground> Tail<G> {
    pub(crate) fn open<P>(
        self,
        call: &Call<P>,
        function: &str,
        named: Map<String, Value>,
        started: Instant,
    ) -> Result<Lines> {
        self.tell(call, function, named, started)?;
        let (tx, rx) = mpsc::channel(QUEUE);
        tokio::spawn(async move { self.pump(&tx).await });
        Ok(Lines::new(stream::unfold(rx, |mut rx| async move {
            rx.recv().await.map(|line| (line, rx))
        })))
    }

    fn tell<P>(
        &self,
        call: &Call<P>,
        function: &str,
        mut params: Map<String, Value>,
        started: Instant,
    ) -> Result<()> {
        params.insert(POD.to_owned(), json!(self.pod.as_str()));
        params.insert(CONTAINER.to_owned(), json!(self.container.as_str()));
        let params = Value::Object(params);
        let Ok(sink) = call.require::<dyn AuditSink>() else {
            tracing::warn!(log = %params, "a log was opened and there is no audit to name it");
            return Ok(());
        };
        sink.record(AuditEvent {
            request_id: call.request_id().to_owned(),
            function: function.to_owned(),
            module: crate::MODULE.id.to_owned(),
            mode: call.mode(),
            principal: call.principal().clone(),
            client: call.client().cloned(),
            subject: Some(self.subject.clone()),
            params,
            result: None,
            nodes: Vec::new(),
            outcome: AuditOutcome::Committed,
            at: call.require::<dyn Clock>()?.now(),
            elapsed: started.elapsed(),
        });
        Ok(())
    }

    async fn pump(self, tx: &mpsc::Sender<LogLine>) {
        let mut lines =
            pin!(
                self.client
                    .logs(&self.namespace, &self.pod, &self.container, &self.query)
            );
        let mut check = interval_at(Instant::now() + RECHECK, RECHECK);
        check.set_missed_tick_behavior(MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                biased;
                () = tx.closed() => return,
                _ = check.tick() => {
                    let note = match self.ground.holds(&self.db).await {
                        Ok(true) => continue,
                        Ok(false) => NOTE_CHANGED,
                        Err(error) => {
                            tracing::warn!(subject = self.subject, error = %error, "the access of an open log was not checked again");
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
                        let reason = self.voice.words(&fault(&error), &json!({}));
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
        sent(tx, LogLine::new(level, self.voice.words(key, &params))).await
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

    #[test]
    fn a_log_of_an_ended_container_is_not_followed() {
        assert!(asked(None, None, false, true).follow);
        assert!(!asked(None, None, false, false).follow);
        assert!(!asked(None, None, true, true).follow);
        assert_eq!(asked(None, None, false, true).tail, Some(TAIL));
        let since = Some(DateTime::<Utc>::UNIX_EPOCH);
        assert_eq!(asked(None, since, false, true).tail, Some(TAIL_MAX));
    }
}
