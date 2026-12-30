mod caller;
mod flights;
mod gate;
mod group;
pub(crate) mod guards;
pub(crate) mod idempotency;
mod list;
mod live;
mod masks;
mod outbox;
mod pipe;
mod raw;
mod schema;
mod size;
pub(crate) mod strip;
mod task;
mod unit;
mod validate;

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use chrono_tz::Tz;
use futures::future::{Aborted, BoxFuture};
use keel_sdk::runtime::{
    AfterCommitHook, Before, CallBuilder, CallHandle, CommitHook, Invoked, Invoker, Stored,
    natural_mode,
};
use keel_sdk::system::{AuditEvent, AuditOutcome, AuditSink, Client, SessionChange, TaskRunner};
use keel_sdk::{
    AfterContext, Db, Download, FunctionDef, KeelError, Lines, SettingsSource, TaskHandle,
};
use keel_types::descriptor::KeelAttrs;
use keel_types::{
    CallError, Envelope, ErrorCode, EventSubject, GroupResult, Id, Idempotency, Kind, Level, Meta,
    MetaPrincipal, Mode, Principal, Via,
};
use sea_orm::{DatabaseConnection, TransactionTrait};
use serde_json::{Map, Value};
use tokio::sync::watch;

use crate::clock::{Clock, SystemClock};
use crate::http::Projection;
use crate::registry::{Function, Registry};

pub use caller::CallerHandle;
pub(crate) use gate::GateHandle;
pub use group::{GROUP_BODY_KEY, MULTI_FIELD_KEY, MULTI_UNMASKED_KEY};
pub use idempotency::{
    HOURS_SETTING as IDEMPOTENCY_HOURS_SETTING, KEY_MAX_LEN as IDEMPOTENCY_KEY_MAX_LEN,
    MALFORMED_KEY as IDEMPOTENCY_MALFORMED_KEY, REQUIRED_KEY as IDEMPOTENCY_REQUIRED_KEY,
};
pub use live::{LIVE_CAPACITY, LiveBus};
pub(crate) use masks::MaskHandle;
pub use outbox::{MAX_BATCH as OUTBOX_BATCH, OutboxFeed, RELAY_LOCAL_KEY, RELAY_TAKEN_KEY};
pub use pipe::{OpenedPipe, PIPE_CLOSE, Passage, PipeClosed};
pub(crate) use raw::stream_route_error;
pub use raw::{
    DOWNLOAD_ROUTE_KEY, PIPE_ROUTE_KEY, RAW_PREFIX, STREAM_ROUTE_KEY, UPLOAD_ROUTE_KEY,
    download_route_error, pipe_route_error, raw_route, upload_route_error,
};
pub use strip::MASK;
pub use task::BATCH_LOG_PREFIX;
pub(crate) use task::answers_task;
pub(crate) use unit::Unit;
pub use validate::{FILE_ENCODING_KEY, FILE_TOO_LARGE_KEY, FILE_TYPE_KEY, NUL_KEY, SchemaError};

use flights::{Errand, Flights, PLACE_WAIT, Place};
pub(crate) use strip::Plan;
pub(crate) use validate::{ParamsValidator, file_encoding, file_too_large, file_type};

pub const GROUP_READ_KEY: &str = "keel.error.group_read";
const UNAVAILABLE_KEY: &str = "keel.error.unavailable";

pub const HOOK_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Clone)]
pub struct Dispatcher {
    inner: Arc<Inner>,
}

struct Inner {
    registry: Arc<Registry>,
    db: DatabaseConnection,
    prepared: BTreeMap<String, Prepared>,
    audit: Option<Arc<dyn AuditSink>>,
    runner: Option<Arc<dyn TaskRunner>>,
    outbox: Option<Arc<OutboxFeed>>,
    settings: Option<Arc<dyn SettingsSource>>,
    fingerprints: Option<Arc<idempotency::Fingerprints>>,
    clock: Arc<dyn Clock>,
    hook_timeout: Duration,
    flights: Flights,
    standing: watch::Sender<u64>,
}

struct Prepared {
    validator: validate::ParamsValidator,
    group: Option<validate::ParamsValidator>,
    params: strip::Plan,
    mask: masks::ParamsMask,
    result: strip::Plan,
    patched: Vec<String>,
    declared: Option<BTreeSet<String>>,
}

impl Prepared {
    fn drop_undeclared(&self, key: Option<&str>, params: &mut Value) {
        let (Some(declared), Value::Object(object)) = (&self.declared, params) else {
            return;
        };
        if self.group.is_some() && key.is_some_and(|key| group::is_body(key, object)) {
            group::retain_declared(object, declared);
        } else {
            object.retain(|name, _| declared.contains(name));
        }
    }
}

enum Work {
    Single(Value),
    Group(group::Group),
}

struct GroupRows {
    key: String,
    read: String,
    read_key: String,
    properties: BTreeSet<String>,
}

struct Target<'a> {
    function: &'a Function,
    prepared: &'a Prepared,
}

#[derive(Clone, Debug, Default)]
pub struct CallOptions {
    pub request_id: Option<String>,
    pub idempotency_key: Option<String>,
    pub client: Option<Client>,
    pub tz: Option<Tz>,
    pub task: Option<TaskHandle>,
    pub pipe: bool,
    pub patience: Option<Duration>,
}

#[derive(Debug)]
pub struct Reply {
    pub envelope: Envelope<Value>,
    pub replay: bool,
    pub session: Option<SessionChange>,
    pub download: Option<Download>,
    pub lines: Option<Lines>,
    pub pipe: Option<OpenedPipe>,
}

impl Reply {
    pub fn status(&self) -> u16 {
        self.envelope.status()
    }

    pub fn data(&self) -> Option<&Value> {
        match &self.envelope {
            Envelope::Ok { data, .. } => Some(data),
            Envelope::Err { .. } => None,
        }
    }

    pub fn error(&self) -> Option<&CallError> {
        match &self.envelope {
            Envelope::Ok { .. } => None,
            Envelope::Err { error } => Some(error),
        }
    }
}

struct Executed {
    data: Value,
    replay: bool,
    after: Vec<AfterCommitHook>,
    context: Option<AfterContext>,
    session: Option<SessionChange>,
    download: Option<Download>,
    lines: Option<Lines>,
    pipe: Option<OpenedPipe>,
}

