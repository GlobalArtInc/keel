use std::fmt;
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use keel_types::{AgentAccount, AgentJob, JobState, without_value};
use schemars::{JsonSchema, Schema, schema_for};
use serde::Serialize;
use serde::de::{
    self, Deserialize, DeserializeOwned, DeserializeSeed, Deserializer, EnumAccess,
    IntoDeserializer, MapAccess, SeqAccess, VariantAccess, Visitor,
};
use serde_json::{Map, Value};

const ERROR_ARGS: &str = "host.error.args";
const ERROR_RESULT: &str = "host.error.io";
const ERROR_UNAVAILABLE: &str = "host.error.unavailable";
const KEY_LIMIT: usize = 256;
const ERROR_UNSUPPORTED: &str = "host.error.unsupported";
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(120);
const CONNECTED_FOR: Duration = Duration::from_secs(60);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum AgentCaller {
    Kernel,
    Link,
    Console,
    Agent,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct AgentContact {
    pub recorded_at: Option<DateTime<Utc>>,
    pub age: Option<Duration>,
    pub revoked_at: Option<DateTime<Utc>>,
    this_boot: bool,
}

impl AgentContact {
    pub fn new(
        recorded_at: Option<DateTime<Utc>>,
        age: Option<Duration>,
        revoked_at: Option<DateTime<Utc>>,
    ) -> Self {
        Self {
            recorded_at,
            age,
            revoked_at,
            this_boot: false,
        }
    }

    pub fn of_this_boot(mut self) -> Self {
        self.this_boot = true;
        self
    }

    pub fn is_of_this_boot(&self) -> bool {
        self.this_boot
    }

    pub fn connected(&self) -> bool {
        self.this_boot
            && self.revoked_at.is_none()
            && self.age.is_some_and(|age| age <= CONNECTED_FOR)
    }
}

pub trait AgentScope {
    fn product(&self) -> &str;

    fn policy(&self) -> &Value;

    fn resolve(&self, root: &str, name: &str) -> Result<PathBuf, AgentOpError>;

    fn caller_uid(&self) -> u32;

    fn system_root(&self) -> &Path {
        Path::new("/")
    }

    fn account(&self, name: &str) -> Result<AgentAccount, AgentOpError> {
        Err(AgentOpError::new(
            ERROR_UNSUPPORTED,
            format!("this agent does not tell who {name} is"),
        ))
    }

    fn has_account(&self, name: &str) -> Result<bool, AgentOpError> {
        Err(AgentOpError::new(
            ERROR_UNSUPPORTED,
            format!("this agent does not tell whether {name} is an account of the product"),
        ))
    }

    fn timeout(&self, _tool: &str) -> Duration {
        DEFAULT_TIMEOUT
    }

    fn caller(&self) -> AgentCaller {
        AgentCaller::Kernel
    }

    fn contact(&self) -> Option<AgentContact> {
        None
    }

    fn jobs(&self) -> &dyn AgentJobs {
        &NoJobs
    }

    fn authenticate(&self, _purpose: &str, _bytes: &[u8]) -> Result<[u8; 32], AgentOpError> {
        Err(keyless())
    }

    fn is_authentic(
        &self,
        _purpose: &str,
        _bytes: &[u8],
        _tag: &[u8],
    ) -> Result<bool, AgentOpError> {
        Err(keyless())
    }
}

pub trait AgentJobs {
    fn start(&self, job: &AgentJob) -> Result<JobState, AgentOpError>;

    fn state(&self, id: &str) -> Result<JobState, AgentOpError>;

    fn log(&self, id: &str, lines: usize) -> Result<String, AgentOpError>;

    fn cancel(&self, id: &str) -> Result<JobState, AgentOpError>;

    fn forget(&self, id: &str) -> Result<(), AgentOpError>;
}

struct NoJobs;

impl NoJobs {
    fn refused<T>() -> Result<T, AgentOpError> {
        Err(AgentOpError::new(
            ERROR_UNAVAILABLE,
            "this agent runs no jobs",
        ))
    }
}

impl AgentJobs for NoJobs {
    fn start(&self, _: &AgentJob) -> Result<JobState, AgentOpError> {
        Self::refused()
    }

    fn state(&self, _: &str) -> Result<JobState, AgentOpError> {
        Self::refused()
    }

    fn log(&self, _: &str, _: usize) -> Result<String, AgentOpError> {
        Self::refused()
    }

    fn cancel(&self, _: &str) -> Result<JobState, AgentOpError> {
        Self::refused()
    }

    fn forget(&self, _: &str) -> Result<(), AgentOpError> {
        Self::refused()
    }
}

fn keyless() -> AgentOpError {
    AgentOpError::new(ERROR_UNSUPPORTED, "this agent has no key to sign with")
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{key}: {detail}")]
pub struct AgentOpError {
    key: String,
    detail: String,
}

impl AgentOpError {
    pub fn new(key: &str, detail: impl Into<String>) -> Self {
        Self {
            key: key.to_owned(),
            detail: detail.into(),
        }
    }

    pub fn key(&self) -> &str {
        &self.key
    }

    pub fn detail(&self) -> &str {
        &self.detail
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentHome {
    root: String,
    name: String,
    beside: Vec<(String, String)>,
}

impl AgentHome {
    pub fn new(root: &str, name: &str) -> Self {
        Self {
            root: root.to_owned(),
            name: name.to_owned(),
            beside: Vec::new(),
        }
    }

    pub fn and(mut self, root: &str, name: &str) -> Self {
        self.beside.push((root.to_owned(), name.to_owned()));
        self
    }

    pub fn root(&self) -> &str {
        &self.root
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn beside(&self) -> &[(String, String)] {
        &self.beside
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AgentAccess {
    Read,
    Host,
    Object(String),
    Home(AgentHome),
}

pub struct AgentStream(UnixStream);

impl From<UnixStream> for AgentStream {
    fn from(stream: UnixStream) -> Self {
        Self(stream)
    }
}

impl From<OwnedFd> for AgentStream {
    fn from(descriptor: OwnedFd) -> Self {
        Self(UnixStream::from(descriptor))
    }
}

impl From<AgentStream> for OwnedFd {
    fn from(stream: AgentStream) -> Self {
        Self::from(stream.0)
    }
}

impl fmt::Debug for AgentStream {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AgentStream").finish_non_exhaustive()
    }
}

type Handler = dyn Fn(&dyn AgentScope, Value) -> Result<Value, AgentOpError> + Send + Sync;
type Opener =
    dyn Fn(&dyn AgentScope, Value) -> Result<(Value, AgentStream), AgentOpError> + Send + Sync;
type Accessor = dyn Fn(&Value) -> Result<AgentAccess, AgentOpError> + Send + Sync;

#[derive(Clone)]
enum Answering {
    Plain(Arc<Handler>),
    Stream(Arc<Opener>),
}

#[derive(Clone)]
pub struct AgentOp {
    name: String,
    class: Option<String>,
    args: Schema,
    result: Schema,
    access: Arc<Accessor>,
    limit: Option<Duration>,
    at_console: bool,
    handler: Answering,
}

impl AgentOp {
    pub fn new<A, R>(
        name: &str,
        handler: impl Fn(&dyn AgentScope, A) -> Result<R, AgentOpError> + Send + Sync + 'static,
    ) -> Self
    where
        A: DeserializeOwned + JsonSchema,
        R: Serialize + JsonSchema,
    {
        let erased =
            move |scope: &dyn AgentScope, args: Value| encoded(handler(scope, decoded(&args)?)?);
        Self::answering::<A, R>(name, AgentAccess::Host, Answering::Plain(Arc::new(erased)))
    }

    fn answering<A: JsonSchema, R: JsonSchema>(
        name: &str,
        access: AgentAccess,
        handler: Answering,
    ) -> Self {
        Self {
            name: name.to_owned(),
            class: None,
            args: schema_for!(A),
            result: schema_for!(R),
            access: Arc::new(move |_| Ok(access.clone())),
            limit: None,
            at_console: false,
            handler,
        }
    }

    pub fn read<A, R>(
        name: &str,
        handler: impl Fn(&dyn AgentScope, A) -> Result<R, AgentOpError> + Send + Sync + 'static,
    ) -> Self
    where
        A: DeserializeOwned + JsonSchema,
        R: Serialize + JsonSchema,
    {
        Self {
            access: Arc::new(|_| Ok(AgentAccess::Read)),
            ..Self::new(name, handler)
        }
    }

    pub fn on_object<A, R>(
        name: &str,
        key: impl Fn(&A) -> String + Send + Sync + 'static,
        handler: impl Fn(&dyn AgentScope, A) -> Result<R, AgentOpError> + Send + Sync + 'static,
    ) -> Self
    where
        A: DeserializeOwned + JsonSchema,
        R: Serialize + JsonSchema,
    {
        Self {
            access: Arc::new(move |args| object(key(&decoded(args)?))),
            ..Self::new(name, handler)
        }
    }

    pub fn in_home<A, R>(
        name: &str,
        home: impl Fn(&A) -> AgentHome + Send + Sync + 'static,
        handler: impl Fn(&dyn AgentScope, A) -> Result<R, AgentOpError> + Send + Sync + 'static,
    ) -> Self
    where
        A: DeserializeOwned + JsonSchema,
        R: Serialize + JsonSchema,
    {
        Self {
            access: Arc::new(move |args| Ok(AgentAccess::Home(home(&decoded(args)?)))),
            ..Self::new(name, handler)
        }
    }

    pub fn stream<A, R>(
        name: &str,
        handler: impl Fn(&dyn AgentScope, A) -> Result<(R, AgentStream), AgentOpError>
        + Send
        + Sync
        + 'static,
    ) -> Self
    where
        A: DeserializeOwned + JsonSchema,
        R: Serialize + JsonSchema,
    {
        let erased = move |scope: &dyn AgentScope, args: Value| {
            let (result, stream) = handler(scope, decoded(&args)?)?;
            Ok((encoded(result)?, stream))
        };
        Self::answering::<A, R>(name, AgentAccess::Read, Answering::Stream(Arc::new(erased)))
    }

    pub fn answers_within(mut self, limit: Duration) -> Self {
        self.limit = Some(limit);
        self
    }

    pub fn at_console(mut self) -> Self {
        self.at_console = true;
        self
    }

    pub fn policy(mut self, class: &str) -> Self {
        self.class = Some(class.to_owned());
        self
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn class(&self) -> &str {
        match &self.class {
            Some(class) => class,
            None => self
                .name
                .split_once('.')
                .map_or(self.name.as_str(), |(module, _)| module),
        }
    }

    pub fn args_schema(&self) -> &Schema {
        &self.args
    }

    pub fn result_schema(&self) -> &Schema {
        &self.result
    }

    pub fn access(&self, args: &Value) -> Result<AgentAccess, AgentOpError> {
        (self.access)(args)
    }

    pub fn answer_limit(&self) -> Option<Duration> {
        self.limit
    }

    pub fn is_stream(&self) -> bool {
        matches!(self.handler, Answering::Stream(_))
    }

    pub fn is_at_console(&self) -> bool {
        self.at_console
    }

    pub fn run(&self, scope: &dyn AgentScope, args: Value) -> Result<Value, AgentOpError> {
        match &self.handler {
            Answering::Plain(handler) => handler(scope, args),
            Answering::Stream(_) => Err(AgentOpError::new(
                ERROR_RESULT,
                format!("{} answers with a stream", self.name),
            )),
        }
    }

    pub fn open(
        &self,
        scope: &dyn AgentScope,
        args: Value,
    ) -> Result<(Value, AgentStream), AgentOpError> {
        match &self.handler {
            Answering::Stream(opener) => opener(scope, args),
            Answering::Plain(_) => Err(AgentOpError::new(
                ERROR_RESULT,
                format!("{} answers without a stream", self.name),
            )),
        }
    }
}

fn decoded<A: DeserializeOwned>(args: &Value) -> Result<A, AgentOpError> {
    A::deserialize(Strict(args))
        .map_err(|error| AgentOpError::new(ERROR_ARGS, without_value(&error)))
}

fn encoded<R: Serialize>(result: R) -> Result<Value, AgentOpError> {
    serde_json::to_value(result).map_err(|error| AgentOpError::new(ERROR_RESULT, error.to_string()))
}

fn object(key: String) -> Result<AgentAccess, AgentOpError> {
    if key.is_empty() || key.len() > KEY_LIMIT {
        return Err(AgentOpError::new(
            ERROR_ARGS,
            format!("the key of the object is between 1 and {KEY_LIMIT} bytes"),
        ));
    }
    Ok(AgentAccess::Object(key))
}

impl fmt::Debug for AgentOp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AgentOp")
            .field("name", &self.name)
            .field("class", &self.class())
            .finish_non_exhaustive()
    }
}

pub trait AgentConsole {
    fn call(&self, op: &str, args: Value) -> Result<Value, AgentOpError>;

    fn say(&self, line: &str);

    fn ask(&self, question: &str) -> Option<String>;
}

type Runner = dyn Fn(&dyn AgentConsole, &[String]) -> Result<(), AgentOpError> + Send + Sync;

#[derive(Clone)]
pub struct AgentCommand {
    product: String,
    name: String,
    about: String,
    run: Arc<Runner>,
}

impl AgentCommand {
    pub fn new(
        product: &str,
        name: &str,
        about: &str,
        run: impl Fn(&dyn AgentConsole, &[String]) -> Result<(), AgentOpError> + Send + Sync + 'static,
    ) -> Self {
        Self {
            product: product.to_owned(),
            name: name.to_owned(),
            about: about.to_owned(),
            run: Arc::new(run),
        }
    }

    pub fn product(&self) -> &str {
        &self.product
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn about(&self) -> &str {
        &self.about
    }

    pub fn run(&self, console: &dyn AgentConsole, args: &[String]) -> Result<(), AgentOpError> {
        (self.run)(console, args)
    }
}

impl fmt::Debug for AgentCommand {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AgentCommand")
            .field("product", &self.product)
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

pub trait AgentSelf {
    fn scope(&self) -> &dyn AgentScope;

    fn call(&self, op: &str, args: Value) -> Result<Value, AgentOpError>;

    fn uptime(&self) -> Duration;

    fn stopping(&self) -> bool;
}

type Work = dyn Fn(&dyn AgentSelf) + Send + Sync;

#[derive(Clone)]
pub struct AgentDuty {
    product: String,
    name: String,
    class: Option<String>,
    period: Duration,
    apart: bool,
    run: Arc<Work>,
}

impl AgentDuty {
    pub fn every(
        product: &str,
        name: &str,
        period: Duration,
        run: impl Fn(&dyn AgentSelf) + Send + Sync + 'static,
    ) -> Self {
        Self {
            product: product.to_owned(),
            name: name.to_owned(),
            class: None,
            period,
            apart: false,
            run: Arc::new(run),
        }
    }

    pub fn policy(mut self, class: &str) -> Self {
        self.class = Some(class.to_owned());
        self
    }

    pub fn product(&self) -> &str {
        &self.product
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn class(&self) -> &str {
        self.class.as_deref().unwrap_or(&self.product)
    }

    pub fn period(&self) -> Duration {
        self.period
    }

    pub fn apart(mut self) -> Self {
        self.apart = true;
        self
    }

    pub fn is_apart(&self) -> bool {
        self.apart
    }

    pub fn run(&self, agent: &dyn AgentSelf) {
        (self.run)(agent);
    }
}

impl fmt::Debug for AgentDuty {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AgentDuty")
            .field("product", &self.product)
            .field("name", &self.name)
            .field("period", &self.period)
            .field("apart", &self.apart)
            .finish_non_exhaustive()
    }
}

type Keeper = dyn Fn(&dyn AgentScope) -> Result<Vec<String>, AgentOpError> + Send + Sync;
type Bare = dyn Fn() -> Result<Vec<String>, AgentOpError> + Send + Sync;

#[derive(Clone)]
pub struct AgentHold {
    product: String,
    class: Option<String>,
    held: Arc<Keeper>,
    bare: Option<Arc<Bare>>,
}

impl AgentHold {
    pub fn new(
        product: &str,
        held: impl Fn(&dyn AgentScope) -> Result<Vec<String>, AgentOpError> + Send + Sync + 'static,
    ) -> Self {
        Self {
            product: product.to_owned(),
            class: None,
            held: Arc::new(held),
            bare: None,
        }
    }

    pub fn policy(mut self, class: &str) -> Self {
        self.class = Some(class.to_owned());
        self
    }

    pub fn product(&self) -> &str {
        &self.product
    }

    pub fn class(&self) -> &str {
        self.class.as_deref().unwrap_or(&self.product)
    }

    pub fn without_section(
        mut self,
        held: impl Fn() -> Result<Vec<String>, AgentOpError> + Send + Sync + 'static,
    ) -> Self {
        self.bare = Some(Arc::new(held));
        self
    }

    pub fn held(&self, scope: &dyn AgentScope) -> Result<Vec<String>, AgentOpError> {
        (self.held)(scope)
    }

    pub fn held_without_section(&self) -> Option<Arc<Bare>> {
        self.bare.clone()
    }
}

impl fmt::Debug for AgentHold {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AgentHold")
            .field("product", &self.product)
            .finish_non_exhaustive()
    }
}

type Leave = dyn Fn(&dyn AgentScope, &AgentAccount) -> Result<(), AgentOpError> + Send + Sync;
type BareLeave = dyn Fn(&AgentAccount) -> Result<(), AgentOpError> + Send + Sync;

#[derive(Clone)]
pub struct AgentLeaving {
    product: String,
    class: Option<String>,
    leave: Arc<Leave>,
    bare: Option<Arc<BareLeave>>,
}

impl AgentLeaving {
    pub fn new(
        product: &str,
        leave: impl Fn(&dyn AgentScope, &AgentAccount) -> Result<(), AgentOpError>
        + Send
        + Sync
        + 'static,
    ) -> Self {
        Self {
            product: product.to_owned(),
            class: None,
            leave: Arc::new(leave),
            bare: None,
        }
    }

    pub fn policy(mut self, class: &str) -> Self {
        self.class = Some(class.to_owned());
        self
    }

    pub fn product(&self) -> &str {
        &self.product
    }

    pub fn class(&self) -> &str {
        self.class.as_deref().unwrap_or(&self.product)
    }

    pub fn without_section(
        mut self,
        leave: impl Fn(&AgentAccount) -> Result<(), AgentOpError> + Send + Sync + 'static,
    ) -> Self {
        self.bare = Some(Arc::new(leave));
        self
    }

    pub fn leave(
        &self,
        scope: &dyn AgentScope,
        account: &AgentAccount,
    ) -> Result<(), AgentOpError> {
        (self.leave)(scope, account)
    }

    pub fn left_without_section(&self) -> Option<Arc<BareLeave>> {
        self.bare.clone()
    }
}

impl fmt::Debug for AgentLeaving {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AgentLeaving")
            .field("product", &self.product)
            .field("class", &self.class())
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum CheckStage {
    Bare,
    Ready,
    Start,
    Empty,
    Running,
}

#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, serde::Deserialize, JsonSchema,
)]
#[serde(rename_all = "lowercase")]
pub enum CheckStatus {
    Ok,
    Warn,
    Fail,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, serde::Deserialize, JsonSchema)]
#[non_exhaustive]
pub struct AgentCheck {
    pub id: String,
    pub status: CheckStatus,
    pub params: Map<String, Value>,
    pub detail: String,
}

impl AgentCheck {
    pub fn new(id: &str, status: CheckStatus, detail: impl Into<String>) -> Self {
        Self {
            id: id.to_owned(),
            status,
            params: Map::new(),
            detail: detail.into(),
        }
    }

    pub fn ok(id: &str, detail: impl Into<String>) -> Self {
        Self::new(id, CheckStatus::Ok, detail)
    }

    pub fn warn(id: &str, detail: impl Into<String>) -> Self {
        Self::new(id, CheckStatus::Warn, detail)
    }

    pub fn fail(id: &str, detail: impl Into<String>) -> Self {
        Self::new(id, CheckStatus::Fail, detail)
    }

    pub fn param(mut self, name: &str, value: impl Into<Value>) -> Self {
        self.params.insert(name.to_owned(), value.into());
        self
    }
}

#[derive(Clone, Copy)]
#[non_exhaustive]
pub struct CheckContext<'a> {
    stage: CheckStage,
    scope: Option<&'a dyn AgentScope>,
    began: Instant,
    limit: Duration,
}

impl<'a> CheckContext<'a> {
    pub fn new(stage: CheckStage, deadline: Duration) -> Self {
        Self {
            stage,
            scope: None,
            began: Instant::now(),
            limit: deadline,
        }
    }

    pub fn scoped(mut self, scope: &'a dyn AgentScope) -> Self {
        self.scope = Some(scope);
        self
    }

    pub fn stage(&self) -> CheckStage {
        self.stage
    }

    pub fn scope(&self) -> Option<&'a dyn AgentScope> {
        self.scope
    }

    pub fn deadline(&self) -> Duration {
        self.limit.saturating_sub(self.began.elapsed())
    }
}

impl fmt::Debug for CheckContext<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CheckContext")
            .field("stage", &self.stage)
            .finish_non_exhaustive()
    }
}

