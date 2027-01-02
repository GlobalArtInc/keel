use std::fmt;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::{Arc, Mutex, PoisonError};

use axum::Router;
use chrono::{DateTime, Utc};
use keel_kernel::dispatcher::{CallerHandle, LiveBus, SchemaError};
use keel_kernel::http::TLS_SHUTDOWN_GRACE;
use keel_kernel::instance::InstanceKey;
use keel_kernel::loader::BootError;
use keel_kernel::secret::{Key, KeyError};
use keel_kernel::{
    CallOptions, Composition, Dispatcher, Http, HttpOptions, Kernel, Readiness, Registry, Reply,
    Storage,
};
use keel_sdk::system::Frame;
use keel_sdk::{ModuleDef, ProductManifest};
use keel_types::{AssistantRight, AssistantScope, Id, Level, Principal, Scope, Via};
use sea_orm::{ConnectionTrait, DatabaseConnection, DbBackend, Statement};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::sync::{OnceCell, Semaphore, broadcast};

use crate::agent::{self, InProcessAgent, Prepared};
use crate::auth;
use crate::clock::FixedClock;
use crate::database::{DatabaseError, DatabaseHandle, TestDatabase};
use crate::fixtures::{Fixtures, SeedError, Who, recover, seed};
use crate::http::{HttpError, TestHttp, with_test_principal};
use crate::nodes::{BOOTING, FakeNodes, LINKS, MODULE as NODES};
use crate::snapshots;

pub const BOOTS_AT_ONCE: usize = 4;

const GROWN: &str = "WITH RECURSIVE grown (request_id) AS ( \
    SELECT $1::text \
    UNION \
    SELECT 'task-' || lower(job.id) FROM task_job job JOIN grown ON job.request_id = grown.request_id \
)";
const AUDITED: &str =
    "SELECT function FROM audit_call WHERE request_id IN (SELECT request_id FROM grown)";
const UNFINISHED: &str = "SELECT function FROM task_job \
    WHERE request_id IN (SELECT request_id FROM grown) AND state IN ('queued', 'running')";
const UNMARKED: &str = "SELECT 'task ' || function AS line FROM task_job \
    WHERE request_id IN (SELECT request_id FROM grown) \
    AND principal_json -> 'assistant' -> 'token' IS NULL \
    UNION ALL \
    SELECT 'call ' || function FROM audit_call \
    WHERE request_id IN (SELECT request_id FROM grown) AND via NOT LIKE 'assistant:%' \
    ORDER BY line";

static BOOTS: Semaphore = Semaphore::const_new(BOOTS_AT_ONCE);
static NOBODY: OnceCell<Dispatcher> = OnceCell::const_new();

#[derive(Default)]
pub struct Builder {
    modules: Vec<&'static ModuleDef>,
    products: Vec<&'static ProductManifest>,
    clock: Option<DateTime<Utc>>,
    sections: Vec<(String, Value)>,
    data_dir: Option<PathBuf>,
    database: Option<AttachedDatabase>,
    key: Option<Key>,
    agent: Option<String>,
    nodes: Option<FakeNodes>,
    instance: Option<Id>,
    enabled: Option<Vec<String>>,
    trusted_proxies: Vec<String>,
    certificate_names: Vec<String>,
}

pub enum AttachedDatabase {
    Owned(TestDatabase),
    Shared(DatabaseHandle),
}

impl From<TestDatabase> for AttachedDatabase {
    fn from(database: TestDatabase) -> Self {
        AttachedDatabase::Owned(database)
    }
}

impl From<DatabaseHandle> for AttachedDatabase {
    fn from(handle: DatabaseHandle) -> Self {
        AttachedDatabase::Shared(handle)
    }
}

impl AttachedDatabase {
    fn handle(&self) -> &DatabaseHandle {
        match self {
            AttachedDatabase::Owned(database) => database,
            AttachedDatabase::Shared(handle) => handle,
        }
    }

    fn into_owned(self) -> Option<TestDatabase> {
        match self {
            AttachedDatabase::Owned(database) => Some(database),
            AttachedDatabase::Shared(_) => None,
        }
    }
}

enum DataDir {
    Temporary(TempDir),
    Given(PathBuf),
}

