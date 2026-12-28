use std::collections::HashMap;
use std::ffi::OsString;
use std::future::Future;
use std::io;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::pin::{Pin, pin};
use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::time::Duration;

use keel_sdk::async_trait::async_trait;
use keel_sdk::{KeelError, Result};
use tokio::process::Command;
use tokio::sync::{OwnedSemaphorePermit, Semaphore, oneshot};
use tokio::time::Instant;

use self::fault::DUMP;
use self::files::{Desk, Draft, blocking, local};
use self::process::{Ended, Running, kept};
use self::program::{Program, Programs, Tool};
use crate::api::{DbDumps, Dumped, Server, ServerKind, Tls, Watch};
use crate::error::{self, DUMP_SPACE, DUMP_STOPPED, DUMP_VERSION, INTERNAL, UNSUPPORTED};
use crate::{name, network};

mod fault;
mod files;
mod process;
mod program;
mod restore;
mod toc;

pub(crate) use restore::{Back, Finished, Lacking, Opened, Returns};
pub(crate) use toc::Extension;

const SYSTEM_ROOTS: &str = "/etc/ssl/certs/ca-certificates.crt";
const TOGETHER: usize = 2;
const BASE: Duration = Duration::from_secs(15 * 60);
const RATE: u64 = 2 * 1024 * 1024;
const LONGEST: Duration = Duration::from_secs(24 * 60 * 60);
const RESERVE: u64 = 1024 * 1024 * 1024;
const GLANCE: Duration = Duration::from_millis(500);
const ZSTD: &str = "--compress=zstd:3";
const GZIP: &str = "--compress=gzip";
const NAMED_COMPRESSION: u32 = 16;
const WITHOUT_ZSTD: &str = "this build does not support compression with";
const FLAGS: [&str; 6] = [
    "--format=custom",
    "--no-privileges",
    "--no-subscriptions",
    "--no-publications",
    "--lock-wait-timeout=30000",
    "--no-password",
];
const PASSWORD: &str = "PGPASSWORD";
const METHODS: &str = "none,password,md5,scram-sha-256";
const SESSION: &str = "-c role=none -c search_path=pg_catalog -c local_preload_libraries= -c standard_conforming_strings=on -c statement_timeout=0";

type Free = fn(&Path) -> io::Result<u64>;

#[derive(Clone, Copy)]
pub(crate) struct Facts {
    pub(crate) major: u32,
    pub(crate) size: u64,
}

#[async_trait]
pub(crate) trait Gauge: Send + Sync {
    async fn gauge(&self, server: &Server, database: &str) -> Result<Facts>;
}

#[derive(Clone)]
pub(crate) struct Dumps {
    gauge: Arc<dyn Gauge>,
    programs: Programs,
    roots: PathBuf,
    slots: Arc<Slots>,
    base: Duration,
    free: Free,
}

struct Slots {
    all: Arc<Semaphore>,
    servers: Mutex<HashMap<String, Weak<Semaphore>>>,
}

struct Errand {
    dumps: Dumps,
    server: Server,
    database: String,
    into: PathBuf,
}

struct Ready {
    program: Program,
    facts: Facts,
    host: String,
    addresses: Vec<IpAddr>,
    desk: Desk,
    draft: Draft,
    _slots: [OwnedSemaphorePermit; 2],
}

impl Default for Slots {
    fn default() -> Self {
        Self {
            all: Arc::new(Semaphore::new(TOGETHER)),
            servers: Mutex::new(HashMap::new()),
        }
    }
}

impl Dumps {
    pub(crate) fn new(gauge: Arc<dyn Gauge>) -> Self {
        Self {
            gauge,
            programs: Programs::default(),
            roots: PathBuf::from(SYSTEM_ROOTS),
            slots: Arc::default(),
            base: BASE,
            free: files::free,
        }
    }
}

#[async_trait]
impl DbDumps for Dumps {
    async fn dump(
        &self,
        server: &Server,
        database: &str,
        into: &Path,
        watch: Watch,
    ) -> Result<Dumped> {
        remote(server)?;
        if !into.is_absolute() {
            return Err(error::failure(
                INTERNAL,
                "the file of a dump is named by its whole path",
            ));
        }
        name::startup(&server.login, "login")?;
        name::startup(database, "database name")?;
        let errand = Errand {
            dumps: self.clone(),
            server: server.clone(),
            database: database.to_owned(),
            into: into.to_owned(),
        };
        let (mut answer, answered) = oneshot::channel();
        tokio::spawn(async move {
            let outcome = {
                let halted = pin!(halted(&mut answer, &watch));
                errand.run(halted, &watch).await
            };
            if answer.send(outcome).is_err() {
                tracing::debug!("nobody waits for the dump of a database any more");
            }
        });
        let (dumped, draft) = answered
            .await
            .map_err(|_| error::failure(INTERNAL, "the dump ended without an answer"))??;
        draft.keep();
        Ok(dumped)
    }
}