struct Performed {
    data: Value,
    download: Option<Download>,
    lines: Option<Lines>,
}

enum Stage {
    Ended(Box<Executed>),
    Performed(CallHandle, Result<Performed, KeelError>),
}

fn audited(def: &FunctionDef, principal: &Principal) -> bool {
    principal.is_assistant()
        || def.mode() == Mode::Write
        || matches!(def.kind(), Kind::Download | Kind::Upload | Kind::Stream)
}

type Nodes = Arc<Mutex<Vec<Id>>>;

struct Origin {
    client: Option<Client>,
    tz: Tz,
    task: Option<TaskHandle>,
    handled: Arc<AtomicBool>,
    signed_in: SignedIn,
    nodes: Nodes,
    pipe: bool,
}

struct Recorded {
    params: Value,
    client: Option<Client>,
    handled: Arc<AtomicBool>,
    signed_in: SignedIn,
    nodes: Nodes,
}

impl Recorded {
    fn event(
        self,
        target: &Target<'_>,
        principal: &Principal,
        request_id: &str,
        outcome: &Result<Executed, KeelError>,
        at: DateTime<Utc>,
        elapsed: Duration,
    ) -> AuditEvent {
        let def = target.function.def();
        let Recorded {
            mut params,
            client,
            handled,
            signed_in,
            nodes,
        } = self;
        let refused = outcome.is_err() && !handled.load(Ordering::SeqCst);
        target.prepared.drop_undeclared(def.key(), &mut params);
        let subject = subject(def, &params);
        target.prepared.mask.apply(&mut params);
        if refused && principal.level != Level::Guest {
            params = size::refused(params);
        }
        let result = match outcome {
            Ok(executed)
                if def.audits_result() || (def.kind() == Kind::Form && def.key().is_some()) =>
            {
                let mut result = executed.data.clone();
                target.prepared.result.mask_once(&mut result);
                Some(result)
            }
            _ => None,
        };
        let mut principal = principal.clone();
        if principal.level == Level::Guest
            && let Some(login) = signed_in
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take()
        {
            principal.login = login;
        }
        AuditEvent {
            request_id: request_id.to_owned(),
            function: def.name().to_owned(),
            module: def.module().to_owned(),
            mode: def.mode(),
            principal,
            client,
            params,
            subject,
            result,
            nodes: listed(&nodes),
            outcome: match outcome {
                Ok(_) => AuditOutcome::Committed,
                Err(error) => AuditOutcome::Failed {
                    error: error.to_call_error(),
                },
            },
            at,
            elapsed,
        }
    }
}

fn listed(nodes: &Nodes) -> Vec<Id> {
    nodes.lock().unwrap_or_else(PoisonError::into_inner).clone()
}

fn subject(def: &FunctionDef, params: &Value) -> Option<String> {
    let key = def.key()?;
    subject_of(params, key).or_else(|| subject_of(params, group::IDS))
}

fn subject_of(params: &Value, key: &str) -> Option<String> {
    match params.get(key)? {
        Value::Null => None,
        Value::String(id) => Some(id.clone()),
        other => Some(other.to_string()),
    }
}

fn single_id(params: &Value, key: &str) -> Option<Id> {
    params.get(key)?.as_str()?.parse().ok()
}

fn subject_kind(function: &str) -> &str {
    function.rsplit_once('.').map_or(function, |(kind, _)| kind)
}

#[derive(Default)]
struct CallShared {
    after: Mutex<Vec<AfterCommitHook>>,
    committed: Mutex<Vec<CommitHook>>,
    outbox: AtomicU64,
    function: String,
    handled: Arc<AtomicBool>,
    signed_in: SignedIn,
    nodes: Nodes,
}

type Shared = Arc<CallShared>;
type SignedIn = Arc<Mutex<Option<String>>>;

impl CallShared {
    fn of(function: &str, handled: Arc<AtomicBool>, signed_in: SignedIn, nodes: Nodes) -> Self {
        Self {
            function: function.to_owned(),
            handled,
            signed_in,
            nodes,
            ..Self::default()
        }
    }

    fn entered(&self, function: &str) {
        if self.function == function {
            self.handled.store(true, Ordering::SeqCst);
        }
    }

    fn joined(&self, handle: &CallHandle) {
        self.committed
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .extend(handle.take_on_commit());
    }

    fn committed(&self) {
        let hooks = std::mem::take(
            &mut *self
                .committed
                .lock()
                .unwrap_or_else(PoisonError::into_inner),
        );
        for hook in hooks {
            hook();
        }
    }

    fn wrote(&self, seq: u64) {
        self.outbox.fetch_max(seq, Ordering::SeqCst);
    }

    fn written(&self) -> Option<u64> {
        match self.outbox.load(Ordering::SeqCst) {
            0 => None,
            seq => Some(seq),
        }
    }
}

#[derive(Clone, Copy)]
enum Entry {
    Ordinary,
    Internal,
}

struct LocalInvoker {
    inner: Arc<Inner>,
    after: Shared,
}

impl Dispatcher {
    pub fn new(registry: Arc<Registry>, db: DatabaseConnection) -> Result<Self, SchemaError> {
        let mut prepared = BTreeMap::new();
        for function in registry.functions() {
            let descriptor = function.descriptor();
            let group = match (
                group::accepts_groups(function.def(), descriptor),
                &descriptor.ui,
            ) {
                (true, Some(ui)) => {
                    Some(validate::ParamsValidator::partial(descriptor, &ui.multi)?)
                }
                _ => None,
            };
            prepared.insert(
                function.name().to_owned(),
                Prepared {
                    validator: validate::ParamsValidator::new(descriptor)?,
                    group,
                    params: strip::Plan::of_params(descriptor),
                    mask: masks::ParamsMask::of(function),
                    result: strip::Plan::of_result(descriptor),
                    patched: function
                        .patched()
                        .iter()
                        .map(|field| field.name.clone())
                        .collect(),
                    declared: schema::declared(descriptor.params.as_value()),
                },
            );
        }
        let audit = registry.services().get::<dyn AuditSink>();
        let runner = registry.services().get::<dyn TaskRunner>();
        let outbox = registry.services().get::<OutboxFeed>();
        let settings = registry.services().get::<dyn SettingsSource>();
        let fingerprints = registry.services().get::<idempotency::Fingerprints>();
        let clock = registry
            .services()
            .get::<dyn Clock>()
            .unwrap_or_else(|| Arc::new(SystemClock));
        Ok(Self {
            inner: Arc::new(Inner {
                registry,
                db,
                prepared,
                audit,
                runner,
                outbox,
                settings,
                fingerprints,
                clock,
                hook_timeout: HOOK_TIMEOUT,
                flights: Flights::new(),
                standing: watch::Sender::new(0),
            }),
        })
    }