type Checker = dyn Fn(&CheckContext<'_>) -> Vec<AgentCheck> + Send + Sync;

#[derive(Clone)]
pub struct AgentChecks {
    product: String,
    class: Option<String>,
    run: Arc<Checker>,
}

impl AgentChecks {
    pub fn new(
        product: &str,
        run: impl Fn(&CheckContext<'_>) -> Vec<AgentCheck> + Send + Sync + 'static,
    ) -> Self {
        Self {
            product: product.to_owned(),
            class: None,
            run: Arc::new(run),
        }
    }

    pub fn policy(mut self, class: &str) -> Self {
        self.class = Some(class.to_owned());
        self
    }

    pub fn product(&self) -> &str {
        &self.product
    }

    pub fn class(&self) -> &str {
        self.class.as_deref().unwrap_or(&self.product)
    }

    pub fn run(&self, context: &CheckContext<'_>) -> Vec<AgentCheck> {
        (self.run)(context)
    }
}

impl fmt::Debug for AgentChecks {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AgentChecks")
            .field("product", &self.product)
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Debug)]
pub struct AgentTool {
    name: String,
    run: fn() -> ExitCode,
}

impl AgentTool {
    pub fn new(name: &str, run: fn() -> ExitCode) -> Self {
        Self {
            name: name.to_owned(),
            run,
        }
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn run(&self) -> ExitCode {
        (self.run)()
    }
}

#[derive(Clone, Copy)]
struct Strict<'a>(&'a Value);

struct Entries<'a> {
    iter: serde_json::map::Iter<'a>,
    pending: Option<&'a Value>,
}

