use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use chrono_tz::Tz;
use keel_sdk::runtime::{CallBuilder, CallHandle};
use keel_sdk::system::{AuditEvent, AuditOutcome, Client};
use keel_sdk::{ByteStream, FunctionDef, KeelError};
use keel_types::{Id, Mode, Principal};
use serde_json::{Value, json};

use super::{
    Dispatcher, Executed, Inner, Origin, Shared, Target, listed, pipe_route_error, subject, timed,
};

pub const PIPE_CLOSE: &str = "keel.pipe.close";
const PIPE_CLOSE_MODULE: &str = "keel";
const OPENING: Duration = Duration::from_secs(30);

#[derive(Debug)]
pub struct OpenedPipe {
    pub stream: ByteStream,
    pub passage: Passage,
}

#[derive(Clone)]
pub struct Passage {
    request_id: String,
    function: String,
    principal: Principal,
    client: Option<Client>,
    tz: Tz,
    params: Value,
    subject: Option<String>,
    nodes: Vec<Id>,
}

impl Passage {
    pub fn function(&self) -> &str {
        &self.function
    }

    pub fn request_id(&self) -> &str {
        &self.request_id
    }

    #[cfg(test)]
    pub(crate) fn probe(principal: Principal) -> Self {
        Self {
            request_id: "probe".to_owned(),
            function: "probe.open".to_owned(),
            principal,
            client: None,
            tz: Tz::UTC,
            params: Value::Null,
            subject: None,
            nodes: Vec::new(),
        }
    }
}

impl fmt::Debug for Passage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Passage")
            .field("function", &self.function)
            .field("request_id", &self.request_id)
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Debug)]
pub struct PipeClosed {
    pub reason: &'static str,
    pub sent: u64,
    pub received: u64,
    pub elapsed: Duration,
}

fn bound(def: &FunctionDef) -> Duration {
    def.limits().timeout.unwrap_or(OPENING)
}

fn unmoved(def: &FunctionDef, asked: Option<&Value>, params: &Value) -> Result<(), KeelError> {
    if def.key().and_then(|key| params.get(key)) == asked {
        return Ok(());
    }
    Err(KeelError::internal("keel.error.pipe_moved").param("function", def.name()))
}

impl Inner {
    fn reader(
        self: &Arc<Self>,
        principal: Principal,
        request_id: &str,
        client: Option<Client>,
        tz: Tz,
        after: Shared,
    ) -> CallHandle {
        CallBuilder::new(principal, request_id)
            .services(self.registry.services().clone())
            .nodes(after.nodes.clone())
            .invoker(self.invoker(after))
            .client(client)
            .tz(tz)
            .read(self.db.clone())
    }

    pub(super) async fn open_pipe(
        self: &Arc<Self>,
        target: &Target<'_>,
        principal: &Principal,
        request_id: &str,
        params: Value,
        origin: Origin,
        after: &Shared,
    ) -> Result<Executed, KeelError> {
        let function = target.function;
        let def = function.def();
        if !origin.pipe || origin.task.is_some() {
            return Err(pipe_route_error(function));
        }
        let pool = self.reader(
            principal.clone(),
            request_id,
            origin.client.clone(),
            origin.tz,
            after.clone(),
        );
        self.admit(target, &pool, &params, true).await?;
        let asked = def.key().and_then(|key| params.get(key)).cloned();
        let mut declared = params.clone();
        target.prepared.drop_undeclared(def.key(), &mut declared);
        let subject = subject(def, &declared);
        timed(Some(bound(def)), async {
            let enriched = self.before(function, &pool, params.clone()).await?;
            unmoved(def, asked.as_ref(), &enriched)?;
            let touched = enriched != params;
            let (mut params, changed) = self.consult(function, &pool, enriched).await?;
            unmoved(def, asked.as_ref(), &params)?;
            if touched || changed {
                self.admit(target, &pool, &params, true).await?;
            }
            after.entered(def.name());
            let data = (def.handler())(pool.call(params.clone())).await?;
            let stream = pool.take_pipe().ok_or_else(|| {
                KeelError::internal("keel.error.pipe_missing").param("function", def.name())
            })?;
            target.prepared.drop_undeclared(def.key(), &mut params);
            Ok(Executed {
                data,
                replay: false,
                after: Vec::new(),
                context: None,
                session: pool.take_session_change(),
                download: None,
                lines: None,
                pipe: Some(OpenedPipe {
                    stream,
                    passage: Passage {
                        request_id: request_id.to_owned(),
                        function: def.name().to_owned(),
                        principal: principal.clone(),
                        client: origin.client,
                        tz: origin.tz,
                        params,
                        subject,
                        nodes: listed(&after.nodes),
                    },
                }),
            })
        })
        .await
    }
}

impl Dispatcher {
    pub async fn readmit(
        &self,
        passage: &Passage,
        principal: &Principal,
        client: &Client,
    ) -> Result<(), KeelError> {
        let Some(target) = self.inner.resolve(&passage.function) else {
            return Err(KeelError::not_found("keel.error.function_not_found")
                .param("function", passage.function.as_str()));
        };
        let pool = self.inner.reader(
            principal.clone(),
            &passage.request_id,
            Some(client.clone()),
            passage.tz,
            Shared::default(),
        );
        self.inner
            .admit(&target, &pool, &passage.params, true)
            .await
    }

    pub fn pipe_closed(&self, passage: &Passage, closed: PipeClosed) {
        let Some(sink) = &self.inner.audit else {
            return;
        };
        sink.record(AuditEvent {
            request_id: passage.request_id.clone(),
            function: PIPE_CLOSE.to_owned(),
            module: PIPE_CLOSE_MODULE.to_owned(),
            mode: Mode::Write,
            principal: passage.principal.clone(),
            client: passage.client.clone(),
            params: json!({
                "function": passage.function,
                "reason": closed.reason,
                "sent": closed.sent,
                "received": closed.received,
            }),
            subject: passage.subject.clone(),
            result: None,
            nodes: passage.nodes.clone(),
            outcome: AuditOutcome::Committed,
            at: self.inner.clock.now(),
            elapsed: closed.elapsed,
        });
    }
}

#[cfg(test)]
mod tests {
    use keel_sdk::{Call, function};

    use super::*;

    #[test]
    fn an_opening_ends_in_time_even_when_its_function_names_none() {
        let named = Duration::from_secs(3);
        let opens = || function::<Value, Value>("probe.open");
        let handler = |_: Call<Value>| async { Ok(Value::Null) };
        assert_eq!(bound(&opens().timeout(named).handler(handler)), named);
        assert_eq!(bound(&opens().handler(handler)), OPENING);
    }
}