    pub fn hook_timeout(mut self, timeout: Duration) -> Self {
        match Arc::get_mut(&mut self.inner) {
            Some(inner) => inner.hook_timeout = timeout,
            None => tracing::warn!("the hook timeout cannot change once the dispatcher is shared"),
        }
        self
    }

    pub fn registry(&self) -> &Arc<Registry> {
        &self.inner.registry
    }

    pub fn fill_caller(&self) -> bool {
        match self.inner.registry.services().get::<CallerHandle>() {
            Some(handle) => {
                handle.fill(self.clone());
                true
            }
            None => false,
        }
    }

    pub fn fill_outbox(&self, instance: Id) -> bool {
        match &self.inner.outbox {
            Some(feed) => {
                feed.fill(self.inner.db.clone(), instance, self.inner.clock.clone());
                true
            }
            None => false,
        }
    }

    pub fn db(&self) -> &DatabaseConnection {
        &self.inner.db
    }

    pub async fn drain(&self, grace: Duration) {
        self.inner.flights.drain(grace).await;
    }

    pub async fn close(&self, grace: Duration) {
        self.inner.flights.close(grace).await;
    }

    pub(crate) fn standing_changed(&self) {
        self.inner
            .standing
            .send_modify(|changes| *changes = changes.wrapping_add(1));
    }

    pub(crate) fn standing(&self) -> watch::Receiver<u64> {
        self.inner.standing.subscribe()
    }

    pub async fn call(
        &self,
        principal: Principal,
        func: &str,
        params: Value,
        mut options: CallOptions,
    ) -> Reply {
        let request_id = options
            .request_id
            .take()
            .unwrap_or_else(generate_request_id);
        let (errand, place) = match self.inner.apart(func, &principal, &options).await {
            Ok(Some(apart)) => apart,
            Ok(None) => {
                return self
                    .conduct(principal, func, params, request_id, options)
                    .await;
            }
            Err(error) => return error_reply(error, &request_id),
        };
        let dispatcher = self.clone();
        let function = func.to_owned();
        let id = request_id.clone();
        let work = async move {
            let reply = dispatcher
                .conduct(principal, &function, params, id, options)
                .await;
            drop(place);
            reply
        };
        let Some(flight) = self.inner.flights.spawn(errand, func, &request_id, work) else {
            return error_reply(KeelError::unavailable(UNAVAILABLE_KEY), &request_id);
        };
        match flight.await {
            Ok(Ok(reply)) => reply,
            Ok(Err(Aborted)) => error_reply(KeelError::unavailable(UNAVAILABLE_KEY), &request_id),
            Err(error) => match error.try_into_panic() {
                Ok(panic) => std::panic::resume_unwind(panic),
                Err(_) => error_reply(KeelError::unavailable(UNAVAILABLE_KEY), &request_id),
            },
        }
    }

    async fn conduct(
        &self,
        principal: Principal,
        func: &str,
        params: Value,
        request_id: String,
        options: CallOptions,
    ) -> Reply {
        let started = Instant::now();
        let meta_principal = match meta_principal(&principal) {
            Ok(meta_principal) => meta_principal,
            Err(error) => return error_reply(error, &request_id),
        };
        let Some(target) = self.inner.resolve(func) else {
            return error_reply(
                KeelError::not_found("keel.error.function_not_found").param("function", func),
                &request_id,
            );
        };
        let outside = options.task.is_none();
        let handled = Arc::new(AtomicBool::new(false));
        let signed_in = SignedIn::default();
        let nodes = Nodes::default();
        let recorded = (audited(target.function.def(), &principal) && self.inner.audit.is_some())
            .then(|| Recorded {
                params: params.clone(),
                client: options.client.clone(),
                handled: handled.clone(),
                signed_in: signed_in.clone(),
                nodes: nodes.clone(),
            });
        let patience = options
            .patience
            .filter(|_| target.function.def().mode() == Mode::Read);
        let executed = Box::pin(self.inner.execute(
            &target,
            &principal,
            &request_id,
            params,
            options.idempotency_key.as_deref(),
            Origin {
                client: options.client,
                tz: options.tz.unwrap_or(Tz::UTC),
                task: options.task,
                handled,
                signed_in,
                nodes,
                pipe: options.pipe,
            },
        ));
        let outcome = timed(patience, executed).await;
        if let (Some(sink), Some(recorded)) = (&self.inner.audit, recorded)
            && !outcome.as_ref().is_ok_and(|executed| executed.replay)
        {
            sink.record(recorded.event(
                &target,
                &principal,
                &request_id,
                &outcome,
                self.inner.clock.now(),
                started.elapsed(),
            ));
        }
        match outcome {
            Ok(mut executed) => {
                if executed.session.is_some() {
                    self.standing_changed();
                }
                if let Some(hidden) = self.inner.hidden(&principal, outside) {
                    target.prepared.result.cut(&hidden, &mut executed.data);
                }
                if let Some(context) = executed.context
                    && !executed.after.is_empty()
                {
                    self.inner.spawn_after_commit(func, executed.after, context);
                }
                let meta = Meta {
                    request_id,
                    principal: meta_principal,
                };
                Reply {
                    envelope: Envelope::ok(executed.data, meta),
                    replay: executed.replay,
                    session: executed.session,
                    download: executed.download,
                    lines: executed.lines,
                    pipe: executed.pipe,
                }
            }
            Err(error) => error_reply(error, &request_id),
        }
    }
}

pub fn generate_request_id() -> String {
    format!("req-{}", Id::generate().to_string().to_lowercase())
}

pub(crate) fn meta_principal(principal: &Principal) -> Result<Option<MetaPrincipal>, KeelError> {
    if principal.level == Level::Guest {
        return Ok(None);
    }
    principal.meta().map(Some).map_err(|error| {
        let via = serde_json::to_value(&error.0).unwrap_or_default();
        KeelError::internal("keel.error.actor_not_delegated")
            .param("via", via)
            .source(error)
    })
}