struct Items<'a>(std::slice::Iter<'a, Value>);

struct Tagged<'a> {
    variant: &'a str,
    value: &'a Value,
}

macro_rules! delegate {
    ($($method:ident)*) => {
        $(
            fn $method<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
                self.0.$method(visitor)
            }
        )*
    };
}

impl<'de> Deserializer<'de> for Strict<'de> {
    type Error = serde_json::Error;

    delegate! {
        deserialize_any deserialize_bool deserialize_i8 deserialize_i16 deserialize_i32
        deserialize_i64 deserialize_i128 deserialize_u8 deserialize_u16 deserialize_u32
        deserialize_u64 deserialize_u128 deserialize_f32 deserialize_f64 deserialize_char
        deserialize_str deserialize_string deserialize_bytes deserialize_byte_buf
        deserialize_unit deserialize_map deserialize_identifier deserialize_ignored_any
    }

    fn deserialize_unit_struct<V: Visitor<'de>>(
        self,
        name: &'static str,
        visitor: V,
    ) -> Result<V::Value, Self::Error> {
        self.0.deserialize_unit_struct(name, visitor)
    }

    fn deserialize_option<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        match self.0 {
            Value::Null => visitor.visit_none(),
            inner => visitor.visit_some(Strict(inner)),
        }
    }

    fn deserialize_newtype_struct<V: Visitor<'de>>(
        self,
        _name: &'static str,
        visitor: V,
    ) -> Result<V::Value, Self::Error> {
        visitor.visit_newtype_struct(self)
    }

    fn deserialize_seq<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        let Value::Array(items) = self.0 else {
            return self.0.deserialize_seq(visitor);
        };
        let mut access = Items(items.iter());
        let value = visitor.visit_seq(&mut access)?;
        if access.0.as_slice().is_empty() {
            Ok(value)
        } else {
            Err(de::Error::invalid_length(
                items.len(),
                &"fewer elements in array",
            ))
        }
    }

    fn deserialize_tuple<V: Visitor<'de>>(
        self,
        _len: usize,
        visitor: V,
    ) -> Result<V::Value, Self::Error> {
        self.deserialize_seq(visitor)
    }

    fn deserialize_tuple_struct<V: Visitor<'de>>(
        self,
        _name: &'static str,
        _len: usize,
        visitor: V,
    ) -> Result<V::Value, Self::Error> {
        self.deserialize_seq(visitor)
    }

    fn deserialize_struct<V: Visitor<'de>>(
        self,
        name: &'static str,
        fields: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Self::Error> {
        let Value::Object(map) = self.0 else {
            return self.0.deserialize_struct(name, fields, visitor);
        };
        if let Some(unknown) = map.keys().find(|key| !fields.contains(&key.as_str())) {
            return Err(de::Error::unknown_field(unknown, fields));
        }
        let mut access = Entries {
            iter: map.iter(),
            pending: None,
        };
        let value = visitor.visit_map(&mut access)?;
        if access.iter.len() == 0 {
            Ok(value)
        } else {
            Err(de::Error::invalid_length(
                map.len(),
                &"fewer elements in map",
            ))
        }
    }

    fn deserialize_enum<V: Visitor<'de>>(
        self,
        name: &'static str,
        variants: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Self::Error> {
        if let Value::Object(map) = self.0 {
            let mut entries = map.iter();
            if let (Some((variant, value)), None) = (entries.next(), entries.next()) {
                return visitor.visit_enum(Tagged { variant, value });
            }
        }
        self.0.deserialize_enum(name, variants, visitor)
    }
}

