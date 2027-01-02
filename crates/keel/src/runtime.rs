use std::fmt;
use std::future::Future;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use keel_kernel::doctor::{self, Doctor, Layout};
use keel_kernel::http::{Frontend, Mount, TLS_SHUTDOWN_GRACE};
use keel_kernel::keel::SetupHandle;
use keel_kernel::loader::{BootError, Migrated, Sections};
use keel_kernel::restart::{self, Requested};
use keel_kernel::socket::Serving;
use keel_kernel::tls;
use keel_kernel::{
    Config, Dispatcher, Http, HttpError, HttpOptions, Instance, Kernel, Readiness, Served, Socket,
    Storage, TlsMaterial,
};
use keel_sdk::system::TaskRunner;
use keel_sdk::types::Id;
use keel_sdk::{ModuleDef, ProductManifest};

use crate::VERSION;
use crate::command::Command;
use crate::error::Error;
use crate::notify::Notifier;

const RESTART_TASK_GRACE: Duration = Duration::from_secs(30);
const RESTART_TASK_POLL: Duration = Duration::from_millis(100);
const STOP_BUDGET: Duration = Duration::from_secs(28);

#[derive(Clone, Debug, Default)]
pub struct Runtime {
    pub(crate) modules: Vec<&'static ModuleDef>,
    pub(crate) products: Vec<&'static ProductManifest>,
    pub(crate) commands: Vec<&'static Command>,
    pub(crate) frontend: Option<Frontend>,
    pub(crate) mounts: Vec<&'static Mount>,
}

pub struct Running {
    storage: Storage,
    instance: Instance,
    readiness: Arc<Readiness>,
    kernel: Kernel,
    dispatcher: Arc<Dispatcher>,
    http: Served,
    tls: TlsMaterial,
    socket: Serving,
    products: Vec<String>,
    restart: Option<Arc<restart::Handle>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Stopped {
    Shutdown,
    Restart(Requested),
}

impl Runtime {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn module(mut self, def: &'static ModuleDef) -> Self {
        self.modules.push(def);
        self
    }

    pub fn product(mut self, bundle: &'static ProductManifest) -> Self {
        self.products.push(bundle);
        self
    }

    pub fn command(mut self, command: &'static Command) -> Self {
        self.commands.push(command);
        self
    }

    pub fn frontend(mut self, frontend: Frontend) -> Self {
        self.frontend = Some(frontend);
        self
    }

    pub fn mount(mut self, mount: &'static Mount) -> Self {
        self.mounts.push(mount);
        self
    }

    pub async fn start(&self, config: &Config) -> Result<Running, Error> {
        if tls::install_provider() {
            tracing::debug!("the TLS provider is installed");
        }
        self.restore_pending(config).await?;
        let storage = Storage::connect(config).await?;
        let outcome = self.start_with(config, &storage).await;
        match outcome {
            Ok(running) => Ok(running),
            Err(error) => {
                if let Err(close) = storage.close().await {
                    tracing::warn!(error = %close, "closing the pool after a failed start");
                }
                Err(error)
            }
        }
    }

    async fn start_with(&self, config: &Config, storage: &Storage) -> Result<Running, Error> {
        let enabled = self.enabled(storage).await?.ids;
        let instance = Instance::establish(&config.data_dir, storage.db()).await?;
        let tls = TlsMaterial::load(&config.tls, &config.data_dir, config.listen)
            .map_err(HttpError::Tls)?;
        tracing::info!(
            fingerprint = %tls.fingerprint(),
            cert = %tls.source().map(|source| source.cert_path().display().to_string()).unwrap_or_default(),
            "tls certificate"
        );
        let readiness = Readiness::new();
        let http = Http::new(
            storage.db().clone(),
            readiness.clone(),
            HttpOptions {
                frontend: self.frontend.clone(),
                trusted_proxies: config.trusted_proxies.clone(),
                mounts: self.mounts.clone(),
                ..HttpOptions::default()
            },
        );
        let served = http.clone().bind_tls(config.listen, &tls).await?;
        let booted = self
            .boot(config, storage, &enabled, &instance, &http, &tls)
            .await;
        match booted {
            Ok((kernel, dispatcher, socket)) => {
                readiness.migrated();
                tracing::info!(
                    version = VERSION,
                    products = ?enabled,
                    https = %served.addr(),
                    socket = %socket.path().display(),
                    "keel is ready"
                );
                let restart = kernel.registry().services().get::<restart::Handle>();
                if let Some(setup) = kernel.registry().services().get::<SetupHandle>()
                    && let Some(url) = setup.link(served.addr(), tls::host_name().as_deref())
                {
                    tracing::info!(
                        url = %url,
                        "no administrator exists yet; the setup link creates the first one and dies with this process"
                    );
                }
                Ok(Running {
                    storage: storage.clone(),
                    instance,
                    readiness,
                    kernel,
                    dispatcher,
                    http: served,
                    tls,
                    socket,
                    products: enabled,
                    restart,
                })
            }
            Err(error) => {
                if let Err(stop) = served.stop().await {
                    tracing::warn!(error = %stop, "stopping the listener after a failed start");
                }
                Err(error)
            }
        }
    }