fn error_reply(error: KeelError, request_id: &str) -> Reply {
    if error.code() == ErrorCode::Internal {
        tracing::error!(
            request_id,
            error = %error,
            source = ?std::error::Error::source(&error),
            "call failed"
        );
    }
    let mut wire = error.to_call_error();
    wire.request_id = Some(request_id.to_owned());
    Reply {
        envelope: Envelope::err(wire),
        replay: false,
        session: None,
        download: None,
        lines: None,
        pipe: None,
    }
}

impl Inner {
    async fn apart(
        &self,
        func: &str,
        principal: &Principal,
        options: &CallOptions,
    ) -> Result<Option<(Errand, Option<Place>)>, KeelError> {
        let Some(target) = self.resolve(func) else {
            return Ok(None);
        };
        if options.task.is_some() {
            return Ok(None);
        }
        let def = target.function.def();
        if def.is_pipe() {
            return Ok(Some((Errand::Outside, None)));
        }
        let guest = principal.level == Level::Guest;
        let inside = principal.via == Via::Internal;
        Ok(match (def.mode(), natural_mode(def.kind())) {
            (Mode::Write, _) if inside => {
                Some((Errand::Inside, self.flights.free_write_place(guest)))
            }
            (Mode::Write, _) => {
                let Some(place) = self.flights.write_place(guest, PLACE_WAIT).await else {
                    tracing::warn!(
                        function = func,
                        guest,
                        "no place for the write became free in time; it is refused"
                    );
                    return Err(KeelError::unavailable(UNAVAILABLE_KEY));
                };
                Some((Errand::Outside, Some(place)))
            }
            (Mode::Read, Mode::Write) if guest => None,
            (Mode::Read, Mode::Write) if inside => {
                Some((Errand::Inside, self.flights.free_reach_place()))
            }
            (Mode::Read, Mode::Write) => self
                .flights
                .free_reach_place()
                .map(|place| (Errand::Reach, Some(place))),
            (Mode::Read, Mode::Read) => None,
        })
    }

    fn spawn_after_commit(
        &self,
        function: &str,
        hooks: Vec<AfterCommitHook>,
        context: AfterContext,
    ) {
        let request_id = context.request_id().to_owned();
        let work = async move {
            for hook in hooks {
                if let Err(error) = hook(context.clone()).await {
                    tracing::error!(
                        request_id = context.request_id(),
                        error = %error,
                        "after_commit hook failed"
                    );
                }
            }
        };
        let spawned = self
            .flights
            .spawn(Errand::Hooks, function, &request_id, work);
        if spawned.is_none() {
            tracing::error!(
                function,
                request_id,
                "the dispatcher is closed; the after_commit hooks of the call are dropped"
            );
        }
    }