impl<'de> MapAccess<'de> for Entries<'de> {
    type Error = serde_json::Error;

    fn next_key_seed<K: DeserializeSeed<'de>>(
        &mut self,
        seed: K,
    ) -> Result<Option<K::Value>, Self::Error> {
        let Some((key, value)) = self.iter.next() else {
            return Ok(None);
        };
        self.pending = Some(value);
        let key =
            <&str as IntoDeserializer<'de, serde_json::Error>>::into_deserializer(key.as_str());
        seed.deserialize(key).map(Some)
    }

    fn next_value_seed<V: DeserializeSeed<'de>>(
        &mut self,
        seed: V,
    ) -> Result<V::Value, Self::Error> {
        match self.pending.take() {
            Some(value) => seed.deserialize(Strict(value)),
            None => Err(de::Error::custom("a value was asked for before its key")),
        }
    }

    fn size_hint(&self) -> Option<usize> {
        Some(self.iter.len())
    }
}

impl<'de> SeqAccess<'de> for Items<'de> {
    type Error = serde_json::Error;

    fn next_element_seed<T: DeserializeSeed<'de>>(
        &mut self,
        seed: T,
    ) -> Result<Option<T::Value>, Self::Error> {
        self.0
            .next()
            .map(|item| seed.deserialize(Strict(item)))
            .transpose()
    }

    fn size_hint(&self) -> Option<usize> {
        Some(self.0.len())
    }
}