    async fn boot(
        &self,
        config: &Config,
        storage: &Storage,
        enabled: &[String],
        instance: &Instance,
        http: &Http,
        tls: &TlsMaterial,
    ) -> Result<(Kernel, Arc<Dispatcher>, Serving), Error> {
        let mut composition = self
            .composition(enabled)?
            .key(instance.key().clone())
            .instance(instance.id())
            .instance_key(instance.instance_key().clone())
            .sections(Sections::new(&config.file, config.sections.clone()))
            .data_dir(config.data_dir.clone())
            .trusted_proxies(config.trusted_proxies.clone());
        match tls.names() {
            Ok(names) => composition = composition.certificate_names(names),
            Err(error) => tracing::error!(
                error = %error,
                "the names of the certificate of the panel are not known, so no name can be told apart from them"
            ),
        }
        let kernel = Kernel::boot(composition, storage).await?;
        if let Some(handle) = kernel.registry().services().get::<doctor::Handle>()
            && !handle.attach(Arc::new(Doctor::new(
                kernel.graph(),
                &config.tls,
                served_layout(config),
            )))
        {
            tracing::warn!("the doctor was attached before the boot; the first attachment stands");
        }
        let dispatcher = match Dispatcher::new(kernel.registry().clone(), storage.db().clone()) {
            Ok(dispatcher) => Arc::new(dispatcher),
            Err(error) => return Err(abandoned(kernel, error).await),
        };
        dispatcher.fill_caller();
        dispatcher.fill_outbox(instance.id());
        match open(config, kernel, &dispatcher, http).await {
            Ok((kernel, socket)) => Ok((kernel, dispatcher, socket)),
            Err(error) => {
                dispatcher.close(TLS_SHUTDOWN_GRACE).await;
                Err(error)
            }
        }
    }

    pub async fn serve(
        &self,
        config: &Config,
        shutdown: impl Future<Output = ()>,
    ) -> Result<(), Error> {
        self.serve_until(config, shutdown).await.map(|_| ())
    }

    pub(crate) async fn serve_until(
        &self,
        config: &Config,
        shutdown: impl Future<Output = ()>,
    ) -> Result<Stopped, Error> {
        let notifier = Notifier::from_env();
        let running = self.start(config).await?;
        if let Some(notifier) = &notifier {
            notifier.ready().await;
        }
        let watchdog = notifier.as_ref().and_then(Notifier::watchdog);
        let restart = running.restart.clone();
        let runner = running.kernel.registry().services().get::<dyn TaskRunner>();
        let stopped = tokio::select! {
            () = shutdown => {
                tracing::info!("shutdown requested");
                Stopped::Shutdown
            }
            requested = restart_requested(restart) => {
                tracing::info!(
                    reason = requested.reason,
                    requested_by = requested.requested_by,
                    task = ?requested.task,
                    at = %requested.at,
                    exit_status = restart::EXIT_STATUS,
                    "restart requested; the process exits for the service manager to start it again"
                );
                if let (Some(runner), Some(task)) = (runner, requested.task) {
                    await_task(runner, task).await;
                }
                Stopped::Restart(requested)
            }
        };
        drop(watchdog);
        if let Some(notifier) = &notifier {
            notifier.stopping().await;
        }
        running.stop().await?;
        Ok(stopped)
    }