    fn resolve(&self, func: &str) -> Option<Target<'_>> {
        let function = self.registry.function(func)?;
        let prepared = self.prepared.get(func)?;
        Some(Target { function, prepared })
    }

    fn invoker(self: &Arc<Self>, after: Shared) -> Arc<dyn Invoker> {
        match self.registry.invoker() {
            Some(invoker) => invoker.clone(),
            None => Arc::new(LocalInvoker {
                inner: self.clone(),
                after,
            }),
        }
    }

    async fn execute(
        self: &Arc<Self>,
        target: &Target<'_>,
        principal: &Principal,
        request_id: &str,
        params: Value,
        key: Option<&str>,
        origin: Origin,
    ) -> Result<Executed, KeelError> {
        let def = target.function.def();
        let after = Arc::new(CallShared::of(
            def.name(),
            origin.handled.clone(),
            origin.signed_in.clone(),
            origin.nodes.clone(),
        ));
        if def.is_pipe() {
            return self
                .open_pipe(target, principal, request_id, params, origin, &after)
                .await;
        }
        let pool = CallBuilder::new(principal.clone(), request_id)
            .services(self.registry.services().clone())
            .invoker(self.invoker(after.clone()))
            .client(origin.client.clone())
            .signed_in(origin.signed_in.clone())
            .tz(origin.tz)
            .task(origin.task.clone())
            .nodes(after.nodes.clone())
            .read(self.db.clone());
        let group = group::detect(def, target.function.descriptor(), &params)?;
        match &group {
            Some(group) => self.admit_group(target, &pool, &params, group).await?,
            None => self.admit(target, &pool, &params, true).await?,
        }
        let batch_key = match &group {
            Some(_) => Some(group::IDS),
            None => def.key(),
        };
        let mut idempotency = None;
        if def.mode() == Mode::Write && principal.level != Level::Guest {
            match key {
                Some(key) => {
                    idempotency::admit(key)?;
                    let fingerprint = idempotency::fingerprint(
                        self.fingerprints.as_deref(),
                        principal.id,
                        key,
                        def.name(),
                        principal.level,
                        &params,
                    )?;
                    if let Some(record) =
                        idempotency::lookup(&self.db, principal.id, key, self.clock.now()).await?
                    {
                        return replay(record, def.name(), &fingerprint);
                    }
                    idempotency = Some(idempotency::Keyed {
                        key: key.to_owned(),
                        fingerprint,
                        ttl: self.idempotency_ttl().await?,
                    });
                }
                None if def.idempotency() == Idempotency::Required
                    && principal.via != Via::Internal =>
                {
                    return Err(KeelError::validation(idempotency::REQUIRED_KEY)
                        .param("function", def.name()));
                }
                None => {}
            }
        }
        let (params, extra) = split_extra(params, &target.prepared.patched);
        if let Some(task) = &origin.task
            && let Some(chunks) = task::chunks(def, batch_key, &params)
        {
            return self
                .chunked(
                    target,
                    &pool,
                    params,
                    chunks,
                    task.clone(),
                    origin.handled.clone(),
                )
                .await;
        }
        let body = async {
            let params = match &group {
                Some(group) => {
                    if origin.task.is_none() {
                        self.external_group(target, &pool, group, &after).await?;
                    }
                    params
                }
                None => {
                    let params = self.before(target.function, &pool, params).await?;
                    match origin.task {
                        Some(_) => params,
                        None => self.external(target, &pool, params, &extra).await?,
                    }
                }
            };
            if origin.task.is_none()
                && let Some(spawned) = self
                    .entrance(
                        target,
                        &pool,
                        &params,
                        batch_key,
                        &extra,
                        idempotency.as_ref(),
                    )
                    .await?
            {
                return Ok(Stage::Ended(Box::new(spawned)));
            }
            match def.mode() {
                Mode::Read => {
                    let performed = self.perform(target, &pool, params, &after).await?;
                    Ok(Stage::Ended(Box::new(Executed {
                        data: performed.data,
                        replay: false,
                        after: Vec::new(),
                        context: None,
                        session: pool.take_session_change(),
                        download: performed.download,
                        lines: performed.lines,
                        pipe: None,
                    })))
                }
                Mode::Write => {
                    let transaction = self.db.begin().await?;
                    if let Some(keyed) = &idempotency
                        && let Some(record) = idempotency::claim(
                            &transaction,
                            principal.id,
                            &keyed.key,
                            self.clock.now(),
                        )
                        .await?
                    {
                        transaction.rollback().await?;
                        return replay(record, def.name(), &keyed.fingerprint)
                            .map(|replayed| Stage::Ended(Box::new(replayed)));
                    }
                    let handle = CallBuilder::new(principal.clone(), request_id)
                        .services(self.registry.services().clone())
                        .invoker(self.invoker(after.clone()))
                        .client(origin.client)
                        .signed_in(origin.signed_in)
                        .tz(origin.tz)
                        .task(origin.task)
                        .nodes(after.nodes.clone())
                        .extra(extra)
                        .write(transaction);
                    let work = match group {
                        Some(group) => Work::Group(group),
                        None => Work::Single(params),
                    };
                    let performed = self.work(target, &handle, work, idempotency, &after).await;
                    Ok(Stage::Performed(handle, performed))
                }
            }
        };
        let stage = timed(def.limits().timeout, body).await?;
        match stage {
            Stage::Ended(executed) => Ok(*executed),
            Stage::Performed(handle, performed) => self.settle(handle, performed, &after).await,
        }
    }

    async fn idempotency_ttl(&self) -> Result<chrono::Duration, KeelError> {
        let setting = match &self.settings {
            Some(settings) => {
                settings
                    .resolve(
                        idempotency::HOURS_SETTING,
                        Id::ROOT_ACCOUNT,
                        &Db::from_connection(self.db.clone()),
                    )
                    .await?
            }
            None => None,
        };
        Ok(idempotency::ttl(setting))
    }

    async fn work(
        self: &Arc<Self>,
        target: &Target<'_>,
        handle: &CallHandle,
        work: Work,
        idempotency: Option<idempotency::Keyed>,
        after: &Shared,
    ) -> Result<Performed, KeelError> {
        let performed = match work {
            Work::Single(params) => self.perform(target, handle, params, after).await?,
            Work::Group(group) => self.perform_group(target, handle, group, after).await?,
        };
        if let Some(keyed) = idempotency {
            let mut stored = performed.data.clone();
            target.prepared.result.mask_once(&mut stored);
            if let idempotency::Recorded::Taken = idempotency::record(
                handle.db(),
                handle.principal().id,
                &keyed,
                target.function.name(),
                &stored,
                self.clock.now(),
            )
            .await?
            {
                return Err(KeelError::conflict(idempotency::RACE_KEY));
            }
        }
        Ok(performed)
    }

    async fn settle(
        &self,
        handle: CallHandle,
        performed: Result<Performed, KeelError>,
        after: &Shared,
    ) -> Result<Executed, KeelError> {
        let outcome = match performed {
            Ok(Performed {
                data,
                download,
                lines,
            }) => {
                let mut hooks = take(after);
                hooks.extend(handle.take_after_commit());
                after.joined(&handle);
                let context = handle
                    .after_context()
                    .with_db(Db::from_connection(self.db.clone()));
                let session = handle.take_session_change();
                let transaction = handle
                    .finish()
                    .map_err(|shared| {
                        KeelError::internal("keel.error.call_still_shared")
                            .param("holders", shared.holders)
                    })?
                    .ok_or_else(|| {
                        KeelError::internal("keel.error.write_call_without_transaction")
                    })?;
                transaction.commit().await?;
                after.committed();
                if let (Some(feed), Some(seq)) = (&self.outbox, after.written()) {
                    feed.publish(seq);
                }
                Ok(Executed {
                    data,
                    replay: false,
                    after: hooks,
                    context: Some(context),
                    session,
                    download,
                    lines,
                    pipe: None,
                })
            }
            Err(error) => {
                if let Ok(Some(transaction)) = handle.finish() {
                    transaction.rollback().await?;
                }
                Err(error)
            }
        };
        take(after);
        outcome
    }

    async fn admit(
        &self,
        target: &Target<'_>,
        handle: &CallHandle,
        params: &Value,
        entered: bool,
    ) -> Result<(), KeelError> {
        guards::internal(target.function.def(), handle.principal())?;
        self.admit_inside(target, handle, params, entered).await
    }

    async fn admit_inside(
        &self,
        target: &Target<'_>,
        handle: &CallHandle,
        params: &Value,
        entered: bool,
    ) -> Result<(), KeelError> {
        let function = target.function;
        let access = &function.descriptor().access;
        guards::level(access, handle.principal())?;
        guards::permission(&self.registry, access, handle.principal())?;
        let outside = entered && handle.task().is_none();
        if entered {
            guards::scope(function.def(), handle.principal())?;
            guards::one(function.def(), handle.principal(), params)?;
            if outside {
                guards::component(&self.registry, function.name(), handle.principal())?;
            }
            if !self.registry.guards().is_empty() {
                let probe = handle.call(params.clone());
                for guard in self.registry.guards() {
                    guard.hook.check(function.name(), &probe).await?;
                }
            }
        }
        validate::refuse_nul(params)?;
        guards::owned(handle.db(), handle.account_scope(), function.def(), params).await?;
        target
            .prepared
            .params
            .forbidden(handle.principal().level, params)?;
        if let Some(hidden) = self.hidden(handle.principal(), outside) {
            target.prepared.params.refuse(&hidden, params)?;
        }
        target.prepared.validator.validate(params)
    }

    fn hidden<'a>(
        &'a self,
        principal: &'a Principal,
        outside: bool,
    ) -> Option<impl Fn(&KeelAttrs) -> bool + 'a> {
        outside
            .then(|| guards::hidden(&self.registry, principal))
            .flatten()
    }

    async fn admit_group(
        &self,
        target: &Target<'_>,
        handle: &CallHandle,
        params: &Value,
        group: &group::Group,
    ) -> Result<(), KeelError> {
        let function = target.function;
        let def = function.def();
        let descriptor = function.descriptor();
        guards::internal(def, handle.principal())?;
        guards::level(&descriptor.access, handle.principal())?;
        guards::permission(&self.registry, &descriptor.access, handle.principal())?;
        guards::scope(def, handle.principal())?;
        guards::group(def, handle.principal())?;
        let outside = handle.task().is_none();
        if outside {
            guards::component(&self.registry, function.name(), handle.principal())?;
        }
        if !self.registry.guards().is_empty() {
            let probe = handle.call(params.clone());
            for guard in self.registry.guards() {
                guard.hook.check(function.name(), &probe).await?;
            }
        }
        validate::refuse_nul(params)?;
        let Some(key) = def.key() else {
            return Err(KeelError::internal(GROUP_READ_KEY).param("function", def.name()));
        };
        guards::owned(
            handle.db(),
            handle.account_scope(),
            def,
            &group::keyed(key, &group.ids),
        )
        .await?;
        let multi = descriptor
            .ui
            .as_ref()
            .map(|ui| ui.multi.as_slice())
            .unwrap_or_default();
        let hidden = self.hidden(handle.principal(), outside);
        group::check_mask(group, multi, |name| {
            let params = &target.prepared.params;
            params.visible(name, handle.principal().level)
                && hidden
                    .as_ref()
                    .is_none_or(|hidden| params.shows(name, hidden))
        })?;
        if let Some(validator) = &target.prepared.group {
            validator.validate_at(group::FIELDS, &Value::Object(group.fields.clone()))?;
        }
        Ok(())
    }

    async fn perform_group(
        self: &Arc<Self>,
        target: &Target<'_>,
        handle: &CallHandle,
        group: group::Group,
        after: &Shared,
    ) -> Result<Performed, KeelError> {
        let def = target.function.def();
        let rows = self.group_rows(target)?;
        let mut updated = 0;
        for id in &group.ids {
            let merged = self
                .group_row(target, &rows, handle, after, id, &group.fields)
                .await?;
            self.invoke_nested(
                handle.clone(),
                after.clone(),
                Entry::Ordinary,
                def.name(),
                merged,
            )
            .await?;
            updated += 1;
        }
        Ok(Performed {
            data: serde_json::to_value(GroupResult::new(updated))?,
            download: None,
            lines: None,
        })
    }

    fn group_rows(&self, target: &Target<'_>) -> Result<GroupRows, KeelError> {
        let def = target.function.def();
        let descriptor = target.function.descriptor();
        let (Some(key), Some(read)) = (
            def.key(),
            descriptor.ui.as_ref().and_then(|ui| ui.read.as_deref()),
        ) else {
            return Err(KeelError::internal(GROUP_READ_KEY).param("function", def.name()));
        };
        let read_key = self
            .registry
            .function(read)
            .and_then(|function| function.def().key())
            .unwrap_or(key)
            .to_owned();
        Ok(GroupRows {
            key: key.to_owned(),
            read: read.to_owned(),
            read_key,
            properties: group::properties(descriptor),
        })
    }

    async fn group_row(
        self: &Arc<Self>,
        target: &Target<'_>,
        rows: &GroupRows,
        handle: &CallHandle,
        after: &Shared,
        id: &Value,
        fields: &Map<String, Value>,
    ) -> Result<Value, KeelError> {
        let mut pick = Map::new();
        pick.insert(rows.read_key.clone(), id.clone());
        let current = self
            .invoke_nested(
                handle.clone(),
                after.clone(),
                Entry::Ordinary,
                &rows.read,
                Value::Object(pick),
            )
            .await?;
        Ok(group::merge(
            current,
            &rows.properties,
            &target.prepared.params,
            &rows.key,
            id,
            fields,
        ))
    }

    async fn external_group(
        self: &Arc<Self>,
        target: &Target<'_>,
        handle: &CallHandle,
        group: &group::Group,
        after: &Shared,
    ) -> Result<(), KeelError> {
        let function = target.function;
        if function.external.is_empty() {
            return Ok(());
        }
        let rows = self.group_rows(target)?;
        for id in &group.ids {
            let row = self
                .group_row(target, &rows, handle, after, id, &group.fields)
                .await?;
            for hook in &function.external {
                let verdict = (hook.hook)(handle.call(row.clone())).await?;
                if enriched(row.clone(), verdict, &hook.module, function.name())? != row {
                    return Err(KeelError::internal("keel.error.group_enriched")
                        .param("module", hook.module.as_str())
                        .param("function", function.name()));
                }
            }
        }
        Ok(())
    }

    async fn before(
        &self,
        function: &Function,
        handle: &CallHandle,
        mut params: Value,
    ) -> Result<Value, KeelError> {
        for hook in function.before() {
            let call = handle.call(params.clone());
            let verdict = tokio::time::timeout(self.hook_timeout, (hook.hook)(call))
                .await
                .map_err(|_| {
                    KeelError::unavailable("keel.error.hook_timeout")
                        .param("module", hook.module.as_str())
                        .param("function", function.name())
                })??;
            params = enriched(params, verdict, &hook.module, function.name())?;
        }
        Ok(params)
    }

    async fn external(
        &self,
        target: &Target<'_>,
        handle: &CallHandle,
        params: Value,
        extra: &Map<String, Value>,
    ) -> Result<Value, KeelError> {
        let (params, changed) = self.consult(target.function, handle, params).await?;
        if !changed {
            return Ok(params);
        }
        let (params, _) = split_extra(params, &target.prepared.patched);
        let mut checked = params.clone();
        if let Value::Object(object) = &mut checked {
            object.extend(extra.clone());
        }
        self.admit(target, handle, &checked, true).await?;
        Ok(params)
    }

    async fn consult(
        &self,
        function: &Function,
        handle: &CallHandle,
        mut params: Value,
    ) -> Result<(Value, bool), KeelError> {
        let mut changed = false;
        for hook in &function.external {
            let verdict = (hook.hook)(handle.call(params.clone())).await?;
            changed |= matches!(verdict, Before::Enrich(_));
            params = enriched(params, verdict, &hook.module, function.name())?;
        }
        Ok((params, changed))
    }

    async fn perform(
        &self,
        target: &Target<'_>,
        handle: &CallHandle,
        params: Value,
        shared: &Shared,
    ) -> Result<Performed, KeelError> {
        let function = target.function;
        let def = function.def();
        let write = def.mode() == Mode::Write;
        let keyed = write
            .then(|| def.key().and_then(|key| single_id(&params, key)))
            .flatten();
        if write {
            for hook in function.within() {
                (hook.hook)(handle.call(params.clone())).await?;
            }
        }
        let level = handle.principal().level;
        let visible = |key: &str| target.prepared.result.row_visible(key, level);
        if let Some(spec) = list::admitted(def, visible, &params)? {
            handle.set_list(spec);
        }
        handle.set_invoked(Invoked {
            function: def.name().to_owned(),
            params: params.clone(),
            class: def.class().to_owned(),
            sequence: def.sequence().clone(),
            resumable: def.is_resumable(),
        });
        shared.entered(def.name());
        let mut data = (def.handler())(handle.call(params)).await?;
        let download = handle.take_download();
        let lines = handle.take_lines();
        if write {
            for patched in function.patched() {
                let Some(value) = handle.extra().get(&patched.name).cloned() else {
                    continue;
                };
                let stored = Stored {
                    field: patched.name.clone(),
                    value,
                    row: data.clone(),
                };
                (patched.store)(handle.call(Value::Null), stored).await?;
            }
            let mut events = handle.take_events();
            if let Some(id) = keyed {
                let account = handle
                    .resolved_account()
                    .unwrap_or(handle.principal().account_id);
                let derived = EventSubject {
                    kind: subject_kind(function.name()).to_owned(),
                    id,
                    account_id: Some(account),
                };
                for event in &mut events {
                    event.subject.get_or_insert_with(|| derived.clone());
                }
            }
            if let Some(seq) = outbox::write(
                handle.db(),
                function.module(),
                handle.principal(),
                events,
                self.clock.now(),
            )
            .await?
            {
                shared.wrote(seq);
            }
        }
        self.project(target, handle.principal(), &mut data);
        Ok(Performed {
            data,
            download,
            lines,
        })
    }

    fn project(&self, target: &Target<'_>, principal: &Principal, data: &mut Value) {
        let level = principal.level;
        target.prepared.result.strip(level, data);
        target.prepared.result.mask(data);
        if let Some(spec) = target.function.def().list_spec() {
            let result = &target.prepared.result;
            list::totals(spec, |key| result.row_visible(key, level), data);
        }
        if target.function.def().kind() == Kind::List {
            let projection = Projection::new(&self.registry, principal);
            let descriptor = target.function.descriptor();
            list::notice(
                data,
                |screen| projection.callable(screen),
                |name| {
                    let Some(action) = list::without_rows(descriptor.ui.as_ref(), name) else {
                        tracing::warn!(
                            function = %descriptor.name,
                            action = name,
                            "a notice names an action the screen does not have or one that needs rows"
                        );
                        return false;
                    };
                    projection.offers(action)
                },
            );
        }
    }

    fn nested(self: &Arc<Self>, outer: &CallHandle, after: &Shared) -> CallBuilder {
        CallBuilder::new(outer.principal().clone(), outer.request_id())
            .scope(*outer.account_scope())
            .services(self.registry.services().clone())
            .client(outer.client().cloned())
            .signed_in(after.signed_in.clone())
            .tz(outer.tz())
            .task(outer.task().cloned())
            .nodes(outer.nodes())
            .invoker(Arc::new(LocalInvoker {
                inner: self.clone(),
                after: after.clone(),
            }))
    }

    async fn invoke_nested(
        self: &Arc<Self>,
        outer: CallHandle,
        after: Shared,
        entry: Entry,
        func: &str,
        params: Value,
    ) -> Result<Value, KeelError> {
        let Some(target) = self.resolve(func) else {
            return Err(
                KeelError::not_found("keel.error.function_not_found").param("function", func)
            );
        };
        if target.function.def().is_pipe() {
            return Err(pipe_route_error(target.function));
        }
        let mode = target.function.def().mode();
        if mode == Mode::Write && !outer.db().is_transaction() {
            return Err(
                KeelError::internal("keel.error.invoke_write_outside_transaction")
                    .param("function", func),
            );
        }
        match target.function.def().kind() {
            Kind::Download => return Err(download_route_error(target.function)),
            Kind::Stream => return Err(stream_route_error(target.function)),
            _ => {}
        }
        match entry {
            Entry::Ordinary => self.admit(&target, &outer, &params, false).await?,
            Entry::Internal => {
                guards::only_internal(target.function.def())?;
                guards::scope(target.function.def(), outer.principal())?;
                guards::one(target.function.def(), outer.principal(), &params)?;
                self.admit_inside(&target, &outer, &params, false).await?;
            }
        }
        let (params, extra) = split_extra(params, &target.prepared.patched);
        let pool = self.nested(&outer, &after).read(self.db.clone());
        let params = self.before(target.function, &pool, params).await?;
        let handle = self
            .nested(&outer, &after)
            .extra(extra)
            .with_db(mode, outer.db().clone());
        drop(outer);
        let performed = self.perform(&target, &handle, params, &after).await?;
        after
            .after
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .extend(handle.take_after_commit());
        after.joined(&handle);
        Ok(performed.data)
    }
}