impl<'de> EnumAccess<'de> for Tagged<'de> {
    type Error = serde_json::Error;
    type Variant = Strict<'de>;

    fn variant_seed<V: DeserializeSeed<'de>>(
        self,
        seed: V,
    ) -> Result<(V::Value, Self::Variant), Self::Error> {
        let name =
            <&str as IntoDeserializer<'de, serde_json::Error>>::into_deserializer(self.variant);
        Ok((seed.deserialize(name)?, Strict(self.value)))
    }
}

impl<'de> VariantAccess<'de> for Strict<'de> {
    type Error = serde_json::Error;

    fn unit_variant(self) -> Result<(), Self::Error> {
        <()>::deserialize(self.0)
    }

    fn newtype_variant_seed<T: DeserializeSeed<'de>>(
        self,
        seed: T,
    ) -> Result<T::Value, Self::Error> {
        seed.deserialize(self)
    }

    fn tuple_variant<V: Visitor<'de>>(
        self,
        _len: usize,
        visitor: V,
    ) -> Result<V::Value, Self::Error> {
        self.deserialize_seq(visitor)
    }

    fn struct_variant<V: Visitor<'de>>(
        self,
        fields: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Self::Error> {
        self.deserialize_struct("", fields, visitor)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfigTemplate {
    id: String,
    text: String,
    check: Option<String>,
}

impl ConfigTemplate {
    pub fn new(id: &str, text: &str) -> Self {
        Self {
            id: id.to_owned(),
            text: text.to_owned(),
            check: None,
        }
    }

    pub fn validate(mut self, check: &str) -> Self {
        self.check = Some(check.to_owned());
        self
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn check(&self) -> Option<&str> {
        self.check.as_deref()
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::sync::{Mutex, mpsc};

    use serde::Deserialize;
    use serde_json::json;

    use super::*;

    struct Scope(Value);

    impl AgentScope for Scope {
        fn product(&self) -> &str {
            "demo"
        }

        fn policy(&self) -> &Value {
            &self.0
        }

        fn resolve(&self, root: &str, name: &str) -> Result<PathBuf, AgentOpError> {
            Ok(PathBuf::from(format!("/{root}/{name}")))
        }

        fn caller_uid(&self) -> u32 {
            990
        }
    }

    #[test]
    fn a_scope_that_offers_no_jobs_answers_unavailable() {
        let scope = Scope(json!({}));
        let limits = keel_types::JobLimits::new(1 << 30, Duration::from_secs(60));
        let jobs = scope.jobs();
        for refused in [
            jobs.start(&AgentJob::new("a", "/bin/true", limits))
                .map(drop),
            jobs.state("a").map(drop),
            jobs.log("a", 10).map(drop),
            jobs.cancel("a").map(drop),
            jobs.forget("a"),
        ] {
            assert_eq!(refused.unwrap_err().key(), "host.error.unavailable");
        }
    }

    #[test]
    fn a_scope_is_the_panels_own_and_knows_no_link_unless_it_says_otherwise() {
        let scope = Scope(json!({}));
        assert_eq!(scope.caller(), AgentCaller::Kernel);
        assert_eq!(scope.contact(), None);
        let unknown = scope.account("alice").unwrap_err();
        assert_eq!(unknown.key(), "host.error.unsupported");
        assert!(scope.has_account("alice").is_err());
    }

    #[test]
    fn a_node_is_connected_by_a_record_of_this_boot_a_minute_old_at_most_and_not_revoked() {
        let at = Some(DateTime::from_timestamp(1_800_000_000, 0).unwrap());
        let seconds = |age: u64| Some(Duration::from_secs(age));
        for (contact, connected) in [
            (
                AgentContact::new(at, seconds(60), None).of_this_boot(),
                true,
            ),
            (
                AgentContact::new(at, seconds(61), None).of_this_boot(),
                false,
            ),
            (AgentContact::new(at, seconds(1), None), false),
            (AgentContact::new(at, seconds(1), at).of_this_boot(), false),
            (AgentContact::new(at, None, None).of_this_boot(), false),
            (AgentContact::default(), false),
        ] {
            assert_eq!(contact.connected(), connected, "{contact:?}");
        }
        assert!(!AgentContact::new(at, seconds(1), None).is_of_this_boot());
        assert!(
            AgentContact::new(at, seconds(61), at)
                .of_this_boot()
                .is_of_this_boot()
        );
    }

    struct Terminal(Mutex<Vec<String>>);

    impl AgentConsole for Terminal {
        fn call(&self, op: &str, args: Value) -> Result<Value, AgentOpError> {
            Ok(json!({ "op": op, "args": args }))
        }

        fn say(&self, line: &str) {
            self.0.lock().unwrap().push(line.to_owned());
        }

        fn ask(&self, _: &str) -> Option<String> {
            None
        }
    }

    #[test]
    fn a_command_of_the_console_carries_its_names_and_runs_with_the_arguments_it_is_given() {
        let purge = AgentCommand::new("vm", "trash", "List or empty the trash", |console, args| {
            match console.ask("really?") {
                Some(_) => Err(AgentOpError::new("vm.error.asked", "")),
                None => {
                    let answer = console.call("vm.trash.purge", json!(args))?;
                    console.say(&format!("{} {}", answer["op"], answer["args"]));
                    Ok(())
                }
            }
        });
        assert_eq!(
            (purge.product(), purge.name(), purge.about()),
            ("vm", "trash", "List or empty the trash")
        );
        let terminal = Terminal(Mutex::default());
        purge.run(&terminal, &["purge".to_owned()]).unwrap();
        assert_eq!(
            *terminal.0.lock().unwrap(),
            [r#""vm.trash.purge" ["purge"]"#]
        );
        assert!(format!("{purge:?}").contains("trash"), "{purge:?}");
    }

    struct Itself(Scope);

    impl AgentSelf for Itself {
        fn scope(&self) -> &dyn AgentScope {
            &self.0
        }

        fn call(&self, op: &str, args: Value) -> Result<Value, AgentOpError> {
            Err(AgentOpError::new(op, args.to_string()))
        }

        fn uptime(&self) -> Duration {
            Duration::from_secs(1)
        }

        fn stopping(&self) -> bool {
            true
        }
    }

    #[test]
    fn a_duty_a_hold_a_leaving_and_a_tool_take_the_class_of_their_product_unless_another_is_named()
    {
        let (told, heard) = mpsc::channel();
        let hour = Duration::from_secs(3600);
        let duty = AgentDuty::every("vm", "vm.tend", hour, move |agent| {
            let failure = agent.call("vm.machine.start", json!(7)).unwrap_err();
            let _ = told.send((failure, agent.scope().policy().clone(), agent.stopping()));
        });
        assert_eq!(
            (duty.product(), duty.name(), duty.class(), duty.period()),
            ("vm", "vm.tend", "vm", hour)
        );
        duty.run(&Itself(Scope(json!({ "root": "a" }))));
        let failure = AgentOpError::new("vm.machine.start", "7");
        assert_eq!(heard.recv(), Ok((failure, json!({ "root": "a" }), true)));
        assert!(!duty.is_apart());
        let duty = duty.policy("host").apart();
        assert_eq!((duty.class(), duty.is_apart()), ("host", true));
        let hold = AgentHold::new("vm", |scope| Ok(vec![scope.policy()["root"].to_string()]));
        assert_eq!((hold.product(), hold.class()), ("vm", "vm"));
        let held = hold.held(&Scope(json!({ "root": "a" })));
        assert_eq!(held, Ok(vec![r#""a""#.to_owned()]));
        assert_eq!(hold.policy("host").class(), "host");
        let leaving = AgentLeaving::new("vm", |scope, account| {
            let root = scope.policy()["root"].to_string();
            Err(AgentOpError::new(account.name(), root))
        });
        assert_eq!((leaving.product(), leaving.class()), ("vm", "vm"));
        let alice = AgentAccount::new("alice", 7, "/home/alice");
        let failure = leaving.leave(&Scope(json!({ "root": "a" })), &alice);
        assert_eq!(failure, Err(AgentOpError::new("alice", r#""a""#)));
        assert!(leaving.left_without_section().is_none());
        assert_eq!(leaving.policy("host").class(), "host");
        let tool = AgentTool::new("vm.carry", || ExitCode::from(7));
        assert_eq!((tool.name(), tool.run()), ("vm.carry", ExitCode::from(7)));
    }

    #[test]
    fn the_checks_of_a_product_hear_the_stage_and_have_a_scope_only_where_there_is_a_policy() {
        let checks = AgentChecks::new("vm", |context| {
            let policy = context
                .scope()
                .map_or(Value::Null, |scope| scope.policy().clone());
            vec![AgentCheck::warn("kvm", format!("{:?}", context.stage())).param("policy", policy)]
        });
        assert_eq!((checks.product(), checks.class()), ("vm", "vm"));
        let scope = Scope(json!({ "root": "a" }));
        let limit = Duration::from_secs(60);
        let answered = checks.run(&CheckContext::new(CheckStage::Running, limit).scoped(&scope));
        let told = serde_json::to_value(&answered).unwrap();
        assert_eq!(
            told,
            json!([{
                "id": "kvm",
                "status": "warn",
                "params": { "policy": { "root": "a" } },
                "detail": "Running",
            }])
        );
        assert_eq!(
            serde_json::from_value::<Vec<AgentCheck>>(told).unwrap(),
            answered
        );
        let bare = checks.run(&CheckContext::new(CheckStage::Bare, limit));
        assert_eq!(bare[0].params["policy"], Value::Null);
        assert_eq!(checks.policy("host").class(), "host");
    }

    #[test]
    fn the_deadline_of_a_check_is_what_is_left_of_it() {
        let limit = Duration::from_secs(60);
        let context = CheckContext::new(CheckStage::Start, limit);
        std::thread::sleep(Duration::from_millis(5));
        assert!(context.deadline() < limit);
        let over = CheckContext::new(CheckStage::Start, Duration::ZERO);
        assert_eq!(over.deadline(), Duration::ZERO);
    }

    #[test]
    fn an_operation_may_answer_with_the_checks_of_a_server() {
        let schema = schema_for!(Vec<AgentCheck>);
        let check = &schema.as_value()["$defs"]["AgentCheck"];
        assert_eq!(
            check["required"],
            json!(["id", "status", "params", "detail"])
        );
    }

    #[derive(Deserialize, JsonSchema)]
    #[serde(deny_unknown_fields)]
    struct Args {
        name: String,
    }

    #[derive(Serialize, JsonSchema)]
    struct Answer {
        path: String,
        product: String,
        greeting: String,
        owner: u32,
    }

    fn answer(scope: &dyn AgentScope, args: Args) -> Result<Answer, AgentOpError> {
        let greeting = scope
            .policy()
            .get("greeting")
            .and_then(Value::as_str)
            .ok_or_else(|| AgentOpError::new("host.error.policy", "no greeting"))?;
        Ok(Answer {
            path: scope.resolve("zones", &args.name)?.display().to_string(),
            product: scope.product().to_owned(),
            greeting: greeting.to_owned(),
            owner: scope.caller_uid(),
        })
    }

    #[test]
    fn an_agent_op_decodes_its_arguments_runs_its_handler_and_encodes_its_result() {
        let op = AgentOp::new::<Args, Answer>("vm.libvirt.create", answer).policy("vm");
        assert_eq!(op.name(), "vm.libvirt.create");
        assert_eq!(op.class(), "vm");
        let scope = Scope(json!({ "greeting": "hello" }));
        assert_eq!(
            op.run(&scope, json!({ "name": "a" })).unwrap(),
            json!({ "path": "/zones/a", "product": "demo", "greeting": "hello", "owner": 990 })
        );
        let refused = op
            .run(&scope, json!({ "name": "a", "path": "/etc" }))
            .unwrap_err();
        assert_eq!(refused.key(), "host.error.args");
        assert!(refused.detail().contains("path"), "{refused}");
        let failed = op
            .run(&Scope(json!({})), json!({ "name": "a" }))
            .unwrap_err();
        assert_eq!(
            failed,
            AgentOpError::new("host.error.policy", "no greeting")
        );
        assert!(format!("{op:?}").contains("vm.libvirt.create"));
    }

    #[test]
    fn a_scope_without_a_key_neither_signs_nor_answers_for_a_tag() {
        let scope = Scope(json!({}));
        let signed = scope.authenticate("note v1", b"a").unwrap_err();
        assert_eq!(signed.key(), "host.error.unsupported");
        let checked = scope.is_authentic("note v1", b"a", &[0; 32]).unwrap_err();
        assert_eq!(checked.key(), "host.error.unsupported");
    }

    #[test]
    fn an_agent_op_takes_the_host_alone_unless_it_names_the_home_it_works_in() {
        let host = AgentOp::new::<Args, Answer>("vm.libvirt.create", answer);
        assert_eq!(host.access(&json!({ "name": "a" })), Ok(AgentAccess::Host));

        let home = |args: &Args| AgentHome::new("homes", &args.name).and("mail", "m1");
        let limit = Duration::from_secs(5);
        let op = AgentOp::in_home::<Args, Answer>("vm.libvirt.copy", home, answer)
            .answers_within(limit)
            .at_console();
        assert_eq!(op.answer_limit(), Some(limit));
        assert!(op.is_at_console());
        let AgentAccess::Home(named) = op.access(&json!({ "name": "a" })).unwrap() else {
            panic!("the operation names no home");
        };
        assert_eq!((named.root(), named.name()), ("homes", "a"));
        assert_eq!(named.beside(), [("mail".to_owned(), "m1".to_owned())]);
        let refused = op
            .access(&json!({ "name": "a", "path": "/etc" }))
            .unwrap_err();
        assert_eq!(refused.key(), "host.error.args");
        let scope = Scope(json!({ "greeting": "hello" }));
        let answered = op.run(&scope, json!({ "name": "a" })).unwrap();
        assert_eq!(answered["path"], "/zones/a");
    }

    #[derive(Deserialize, JsonSchema)]
    struct Machine {
        #[serde(alias = "machine")]
        id: u32,
    }

    fn start(_: &dyn AgentScope, args: Machine) -> Result<u32, AgentOpError> {
        Ok(args.id)
    }

    #[test]
    fn an_agent_op_changes_the_host_reads_or_changes_the_object_its_decoded_arguments_name() {
        let limit = Duration::from_secs(5);
        let host = AgentOp::new::<Machine, u32>("vm.host.tune", start);
        assert_eq!(host.access(&json!({ "id": 7 })), Ok(AgentAccess::Host));
        assert_eq!(host.answer_limit(), None);
        let read = AgentOp::read::<Machine, u32>("vm.machine.get", start).answers_within(limit);
        assert_eq!(read.access(&json!({ "id": 7 })), Ok(AgentAccess::Read));
        assert_eq!(read.answer_limit(), Some(limit));
        assert!(!read.is_at_console());
        assert!(read.at_console().is_at_console());
        let key = |args: &Machine| args.id.to_string();
        let object = AgentOp::on_object::<Machine, u32>("vm.machine.start", key, start);
        let scope = Scope(json!({}));
        for spelling in [r#"{"id":7}"#, r#"{ "\u0069d": 7 }"#, r#"{"machine":7}"#] {
            let args: Value = serde_json::from_str(spelling).unwrap();
            let access = object.access(&args);
            assert_eq!(
                access,
                Ok(AgentAccess::Object("7".to_owned())),
                "{spelling}"
            );
            assert_eq!(object.run(&scope, args), Ok(json!(7)), "{spelling}");
        }
        for refused in [json!({}), json!({ "id": "7" }), json!({ "id": 7, "x": 1 })] {
            let error = object.access(&refused).unwrap_err();
            assert_eq!(error.key(), "host.error.args", "{refused}");
            assert_eq!(object.run(&scope, refused).unwrap_err(), error);
        }
        let sized = AgentOp::on_object::<Machine, u32>(
            "vm.machine.stop",
            |args| "k".repeat(args.id as usize),
            start,
        );
        assert!(sized.access(&json!({ "id": 256 })).is_ok());
        for bytes in [0, 257] {
            let error = sized.access(&json!({ "id": bytes })).unwrap_err();
            assert_eq!(error.key(), "host.error.args", "{bytes}");
        }
    }

    #[test]
    fn a_stream_operation_reads_and_opens_a_working_stream_beside_its_result() {
        let (hand, handed) = mpsc::channel();
        let console = AgentOp::stream::<Machine, u32>("vm.machine.console", move |_, args| {
            let (kernel, product) = UnixStream::pair()
                .map_err(|error| AgentOpError::new("host.error.io", error.to_string()))?;
            hand.send(product)
                .map_err(|error| AgentOpError::new("host.error.io", error.to_string()))?;
            Ok((args.id, AgentStream::from(OwnedFd::from(kernel))))
        });
        let scope = Scope(json!({}));
        assert!(console.is_stream());
        assert_eq!(console.access(&json!({ "id": 7 })), Ok(AgentAccess::Read));
        let (data, stream) = console.open(&scope, json!({ "id": 7 })).unwrap();
        assert_eq!(data, json!(7));
        assert_eq!(format!("{stream:?}"), "AgentStream { .. }");
        let mut kernel = UnixStream::from(OwnedFd::from(stream));
        kernel.write_all(b"ping").unwrap();
        drop(kernel);
        let mut read = String::new();
        let mut product = handed.recv().unwrap();
        product.read_to_string(&mut read).unwrap();
        assert_eq!(read, "ping");
        let refused = console
            .open(&scope, json!({ "id": 7, "x": 1 }))
            .unwrap_err();
        assert_eq!(refused.key(), "host.error.args");
        assert_eq!(
            console.run(&scope, json!({ "id": 7 })),
            Err(AgentOpError::new(
                "host.error.io",
                "vm.machine.console answers with a stream"
            ))
        );
        let plain = AgentOp::new::<Machine, u32>("vm.machine.start", start);
        assert!(!plain.is_stream());
        assert_eq!(
            plain.open(&scope, json!({ "id": 7 })).unwrap_err(),
            AgentOpError::new("host.error.io", "vm.machine.start answers without a stream")
        );
    }

    #[derive(Deserialize, JsonSchema)]
    struct Pin {
        line: u32,
    }

    #[derive(Deserialize, JsonSchema)]
    enum Mark {
        Line { at: u32 },
        Note(Pin),
        Off,
    }

    #[derive(Deserialize, JsonSchema)]
    struct Loose {
        name: String,
        #[serde(alias = "former")]
        current: Option<Pin>,
        pins: Vec<Pin>,
        mark: Option<Mark>,
    }

    fn weight(mark: &Mark) -> u32 {
        match mark {
            Mark::Line { at } => *at,
            Mark::Note(pin) => pin.line,
            Mark::Off => 0,
        }
    }

    fn count(_: &dyn AgentScope, args: Loose) -> Result<String, AgentOpError> {
        let total = args.pins.iter().map(|pin| pin.line).sum::<u32>()
            + args.current.map_or(0, |pin| pin.line)
            + args.mark.as_ref().map_or(0, weight);
        Ok(format!("{}:{total}", args.name))
    }

    #[test]
    fn an_agent_op_refuses_an_unknown_field_at_any_depth_of_a_type_that_ignores_them() {
        let op = AgentOp::new::<Loose, String>("vm.libvirt.count", count);
        let scope = Scope(json!({}));
        for accepted in [
            json!({ "name": "a", "pins": [{ "line": 1 }], "mark": { "Line": { "at": 3 } } }),
            json!({ "name": "a", "former": { "line": 1 }, "pins": [], "mark": "Off" }),
            json!({ "name": "a", "pins": [], "mark": { "Note": { "line": 2 } } }),
        ] {
            assert!(op.run(&scope, accepted.clone()).is_ok(), "{accepted}");
        }
        for (refused, field) in [
            (json!({ "name": "a", "pins": [], "extra": 1 }), "extra"),
            (json!({ "name": "a", "pins": [{ "line": 1, "x": 2 }] }), "x"),
            (
                json!({ "name": "a", "current": { "line": 1, "y": 2 }, "pins": [] }),
                "y",
            ),
            (
                json!({ "name": "a", "pins": [], "mark": { "Line": { "at": 1, "z": 2 } } }),
                "z",
            ),
            (
                json!({ "name": "a", "pins": [], "mark": { "Note": { "line": 1, "w": 2 } } }),
                "w",
            ),
        ] {
            let error = op.run(&scope, refused.clone()).unwrap_err();
            assert_eq!(error.key(), "host.error.args", "{refused}");
            assert!(
                error.detail().contains(&format!("unknown field `{field}`")),
                "{refused}: {error}"
            );
        }
        let error = op
            .run(&scope, json!({ "name": 5, "pins": [] }))
            .unwrap_err();
        assert_eq!(error.detail(), "invalid type, expected a string");
    }

    #[test]
    fn an_agent_op_without_a_policy_runs_under_the_class_of_its_module() {
        let op = AgentOp::new::<Args, Answer>("vm.libvirt.create", answer);
        assert_eq!(op.class(), "vm");
        let schema = serde_json::to_value(op.args_schema()).unwrap();
        assert_eq!(schema["required"], json!(["name"]));
        let schema = serde_json::to_value(op.result_schema()).unwrap();
        assert!(schema["properties"].get("greeting").is_some(), "{schema}");
    }

    #[test]
    fn a_config_template_carries_its_id_text_and_named_check() {
        let template = ConfigTemplate::new("bind/zone.j2", "{{ origin }}\n");
        assert_eq!(template.check(), None);
        let template = template.validate("named.check");
        assert_eq!(template.id(), "bind/zone.j2");
        assert_eq!(template.text(), "{{ origin }}\n");
        assert_eq!(template.check(), Some("named.check"));
    }
}