    pub async fn migrate(&self, config: &Config) -> Result<Migrated, Error> {
        let storage = Storage::connect(config).await?;
        let outcome = async {
            let enabled = self.enabled(&storage).await?;
            let graph = self.composition(&enabled.ids)?.resolve()?;
            let mut migrated = graph.migrate(&storage).await?;
            migrated.kernel.splice(0..0, enabled.kernel);
            Ok(migrated)
        }
        .await;
        storage.close().await?;
        outcome
    }
}

impl fmt::Debug for Running {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Running")
            .field("instance", &self.instance.id())
            .field("http", &self.http.addr())
            .field("socket", &self.socket.path())
            .field("products", &self.products)
            .field("modules", &self.kernel.graph().ids())
            .finish()
    }
}

impl Running {
    pub fn http_addr(&self) -> SocketAddr {
        self.http.addr()
    }

    pub fn url(&self, path: &str) -> String {
        self.http.url(path)
    }

    pub fn tls(&self) -> &TlsMaterial {
        &self.tls
    }

    pub fn socket(&self) -> &Path {
        self.socket.path()
    }

    pub fn products(&self) -> &[String] {
        &self.products
    }

    pub fn modules(&self) -> Vec<&'static str> {
        self.kernel.graph().ids()
    }

    pub async fn stop(self) -> Result<(), Error> {
        self.readiness.draining();
        let begun = Instant::now();
        let mut first: Option<Error> = None;
        let (socket, http) = tokio::join!(self.socket.stop(), self.http.stop());
        if let Err(error) = socket {
            first.get_or_insert(error.into());
        }
        if let Err(error) = http {
            first.get_or_insert(error.into());
        }
        let left = TLS_SHUTDOWN_GRACE.saturating_sub(begun.elapsed());
        self.dispatcher.drain(left).await;
        if let Err(error) = self.kernel.stop().await {
            first.get_or_insert(error.into());
        }
        let left = STOP_BUDGET.saturating_sub(begun.elapsed());
        self.dispatcher.close(TLS_SHUTDOWN_GRACE.min(left)).await;
        if let Err(error) = self.storage.close().await {
            first.get_or_insert(error.into());
        }
        match first {
            Some(error) => Err(error),
            None => {
                tracing::info!("keel stopped");
                Ok(())
            }
        }
    }
}

async fn open(
    config: &Config,
    kernel: Kernel,
    dispatcher: &Arc<Dispatcher>,
    http: &Http,
) -> Result<(Kernel, Serving), Error> {
    let kernel = kernel.ready().await.map_err(BootError::from)?;
    if let Err(error) = http.attach(dispatcher.clone()) {
        return Err(abandoned(kernel, error).await);
    }
    match Socket::new(dispatcher.clone()).start(&config.socket).await {
        Ok(socket) => Ok((kernel, socket)),
        Err(error) => Err(abandoned(kernel, error).await),
    }
}

async fn abandoned(kernel: Kernel, error: impl Into<Error>) -> Error {
    if let Err(stop) = kernel.stop_after_failed_start().await {
        tracing::warn!(error = %stop, "stopping the modules after a failed start");
    }
    error.into()
}

async fn restart_requested(handle: Option<Arc<restart::Handle>>) -> Requested {
    match handle {
        Some(handle) => handle.requested().await,
        None => std::future::pending().await,
    }
}

async fn await_task(runner: Arc<dyn TaskRunner>, task: Id) {
    let deadline = tokio::time::Instant::now() + RESTART_TASK_GRACE;
    loop {
        match runner.state(task).await {
            Ok(state) if state.is_final() => return,
            Ok(_) => {}
            Err(error) => {
                tracing::warn!(task = %task, error = %error, "the restart task cannot be observed; stopping now");
                return;
            }
        }
        if tokio::time::Instant::now() >= deadline {
            tracing::warn!(task = %task, "the restart task did not end within the grace; stopping now");
            return;
        }
        tokio::time::sleep(RESTART_TASK_POLL).await;
    }
}

fn served_layout(config: &Config) -> Layout {
    let mut layout = Layout::default();
    if let Some(socket) = crate::doctor::agent_socket(config) {
        layout.agent_socket = socket;
    }
    layout
}