fn remote(server: &Server) -> Result<()> {
    if server.kind != ServerKind::Postgresql {
        return Err(error::failure(
            UNSUPPORTED,
            "only a PostgreSQL database is dumped and put back",
        ));
    }
    if server.socket.is_some() {
        return Err(error::failure(
            UNSUPPORTED,
            "a server behind a socket is one of this host, and the agent dumps its databases",
        ));
    }
    Ok(())
}

async fn halted<T>(answer: &mut oneshot::Sender<T>, watch: &Watch) {
    let stopped = async {
        while !(watch.stopped)() {
            tokio::time::sleep(GLANCE).await;
        }
    };
    tokio::select! {
        () = answer.closed() => (),
        () = stopped => (),
    }
}

fn stopped() -> KeelError {
    error::failure(DUMP_STOPPED, "nothing of it is kept")
}

async fn turn(slot: Arc<Semaphore>) -> Result<OwnedSemaphorePermit> {
    slot.acquire_owned()
        .await
        .map_err(|_| error::failure(INTERNAL, "the queue of the copies was closed"))
}

impl Slots {
    async fn take(&self, server: &Server) -> Result<[OwnedSemaphorePermit; 2]> {
        let own = self.turn(network::server_key(server)?).await?;
        let shared = turn(Arc::clone(&self.all)).await?;
        Ok([own, shared])
    }

    async fn turn(&self, key: String) -> Result<OwnedSemaphorePermit> {
        turn(self.own(key)).await
    }

    fn own(&self, key: String) -> Arc<Semaphore> {
        let mut servers = self.servers.lock().unwrap_or_else(PoisonError::into_inner);
        servers.retain(|_, slot| slot.strong_count() > 0);
        if let Some(slot) = servers.get(&key).and_then(Weak::upgrade) {
            return slot;
        }
        let slot = Arc::new(Semaphore::new(1));
        servers.insert(key, Arc::downgrade(&slot));
        slot
    }
}

impl Errand {
    async fn run<H>(self, mut halted: Pin<&mut H>, watch: &Watch) -> Result<(Dumped, Draft)>
    where
        H: Future<Output = ()> + Send,
    {
        let ready = tokio::select! {
            biased;
            () = halted.as_mut() => return Err(stopped()),
            ready = self.ready() => ready?,
        };
        self.fill(&ready, halted.as_mut(), watch).await?;
        let dumped = tokio::select! {
            biased;
            () = halted => return Err(stopped()),
            dumped = ready.draft.weigh() => dumped?,
        };
        Ok((dumped, ready.draft))
    }

    async fn ready(&self) -> Result<Ready> {
        let programs = self.dumps.programs.clone();
        let program = blocking(move || programs.newest(&DUMP)).await?;
        let slots = self.dumps.slots.take(&self.server).await?;
        let facts = self.dumps.gauge.gauge(&self.server, &self.database).await?;
        if facts.major > program.major {
            return Err(error::failure(
                DUMP_VERSION,
                format!(
                    "the server runs PostgreSQL {}, and this host has pg_dump {}",
                    facts.major, program.major
                ),
            ));
        }
        let (host, addresses) = network::checked(&self.server).await?;
        let (into, tls) = (self.into.clone(), self.server.tls.clone());
        let (roots, free) = (self.dumps.roots.clone(), self.dumps.free);
        let (desk, draft) = blocking(move || {
            let desk = Desk::open(&tls, &roots)?;
            let draft = Draft::create(into)?;
            roomy(free, draft.path())?;
            Ok((desk, draft))
        })
        .await?;
        Ok(Ready {
            program,
            facts,
            host,
            addresses,
            desk,
            draft,
            _slots: slots,
        })
    }

    async fn fill<H>(&self, ready: &Ready, mut halted: Pin<&mut H>, watch: &Watch) -> Result<()>
    where
        H: Future<Output = ()> + Send,
    {
        let time = time_for(self.dumps.base, ready.facts.size);
        let deadline = Instant::now() + time;
        let mut packing = (ready.program.major >= NAMED_COMPRESSION).then_some(ZSTD);
        loop {
            let mut running = Running::start(&DUMP, &mut self.command(ready, packing), kept)?;
            let ending = tokio::select! {
                biased;
                () = halted.as_mut() => Err(stopped()),
                failure = self.watched(watch) => Err(failure),
                () = tokio::time::sleep_until(deadline) => Err(late(&DUMP, time, ready.facts.size)),
                ended = running.ended() => ended,
            };
            let ended = match ending {
                Ok(ended) => ended,
                Err(failure) => {
                    running.cut().await;
                    return Err(failure);
                }
            };
            if packing == Some(ZSTD) && !ended.is_success() && ended.said.contains(WITHOUT_ZSTD) {
                packing = Some(GZIP);
                continue;
            }
            return self.judged(&ended);
        }
    }