async fn timed<T>(
    limit: Option<Duration>,
    body: impl Future<Output = Result<T, KeelError>>,
) -> Result<T, KeelError> {
    match limit {
        Some(limit) => tokio::time::timeout(limit, body)
            .await
            .map_err(|_| KeelError::unavailable("keel.error.timeout"))?,
        None => body.await,
    }
}

fn take(after: &Shared) -> Vec<AfterCommitHook> {
    std::mem::take(&mut *after.after.lock().unwrap_or_else(PoisonError::into_inner))
}

fn replay(
    record: idempotency::Record,
    func: &str,
    fingerprint: &idempotency::Fingerprint,
) -> Result<Executed, KeelError> {
    if record.func == func && fingerprint.matches(&record.request_hash) {
        Ok(Executed {
            data: record.response,
            replay: true,
            after: Vec::new(),
            context: None,
            session: None,
            download: None,
            lines: None,
            pipe: None,
        })
    } else {
        Err(KeelError::idempotency_mismatch(idempotency::MISMATCH_KEY))
    }
}

fn split_extra(params: Value, patched: &[String]) -> (Value, Map<String, Value>) {
    let mut extra = Map::new();
    if patched.is_empty() {
        return (params, extra);
    }
    let mut params = params;
    if let Value::Object(object) = &mut params {
        for name in patched {
            if let Some(value) = object.remove(name) {
                extra.insert(name.clone(), value);
            }
        }
    }
    (params, extra)
}