impl DataDir {
    fn path(&self) -> &Path {
        match self {
            DataDir::Temporary(dir) => dir.path(),
            DataDir::Given(path) => path,
        }
    }
}

fn networks<N>(nets: &[impl AsRef<str>]) -> Vec<N>
where
    N: FromStr,
    N::Err: fmt::Display,
{
    nets.iter()
        .map(AsRef::as_ref)
        .map(|net| match net.parse() {
            Ok(net) => net,
            Err(error) => panic!("{net} is not a CIDR: {error}"),
        })
        .collect()
}

pub struct Harness {
    clock: Arc<FixedClock>,
    instance: Id,
    instance_key: InstanceKey,
    key: Key,
    kernel: Mutex<Kernel>,
    dispatcher: Arc<Dispatcher>,
    readiness: Arc<Readiness>,
    fixtures: Fixtures,
    storage: Storage,
    database: AttachedDatabase,
    data_dir: DataDir,
    agent: Option<InProcessAgent>,
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Database(#[from] DatabaseError),
    #[error("the composition did not boot: {0}")]
    Boot(#[from] BootError),
    #[error("the dispatcher could not compile a schema: {0}")]
    Schema(#[from] SchemaError),
    #[error(transparent)]
    Seed(#[from] SeedError),
    #[error(transparent)]
    Http(#[from] HttpError),
    #[error("the kernel did not stop cleanly: {0}")]
    Stop(#[from] keel_kernel::loader::StopError),
    #[error(transparent)]
    Storage(#[from] keel_kernel::StorageError),
    #[error("the data key of the test composition could not be generated: {0}")]
    Key(#[from] KeyError),
    #[error("the temporary data directory of the harness could not be created: {0}")]
    DataDir(#[source] std::io::Error),
    #[error("the harness shares the database {0} with the harness that created it")]
    Shared(String),
    #[error("the directory of the in-process agent could not be prepared: {0}")]
    AgentDirectory(#[source] std::io::Error),
    #[error("the policy of the in-process agent is invalid: {0}")]
    AgentPolicy(#[from] keel_host_agent::PolicyError),
    #[error("the in-process agent did not start: {0}")]
    Agent(#[from] keel_host_agent::AgentError),
}

impl Harness {
    #[allow(clippy::new_ret_no_self)]
    pub fn new() -> Builder {
        Builder::default()
    }
}

impl Builder {
    pub fn module(mut self, def: &'static ModuleDef) -> Self {
        self.modules.push(def);
        self
    }

    pub fn product(mut self, bundle: &'static ProductManifest) -> Self {
        self.products.push(bundle);
        self
    }

    pub fn clock(mut self, at: DateTime<Utc>) -> Self {
        self.clock = Some(at);
        self
    }

    pub fn section(mut self, key: &str, value: Value) -> Self {
        self.sections.push((key.to_owned(), value));
        self
    }

    pub fn data_dir(mut self, path: impl Into<PathBuf>) -> Self {
        self.data_dir = Some(path.into());
        self
    }

    pub fn trusted_proxies(mut self, proxies: &[&str]) -> Self {
        self.trusted_proxies = proxies.iter().map(|net| (*net).to_owned()).collect();
        self
    }

    pub fn certificate_names(mut self, names: &[&str]) -> Self {
        self.certificate_names = names.iter().map(|name| (*name).to_owned()).collect();
        self
    }

    pub fn database(mut self, database: impl Into<AttachedDatabase>) -> Self {
        self.database = Some(database.into());
        self
    }

    pub fn key(mut self, key: Key) -> Self {
        self.key = Some(key);
        self
    }

    pub fn agent(mut self, policy: &str) -> Self {
        self.agent = Some(policy.to_owned());
        self
    }

    pub fn nodes(mut self, nodes: &FakeNodes) -> Self {
        self.nodes = Some(nodes.clone());
        self
    }

    pub fn instance(mut self, id: Id) -> Self {
        self.instance = Some(id);
        self
    }

    pub fn enabled<'a>(mut self, ids: impl IntoIterator<Item = &'a str>) -> Self {
        self.enabled = Some(ids.into_iter().map(str::to_owned).collect());
        self
    }

    pub async fn boot(self) -> Harness {
        match self.try_boot().await {
            Ok(harness) => harness,
            Err(error) => panic!("{error}"),
        }
    }

    pub async fn try_boot(self) -> Result<Harness, Error> {
        let _turn = BOOTS.acquire().await.ok();
        keel_kernel::tls::install_provider();
        let (database, seeded) = match self.database {
            Some(database) => (database, true),
            None => (
                AttachedDatabase::Owned(TestDatabase::try_create().await?),
                false,
            ),
        };
        let data_dir = match self.data_dir {
            Some(path) => DataDir::Given(path),
            None => DataDir::Temporary(tempfile::tempdir().map_err(Error::DataDir)?),
        };
        let storage = database.handle().try_storage().await?;
        let clock = Arc::new(match self.clock {
            Some(at) => FixedClock::at(at),
            None => FixedClock::frozen_now(),
        });
        let key = match self.key {
            Some(key) => key,
            None => Key::generate()?,
        };
        let prepared = self.agent.as_deref().map(Prepared::new).transpose()?;
        let mut sections = self.sections;
        if let Some(prepared) = &prepared {
            let socket = json!(prepared.socket());
            match sections.iter_mut().find(|(key, _)| key == agent::SECTION) {
                Some((_, Value::Object(section))) => {
                    section.insert("socket".to_owned(), socket);
                }
                _ => sections.push((agent::SECTION.to_owned(), json!({ "socket": socket }))),
            }
        }
        let instance = self.instance.unwrap_or_else(Id::generate);
        let instance_key = InstanceKey::generate()?;
        let mut composition = Composition::new()
            .clock(clock.clone())
            .key(key.clone())
            .instance(instance)
            .instance_key(instance_key.clone())
            .data_dir(data_dir.path())
            .trusted_proxies(networks(&self.trusted_proxies))
            .certificate_names(self.certificate_names)
            .module(&auth::MODULE);
        for module in self.modules {
            if self.nodes.is_none() || module.id != LINKS {
                composition = composition.module(module);
            }
        }
        for bundle in self.products {
            composition = composition.product(bundle);
        }
        if let Some(enabled) = self.enabled {
            composition = composition.enabled(enabled);
        }
        for (key, value) in sections {
            composition = composition.section(&key, value);
        }
        let kernel = match &self.nodes {
            Some(nodes) => {
                let boot = Kernel::boot(composition.module(&NODES), &storage);
                BOOTING.scope(nodes.clone(), boot).await?
            }
            None => Kernel::boot(composition, &storage).await?,
        };
        let agent = match prepared {
            Some(prepared) => match prepared.start(kernel.registry().contributions()).await {
                Ok(agent) => Some(agent),
                Err(error) => {
                    stop_quietly(kernel).await;
                    return Err(error);
                }
            },
            None => None,
        };
        if let Some(nodes) = &self.nodes
            && let Err(error) = nodes.start(kernel.registry().contributions()).await
        {
            stop_quietly(kernel).await;
            return Err(error);
        }
        let readiness = Readiness::new();
        readiness.migrated();
        let dispatcher = match Dispatcher::new(kernel.registry().clone(), storage.db().clone()) {
            Ok(dispatcher) => Arc::new(dispatcher),
            Err(error) => {
                stop_quietly(kernel).await;
                return Err(error.into());
            }
        };
        dispatcher.fill_caller();
        dispatcher.fill_outbox(instance);
        let kernel = kernel.ready().await.map_err(BootError::from)?;
        let fixtures = if seeded {
            recover(&dispatcher).await
        } else {
            seed(&dispatcher).await
        };
        let fixtures = match fixtures {
            Ok(fixtures) => fixtures,
            Err(error) => {
                stop_quietly(kernel).await;
                return Err(error.into());
            }
        };
        Ok(Harness {
            clock,
            instance,
            instance_key,
            key,
            kernel: Mutex::new(kernel),
            dispatcher,
            readiness,
            fixtures,
            storage,
            database,
            data_dir,
            agent,
        })
    }
}

async fn nobody() -> Result<Dispatcher, Error> {
    let empty = Composition::new()
        .resolve()
        .map_err(BootError::from)?
        .init()
        .map_err(BootError::from)?
        .freeze()
        .map_err(BootError::from)?
        .start(DatabaseConnection::Disconnected)
        .await
        .map_err(BootError::from)?;
    let dispatcher = Dispatcher::new(empty.registry().clone(), DatabaseConnection::Disconnected)?;
    empty.stop().await?;
    Ok(dispatcher)
}

async fn stop_quietly(kernel: Kernel) {
    if let Err(error) = kernel.stop().await {
        tracing::warn!(error = %error, "stopping the kernel after a failed boot");
    }
}

impl Harness {
    pub fn fixtures(&self) -> &Fixtures {
        &self.fixtures
    }

    pub fn principal(&self, who: Who) -> &Principal {
        self.fixtures.principal(who)
    }

    pub fn assistant(&self, who: Who, rights: &[AssistantRight]) -> Principal {
        let mark = AssistantScope {
            token: Id::generate(),
            change: rights.contains(&AssistantRight::Change),
            remove: rights.contains(&AssistantRight::Remove),
        };
        Principal {
            scope: Scope::Assistant(mark),
            assistant: Some(mark),
            via: Via::Http,
            ..self.principal(who).clone()
        }
    }

    pub async fn unmarked(&self, request_id: &str) -> Vec<String> {
        assert!(
            !self.grown(AUDITED, request_id).await.is_empty(),
            "the audit log holds no call of {request_id}; flush it first"
        );
        let unfinished = self.grown(UNFINISHED, request_id).await;
        assert!(
            unfinished.is_empty(),
            "tasks of {request_id} have not ended yet: {unfinished:?}"
        );
        self.grown(UNMARKED, request_id).await
    }

    async fn grown(&self, select: &str, request_id: &str) -> Vec<String> {
        let sql = format!("{GROWN} {select}");
        let statement =
            Statement::from_sql_and_values(DbBackend::Postgres, sql, [request_id.into()]);
        let rows = match self.db().query_all(statement).await {
            Ok(rows) => rows,
            Err(error) => panic!("what grew from {request_id} cannot be read: {error}"),
        };
        rows.iter()
            .map(|row| match row.try_get_by_index::<String>(0) {
                Ok(line) => line,
                Err(error) => panic!("what grew from {request_id} cannot be read: {error}"),
            })
            .collect()
    }

    pub fn clock(&self) -> &FixedClock {
        &self.clock
    }

    pub fn instance(&self) -> Id {
        self.instance
    }

    pub fn instance_key(&self) -> &InstanceKey {
        &self.instance_key
    }

    pub fn key(&self) -> &Key {
        &self.key
    }

    pub fn registry(&self) -> &Arc<Registry> {
        self.dispatcher.registry()
    }

    pub fn dispatcher(&self) -> &Arc<Dispatcher> {
        &self.dispatcher
    }

    pub fn modules(&self) -> Vec<String> {
        self.registry()
            .modules()
            .iter()
            .map(|module| module.id.clone())
            .collect()
    }

    pub fn db(&self) -> &DatabaseConnection {
        self.storage.db()
    }

    pub fn database(&self) -> &DatabaseHandle {
        self.database.handle()
    }

    pub fn database_handle(&self) -> DatabaseHandle {
        self.database.handle().clone()
    }

    pub fn data_dir(&self) -> &Path {
        self.data_dir.path()
    }

    pub fn agent_socket(&self) -> Option<PathBuf> {
        self.agent.as_ref().map(InProcessAgent::socket)
    }

    pub fn live_events(&self) -> broadcast::Receiver<Frame> {
        match self.registry().services().get::<LiveBus>() {
            Some(bus) => bus.subscribe(),
            None => panic!("the kernel provides no live events bus"),
        }
    }

    pub async fn call_as(&self, level: Level, func: &str, params: Value) -> Reply {
        self.call(Who::at(level), func, params).await
    }

    pub async fn call(&self, who: Who, func: &str, params: Value) -> Reply {
        self.call_as_principal(self.fixtures.principal(who), func, params)
            .await
    }

    pub async fn call_as_principal(
        &self,
        principal: &Principal,
        func: &str,
        params: Value,
    ) -> Reply {
        self.call_with(principal, func, params, CallOptions::default())
            .await
    }

    pub async fn call_with(
        &self,
        principal: &Principal,
        func: &str,
        params: Value,
        options: CallOptions,
    ) -> Reply {
        self.dispatcher
            .call(principal.clone(), func, params, options)
            .await
    }

    pub fn snapshot_descriptors(&self, level: Level, dir: impl AsRef<Path>) -> Vec<String> {
        snapshots::snapshot_descriptors(
            self.registry(),
            self.fixtures.at(level),
            level,
            dir.as_ref(),
        )
    }

    pub fn snapshot_descriptors_of(
        &self,
        level: Level,
        dir: impl AsRef<Path>,
        module: &str,
    ) -> Vec<String> {
        snapshots::snapshot_descriptors_of(
            self.registry(),
            self.fixtures.at(level),
            level,
            dir.as_ref(),
            Some(module),
        )
    }

    pub fn readiness(&self) -> &Arc<Readiness> {
        &self.readiness
    }

    pub fn router(&self) -> Router {
        self.router_with(HttpOptions::default())
    }

    pub fn router_with(&self, options: HttpOptions) -> Router {
        let http = Http::new(self.db().clone(), self.readiness.clone(), options);
        if let Err(error) = http.attach(self.dispatcher.clone()) {
            panic!("{error}");
        }
        with_test_principal(http.router())
    }

    pub async fn http(&self) -> TestHttp {
        self.http_with(HttpOptions::default()).await
    }

    pub async fn http_behind(&self, trusted_proxies: &[&str]) -> TestHttp {
        self.http_with(HttpOptions {
            trusted_proxies: networks(trusted_proxies),
            ..HttpOptions::default()
        })
        .await
    }

    pub async fn http_with(&self, options: HttpOptions) -> TestHttp {
        match TestHttp::bind(self.router_with(options)).await {
            Ok(server) => server,
            Err(error) => panic!("{error}"),
        }
    }

    pub async fn finish(self) {
        if let Err(error) = self.try_finish().await {
            panic!("{error}");
        }
    }

    pub async fn try_finish(self) -> Result<(), Error> {
        if let Some(database) = self.try_release().await? {
            database.try_finish().await?;
        }
        Ok(())
    }

    pub async fn stop(self) -> TestDatabase {
        match self.try_stop().await {
            Ok(database) => database,
            Err(error) => panic!("{error}"),
        }
    }

    pub async fn try_stop(self) -> Result<TestDatabase, Error> {
        let name = self.database().name().to_owned();
        self.try_release().await?.ok_or(Error::Shared(name))
    }

    pub async fn release(self) {
        if let Err(error) = self.try_finish().await {
            panic!("{error}");
        }
    }

    pub async fn try_release(self) -> Result<Option<TestDatabase>, Error> {
        let Harness {
            kernel,
            dispatcher,
            readiness,
            storage,
            database,
            data_dir,
            agent,
            ..
        } = self;
        readiness.draining();
        dispatcher.drain(TLS_SHUTDOWN_GRACE).await;
        let caller = dispatcher.registry().services().get::<CallerHandle>();
        let kernel = kernel.into_inner().unwrap_or_else(PoisonError::into_inner);
        let mut first: Option<Error> = None;
        if let Err(error) = kernel.stop().await {
            first.get_or_insert(error.into());
        }
        dispatcher.close(TLS_SHUTDOWN_GRACE).await;
        drop(dispatcher);
        if let Some(caller) = caller {
            match NOBODY.get_or_try_init(nobody).await {
                Ok(nobody) => caller.fill(nobody.clone()),
                Err(error) => {
                    first.get_or_insert(error);
                }
            }
        }
        if let Err(error) = storage.close().await {
            first.get_or_insert(error.into());
        }
        if let Some(agent) = agent {
            agent.stop().await;
        }
        drop(data_dir);
        match first {
            Some(error) => Err(error),
            None => Ok(database.into_owned()),
        }
    }
}

impl fmt::Debug for Harness {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Harness")
            .field("database", &self.database().name())
            .field("data_dir", &self.data_dir())
            .field("modules", &self.modules())
            .field("products", &self.registry().product_ids())
            .finish()
    }
}