    fn judged(&self, ended: &Ended) -> Result<()> {
        if !ended.is_success() {
            return Err(fault::of(&DUMP, ended, &self.server.password));
        }
        if !ended.said.is_empty() {
            tracing::warn!(
                database = %self.database,
                said = %fault::told(&DUMP, &ended.said, &self.server.password),
                "pg_dump copied a database and had remarks"
            );
        }
        Ok(())
    }

    async fn watched(&self, watch: &Watch) -> KeelError {
        loop {
            tokio::time::sleep(GLANCE).await;
            let (into, free) = (self.into.clone(), self.dumps.free);
            let seen = blocking(move || {
                roomy(free, &into)?;
                std::fs::symlink_metadata(&into)
                    .map(|found| found.len())
                    .map_err(|source| local(&into, &source))
            })
            .await;
            match seen {
                Ok(written) => (watch.written)(written),
                Err(failure) => return failure,
            }
        }
    }

    fn command(&self, ready: &Ready, packing: Option<&str>) -> Command {
        let mut file = OsString::from("--file=");
        file.push(&self.into);
        let mut command = Command::new(&ready.program.path);
        command
            .args(FLAGS)
            .args(packing)
            .arg(file)
            .env_clear()
            .envs(environment(
                &self.server,
                &ready.host,
                &ready.addresses,
                &ready.desk,
                &self.database,
                "keel-dump",
                SESSION,
            ))
            .env(PASSWORD, self.server.password.expose())
            .current_dir(ready.desk.home());
        command
    }
}

fn environment(
    server: &Server,
    host: &str,
    addresses: &[IpAddr],
    desk: &Desk,
    database: &str,
    application: &str,
    session: &str,
) -> Vec<(&'static str, OsString)> {
    let home = desk.home();
    let names = vec![host; addresses.len()].join(",");
    let addresses: Vec<String> = addresses.iter().map(IpAddr::to_string).collect();
    let mode = match server.tls {
        Tls::Verify { .. } => "verify-full",
        Tls::Off => "disable",
    };
    let mut environment: Vec<(&'static str, OsString)> = vec![
        ("PGHOST", names.into()),
        ("PGHOSTADDR", addresses.join(",").into()),
        ("PGPORT", server.port.to_string().into()),
        ("PGUSER", server.login.as_str().into()),
        ("PGDATABASE", database.into()),
        ("PGSSLMODE", mode.into()),
        ("PGGSSENCMODE", "disable".into()),
        ("PGREQUIREAUTH", METHODS.into()),
        ("PGCONNECT_TIMEOUT", "5".into()),
        ("PGAPPNAME", application.into()),
        ("PGOPTIONS", session.into()),
        ("LC_ALL", "C".into()),
        ("HOME", home.into()),
        ("PGSYSCONFDIR", home.into()),
    ];
    for (variable, file) in [
        ("PGSERVICEFILE", "pg_service.conf"),
        ("PGPASSFILE", "pgpass"),
        ("PGSSLCERT", "client.crt"),
        ("PGSSLCRL", "root.crl"),
    ] {
        environment.push((variable, home.join(file).into()));
    }
    if let Some(roots) = desk.roots() {
        environment.push(("PGSSLROOTCERT", roots.into()));
    }
    environment
}

fn roomy(free: Free, file: &Path) -> Result<()> {
    let left = free(file).map_err(|source| local(file, &source))?;
    if left >= RESERVE {
        return Ok(());
    }
    Err(error::failure(
        DUMP_SPACE,
        format!(
            "{left} bytes are free where {} lies, and a dump leaves at least {RESERVE}",
            file.display()
        ),
    ))
}

fn time_for(base: Duration, size: u64) -> Duration {
    base.saturating_add(Duration::from_secs(size / RATE))
        .min(LONGEST)
}

fn late(tool: &Tool, time: Duration, size: u64) -> KeelError {
    error::failure(
        tool.timeout,
        format!(
            "{} min for a database of {} MiB",
            time.as_secs().div_ceil(60),
            size.div_ceil(1024 * 1024)
        ),
    )
}

#[cfg(test)]
mod tests;