fn enriched(
    params: Value,
    verdict: Before,
    module: &str,
    function: &str,
) -> Result<Value, KeelError> {
    match verdict {
        Before::Proceed => Ok(params),
        Before::Enrich(enrichment) => enrich(params, enrichment).ok_or_else(|| {
            KeelError::internal("keel.error.enrich_not_object")
                .param("module", module)
                .param("function", function)
        }),
    }
}

fn enrich(params: Value, enrichment: Value) -> Option<Value> {
    match (params, enrichment) {
        (Value::Object(mut base), Value::Object(added)) => {
            base.extend(added);
            Some(Value::Object(base))
        }
        _ => None,
    }
}

impl Invoker for LocalInvoker {
    fn invoke(
        &self,
        call: CallHandle,
        func: &str,
        params: Value,
    ) -> BoxFuture<'static, Result<Value, KeelError>> {
        let inner = self.inner.clone();
        let after = self.after.clone();
        let func = func.to_owned();
        Box::pin(async move {
            inner
                .invoke_nested(call, after, Entry::Ordinary, &func, params)
                .await
        })
    }

    fn invoke_internal(
        &self,
        call: CallHandle,
        func: &'static str,
        params: Value,
    ) -> BoxFuture<'static, Result<Value, KeelError>> {
        let inner = self.inner.clone();
        let after = self.after.clone();
        Box::pin(async move {
            inner
                .invoke_nested(call, after, Entry::Internal, func, params)
                .await
        })
    }
}

impl fmt::Debug for Dispatcher {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Dispatcher")
            .field("functions", &self.inner.prepared.keys().collect::<Vec<_>>())
            .field("audit", &self.inner.audit.is_some())
            .field("hook_timeout", &self.inner.hook_timeout)
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn enrichment_merges_an_object_key_by_key_and_refuses_anything_else() {
        assert_eq!(
            enrich(json!({ "a": 1, "b": 2 }), json!({ "b": 3, "c": 4 })),
            Some(json!({ "a": 1, "b": 3, "c": 4 }))
        );
        assert_eq!(enrich(json!({ "a": 1 }), json!([1])), None);
        assert_eq!(enrich(json!({ "a": 1 }), json!("b")), None);
        assert_eq!(enrich(json!({ "a": 1 }), json!(null)), None);
        assert_eq!(enrich(json!(null), json!({ "a": 1 })), None);
    }

    #[test]
    fn patched_fields_move_from_the_parameters_into_extra() {
        let (params, extra) = split_extra(
            json!({ "title": "x", "acmeSync": true }),
            &["acmeSync".to_owned()],
        );
        assert_eq!(params, json!({ "title": "x" }));
        assert_eq!(extra.get("acmeSync"), Some(&json!(true)));
        let (params, extra) = split_extra(json!({ "title": "x" }), &[]);
        assert_eq!(params, json!({ "title": "x" }));
        assert!(extra.is_empty());
    }

    #[test]
    fn the_subject_is_the_key_parameter_as_text_and_absent_when_it_is_null_or_missing() {
        assert_eq!(
            subject_of(&json!({ "id": "01J" }), "id"),
            Some("01J".to_owned())
        );
        assert_eq!(
            subject_of(&json!({ "ids": ["a", "b"] }), "ids"),
            Some(r#"["a","b"]"#.to_owned())
        );
        assert_eq!(subject_of(&json!({ "id": null }), "id"), None);
        assert_eq!(subject_of(&json!({ "title": "x" }), "id"), None);
        assert_eq!(subject_of(&json!("bare"), "id"), None);
    }

    #[test]
    fn a_derived_subject_takes_a_single_id_and_the_function_name_without_its_verb() {
        let id: Id = "01J9Q3W6B1R8N5X2K4T7M0V9Z3".parse().unwrap();
        assert_eq!(single_id(&json!({ "id": id.to_string() }), "id"), Some(id));
        assert_eq!(single_id(&json!({ "ids": [id.to_string()] }), "ids"), None);
        assert_eq!(single_id(&json!({ "id": "nope" }), "id"), None);
        assert_eq!(single_id(&json!({ "id": null }), "id"), None);
        assert_eq!(single_id(&json!({ "title": "x" }), "id"), None);
        assert_eq!(subject_kind("note.edit"), "note");
        assert_eq!(subject_kind("dns.zone.create"), "dns.zone");
        assert_eq!(subject_kind("bare"), "bare");
    }

    #[test]
    fn a_replay_needs_the_same_function_and_the_same_body() {
        let key = crate::secret::Key::from_slice(&[1; 32]).unwrap();
        let fingerprints = idempotency::Fingerprints::new(&key);
        let of = |params: Value| {
            fingerprints.of(
                Id::ROOT_ACCOUNT,
                "order-1",
                "t.item.edit",
                Level::User,
                &params,
            )
        };
        let body = of(json!({ "title": "x" }));
        let other = of(json!({ "title": "y" }));
        let record = || idempotency::Record {
            func: "t.item.edit".into(),
            request_hash: body.recorded().to_owned(),
            response: json!({ "id": 1 }),
        };
        let executed = replay(record(), "t.item.edit", &body).unwrap();
        assert!(executed.replay);
        assert_eq!(executed.data, json!({ "id": 1 }));
        for (func, fingerprint) in [("t.item.edit", &other), ("t.item.delete", &body)] {
            let Err(error) = replay(record(), func, fingerprint) else {
                panic!("{func} must not replay");
            };
            assert_eq!(error.code(), ErrorCode::IdempotencyMismatch);
        }
    }
}
