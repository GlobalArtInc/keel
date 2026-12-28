use std::collections::HashMap;
use std::future::Future;
use std::panic::AssertUnwindSafe;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use keel_sdk::Result;
use keel_sdk::async_trait::async_trait;
use keel_sdk::futures::FutureExt;
use tokio::sync::{Mutex as Exclusive, MutexGuard, Semaphore, oneshot};

use crate::api::{
    Access, ClientHost, Database, DbClient, Dropped, Login, NewLogin, Owned, Password, Probe,
    Readable, Server, ServerKind, Shape, Size, Withdrawn,
};
use crate::dump::{Back, Extension, Facts, Finished, Gauge, Lacking, Opened};
use crate::error::{self, BUSY, CONNECT, INTERNAL, LOST, TIMEOUT, UNSUPPORTED};
use crate::postgres::Claim;
use crate::{mariadb, network, postgres};

const PER_SERVER: usize = 4;
const SHORT: Duration = Duration::from_secs(60);
const LONG: Duration = Duration::from_secs(660);
const WAIT: Duration = Duration::from_secs(30);
const PATIENT: Duration = Duration::from_secs(600);
const SETTLE: Duration = Duration::from_secs(30);

tokio::task_local! {
    static TRACKED: Arc<Tracked>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Backend {
    Postgres { pid: i32, started: i64 },
    Mariadb { id: u64, since: Instant },
}

#[derive(Default)]
pub(crate) struct Tracked {
    open: Mutex<Vec<(u64, Backend)>>,
    next: AtomicU64,
}

impl Tracked {
    fn open(&self) -> Vec<Backend> {
        self.open
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .map(|(_, backend)| *backend)
            .collect()
    }
}

pub(crate) struct Ticket(Option<(Arc<Tracked>, u64)>);

pub(crate) fn track(backend: Backend) -> Ticket {
    let tracked = TRACKED.try_with(Arc::clone).ok();
    Ticket(tracked.map(|tracked| {
        let id = tracked.next.fetch_add(1, Ordering::Relaxed);
        tracked
            .open
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push((id, backend));
        (tracked, id)
    }))
}

impl Ticket {
    pub(crate) fn stamp(&self) {
        if let Some((tracked, id)) = &self.0 {
            let mut open = tracked.open.lock().unwrap_or_else(PoisonError::into_inner);
            for (open, backend) in open.iter_mut() {
                if open == id
                    && let Backend::Mariadb { since, .. } = backend
                {
                    *since = Instant::now();
                }
            }
        }
    }

    pub(crate) fn release(self) {
        if let Some((tracked, id)) = self.0 {
            tracked
                .open
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .retain(|(open, _)| *open != id);
        }
    }
}

struct Gate {
    permits: Semaphore,
    changes: Exclusive<()>,
}

type Gates = Arc<Mutex<HashMap<String, Arc<Gate>>>>;

struct Held {
    gates: Gates,
    key: String,
    gate: Option<Arc<Gate>>,
}

impl Held {
    fn gate(&self) -> Result<&Gate> {
        self.gate
            .as_deref()
            .ok_or_else(|| error::failure(INTERNAL, "the connection gate was released"))
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        let mut gates = self.gates.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(gate) = self.gate.take()
            && Arc::strong_count(&gate) == 2
        {
            gates.remove(&self.key);
        }
    }
}

#[derive(Clone, Copy)]
enum Kind {
    Read,
    Change,
}

struct Patience {
    wait: Duration,
    halt: Option<oneshot::Receiver<()>>,
}

impl Patience {
    async fn turn(self, changes: &Exclusive<()>) -> Result<MutexGuard<'_, ()>> {
        let Self { wait, halt } = self;
        let halted = async move {
            match halt {
                Some(halt) => {
                    let _ = halt.await;
                }
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            biased;
            () = halted => Err(error::failure(
                BUSY,
                "the wait for another change on this server was stopped",
            )),
            taken = tokio::time::timeout(wait, changes.lock()) => taken.map_err(|_| {
                error::failure(
                    BUSY,
                    format!(
                        "another change on this server did not finish within {} seconds",
                        wait.as_secs()
                    ),
                )
            }),
        }
    }
}

pub(crate) struct Client {
    gates: Gates,
    per_server: usize,
    short: Duration,
    long: Duration,
    wait: Duration,
    patient: Duration,
}

impl Default for Client {
    fn default() -> Self {
        Self::with_limits(PER_SERVER, SHORT, LONG, WAIT)
    }
}

impl Client {
    pub(crate) fn with_limits(
        per_server: usize,
        short: Duration,
        long: Duration,
        wait: Duration,
    ) -> Self {
        Self {
            gates: Arc::new(Mutex::new(HashMap::new())),
            per_server,
            short,
            long,
            wait,
            patient: PATIENT,
        }
    }

    fn hold(&self, server: &Server) -> Result<Held> {
        let key = network::server_key(server)?;
        let mut gates = self.gates.lock().unwrap_or_else(PoisonError::into_inner);
        let gate = Arc::clone(gates.entry(key.clone()).or_insert_with(|| {
            Arc::new(Gate {
                permits: Semaphore::new(self.per_server),
                changes: Exclusive::new(()),
            })
        }));
        Ok(Held {
            gates: Arc::clone(&self.gates),
            key,
            gate: Some(gate),
        })
    }

    #[cfg(test)]
    fn gate_count(&self) -> usize {
        self.gates
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .len()
    }

    pub(crate) async fn read<T, F, W>(&self, server: &Server, work: W) -> Result<T>
    where
        T: Send + 'static,
        F: Future<Output = Result<T>> + Send + 'static,
        W: FnOnce(Server) -> F + Send + 'static,
    {
        self.within(server, self.short, Kind::Read, self.wait(), work)
            .await
    }

    pub(crate) async fn change<T, F, W>(&self, server: &Server, work: W) -> Result<T>
    where
        T: Send + 'static,
        F: Future<Output = Result<T>> + Send + 'static,
        W: FnOnce(Server) -> F + Send + 'static,
    {
        self.within(server, self.short, Kind::Change, self.wait(), work)
            .await
    }

    pub(crate) async fn change_long<T, F, W>(&self, server: &Server, work: W) -> Result<T>
    where
        T: Send + 'static,
        F: Future<Output = Result<T>> + Send + 'static,
        W: FnOnce(Server) -> F + Send + 'static,
    {
        self.within(server, self.long, Kind::Change, self.wait(), work)
            .await
    }

    pub(crate) async fn change_patiently<T, F, W>(
        &self,
        server: &Server,
        halt: oneshot::Receiver<()>,
        work: W,
    ) -> Result<T>
    where
        T: Send + 'static,
        F: Future<Output = Result<T>> + Send + 'static,
        W: FnOnce(Server) -> F + Send + 'static,
    {
        let patience = Patience {
            wait: self.patient,
            halt: Some(halt),
        };
        self.within(server, self.long, Kind::Change, patience, work)
            .await
    }

    fn wait(&self) -> Patience {
        Patience {
            wait: self.wait,
            halt: None,
        }
    }

    async fn within<T, F, W>(
        &self,
        server: &Server,
        overall: Duration,
        kind: Kind,
        patience: Patience,
        work: W,
    ) -> Result<T>
    where
        T: Send + 'static,
        F: Future<Output = Result<T>> + Send + 'static,
        W: FnOnce(Server) -> F + Send + 'static,
    {
        let held = self.hold(server)?;
        let server = server.clone();
        let (answer, answered) = oneshot::channel();
        tokio::spawn(async move {
            let gate = match held.gate() {
                Ok(gate) => gate,
                Err(failure) => {
                    let _ = answer.send(Err(failure));
                    return;
                }
            };
            let change = match kind {
                Kind::Read => None,
                Kind::Change => match patience.turn(&gate.changes).await {
                    Ok(guard) => Some(guard),
                    Err(failure) => {
                        let _ = answer.send(Err(failure));
                        return;
                    }
                },
            };
            let tracked = Arc::new(Tracked::default());
            let target = server.clone();
            let bounded = async move {
                let _permit = gate
                    .permits
                    .acquire()
                    .await
                    .map_err(|_| error::failure(INTERNAL, "the connection gate was closed"))?;
                work(target).await
            };
            let outcome = AssertUnwindSafe(
                TRACKED.scope(Arc::clone(&tracked), tokio::time::timeout(overall, bounded)),
            )
            .catch_unwind()
            .await;
            let (result, cut) = match outcome {
                Ok(Ok(result)) => (result, false),
                Ok(Err(_)) => (
                    Err(error::failure(
                        TIMEOUT,
                        format!(
                            "the operation did not finish within {} seconds",
                            overall.as_secs()
                        ),
                    )),
                    true,
                ),
                Err(_) => (
                    Err(error::failure(INTERNAL, "the database operation panicked")),
                    true,
                ),
            };
            let _ = answer.send(lost(result, &tracked));
            if cut && change.is_some() {
                settle(&server, &tracked, overall).await;
            }
            drop(change);
            drop(held);
        });
        answered
            .await
            .map_err(|_| error::failure(INTERNAL, "the database operation was cancelled"))?
    }
}

fn lost<T>(result: Result<T>, tracked: &Tracked) -> Result<T> {
    match result {
        Err(failure) if failure.key() == CONNECT && tracked.next.load(Ordering::Relaxed) > 0 => {
            Err(error::failure(LOST, error::detail(&failure)))
        }
        other => other,
    }
}

async fn settle(server: &Server, tracked: &Tracked, overall: Duration) {
    let open = tracked.open();
    if open.is_empty() {
        return;
    }
    let ended = tokio::time::timeout(SETTLE, async {
        for backend in open {
            match backend {
                Backend::Postgres { pid, started } => postgres::end(server, pid, started).await?,
                Backend::Mariadb { id, since } => mariadb::end(server, id, since).await?,
            }
        }
        Ok::<(), keel_sdk::KeelError>(())
    })
    .await;
    let failure = match ended {
        Ok(Ok(())) => return,
        Ok(Err(failure)) => failure,
        Err(_) => error::failure(
            TIMEOUT,
            "the session cut by the time limit could not be ended in time",
        ),
    };
    tracing::warn!(
        error = %failure,
        "a cut change may still run on the database server; further changes wait for its limit"
    );
    tokio::time::sleep(overall).await;
}

#[async_trait]
impl Gauge for Client {
    async fn gauge(&self, server: &Server, database: &str) -> Result<Facts> {
        let database = database.to_owned();
        self.read(server, move |server| async move {
            postgres::gauge(&server, &database).await
        })
        .await
    }
}

#[async_trait]
impl Back for Client {
    async fn open(
        &self,
        server: &Server,
        claim: &Claim,
        shape: Option<Shape>,
        source: &str,
    ) -> Result<Opened> {
        let (claim, source) = (claim.clone(), source.to_owned());
        self.change_long(server, move |server| async move {
            postgres::open(&server, &claim, shape, &source).await
        })
        .await
    }

    async fn lacking(
        &self,
        server: &Server,
        claim: &Claim,
        extensions: &[Extension],
    ) -> Result<Lacking> {
        let (claim, extensions) = (claim.clone(), extensions.to_vec());
        self.change_long(server, move |server| async move {
            postgres::lacking(&server, &claim, &extensions).await
        })
        .await
    }

    async fn admit(
        &self,
        server: &Server,
        claim: &Claim,
        password: &Password,
        lifetime: Duration,
    ) -> Result<()> {
        let (claim, password) = (claim.clone(), password.clone());
        self.change_long(server, move |server| async move {
            postgres::admit(&server, &claim, &password, lifetime).await
        })
        .await
    }

    async fn confirm(&self, server: &Server, claim: &Claim) -> Result<()> {
        let claim = claim.clone();
        self.read(server, move |server| async move {
            postgres::confirm(&server, &claim).await
        })
        .await
    }

    async fn finish(
        &self,
        server: &Server,
        claim: &Claim,
        owner: Option<&str>,
        halt: oneshot::Receiver<()>,
    ) -> Result<Finished> {
        let (claim, owner) = (claim.clone(), owner.map(str::to_owned));
        self.change_patiently(server, halt, move |server| async move {
            postgres::finish(&server, &claim, owner.as_deref()).await
        })
        .await
    }

    async fn withdraw(&self, server: &Server, claim: &Claim) -> Result<Withdrawn> {
        let claim = claim.clone();
        self.change_long(server, move |server| async move {
            postgres::withdraw(&server, &claim).await
        })
        .await
    }
}

#[async_trait]
impl DbClient for Client {
    async fn probe(&self, server: &Server) -> Result<Probe> {
        self.read(server, |server| async move {
            match server.kind {
                ServerKind::Postgresql => postgres::probe(&server).await,
                ServerKind::Mariadb => mariadb::probe(&server).await,
            }
        })
        .await
    }

    async fn databases(&self, server: &Server) -> Result<Vec<Database>> {
        self.read(server, |server| async move {
            match server.kind {
                ServerKind::Postgresql => postgres::databases(&server).await,
                ServerKind::Mariadb => mariadb::databases(&server).await,
            }
        })
        .await
    }

    async fn logins(&self, server: &Server) -> Result<Vec<Login>> {
        self.read(server, |server| async move {
            match server.kind {
                ServerKind::Postgresql => postgres::logins(&server).await,
                ServerKind::Mariadb => mariadb::logins(&server).await,
            }
        })
        .await
    }

    async fn sizes(&self, server: &Server) -> Result<Vec<Size>> {
        self.read(server, |server| async move {
            match server.kind {
                ServerKind::Postgresql => postgres::sizes(&server).await,
                ServerKind::Mariadb => mariadb::sizes(&server).await,
            }
        })
        .await
    }

    async fn readable(&self, server: &Server, database: &str) -> Result<Readable> {
        if server.kind != ServerKind::Postgresql {
            return Err(error::failure(
                UNSUPPORTED,
                "only the rights on a PostgreSQL database are read",
            ));
        }
        let database = database.to_owned();
        self.read(server, move |server| async move {
            postgres::readable(&server, &database).await
        })
        .await
    }

    async fn create_database(&self, server: &Server, name: &str) -> Result<()> {
        let name = name.to_owned();
        self.change_long(server, move |server| async move {
            match server.kind {
                ServerKind::Postgresql => postgres::create_database(&server, &name).await,
                ServerKind::Mariadb => mariadb::create_database(&server, &name).await,
            }
        })
        .await
    }

    async fn drop_database(
        &self,
        server: &Server,
        name: &str,
        owner: Option<&str>,
    ) -> Result<Dropped> {
        let name = name.to_owned();
        let owner = owner.map(str::to_owned);
        self.change_long(server, move |server| async move {
            match server.kind {
                ServerKind::Postgresql => {
                    postgres::drop_database(&server, &name, owner.as_deref()).await
                }
                ServerKind::Mariadb => {
                    mariadb::drop_database(&server, &name, owner.as_deref()).await
                }
            }
        })
        .await
    }

    async fn create_login(&self, server: &Server, login: &NewLogin) -> Result<()> {
        let login = login.clone();
        self.change(server, move |server| async move {
            match server.kind {
                ServerKind::Postgresql => postgres::create_login(&server, &login).await,
                ServerKind::Mariadb => mariadb::create_login(&server, &login).await,
            }
        })
        .await
    }

    async fn set_password(&self, server: &Server, login: &str, password: &Password) -> Result<()> {
        let login = login.to_owned();
        let password = password.clone();
        self.change(server, move |server| async move {
            match server.kind {
                ServerKind::Postgresql => postgres::set_password(&server, &login, &password).await,
                ServerKind::Mariadb => mariadb::set_password(&server, &login, &password).await,
            }
        })
        .await
    }

    async fn lock_login(&self, server: &Server, login: &str) -> Result<()> {
        let login = login.to_owned();
        self.change(server, move |server| async move {
            match server.kind {
                ServerKind::Postgresql => postgres::set_locked(&server, &login, true).await,
                ServerKind::Mariadb => mariadb::set_locked(&server, &login, true).await,
            }
        })
        .await
    }

    async fn unlock_login(&self, server: &Server, login: &str) -> Result<()> {
        let login = login.to_owned();
        self.change(server, move |server| async move {
            match server.kind {
                ServerKind::Postgresql => postgres::set_locked(&server, &login, false).await,
                ServerKind::Mariadb => mariadb::set_locked(&server, &login, false).await,
            }
        })
        .await
    }

    async fn drop_login(&self, server: &Server, login: &str) -> Result<()> {
        let login = login.to_owned();
        self.change(server, move |server| async move {
            match server.kind {
                ServerKind::Postgresql => postgres::drop_login(&server, &login).await,
                ServerKind::Mariadb => mariadb::drop_login(&server, &login).await,
            }
        })
        .await
    }

    async fn owned_by(&self, server: &Server, login: &str) -> Result<Vec<Owned>> {
        let login = login.to_owned();
        self.read(server, move |server| async move {
            match server.kind {
                ServerKind::Postgresql => postgres::owned_by(&server, &login).await,
                ServerKind::Mariadb => mariadb::owned_by(&server, &login).await,
            }
        })
        .await
    }

    async fn set_access(&self, server: &Server, access: &Access) -> Result<()> {
        let access = access.clone();
        self.change_long(server, move |server| async move {
            match server.kind {
                ServerKind::Postgresql => postgres::set_access(&server, &access).await,
                ServerKind::Mariadb => mariadb::set_access(&server, &access).await,
            }
        })
        .await
    }

    async fn set_hosts(&self, server: &Server, login: &str, hosts: &[ClientHost]) -> Result<()> {
        if server.kind == ServerKind::Postgresql {
            return Err(error::failure(
                UNSUPPORTED,
                "a PostgreSQL login has no client addresses",
            ));
        }
        let login = login.to_owned();
        let hosts = hosts.to_vec();
        self.change(server, move |server| async move {
            mariadb::set_hosts(&server, &login, &hosts).await
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use tokio::sync::oneshot;

    use super::*;
    use crate::api::Tls;

    fn server(host: &str) -> Server {
        Server {
            kind: ServerKind::Postgresql,
            host: host.to_owned(),
            port: 5432,
            socket: None,
            login: "panel".to_owned(),
            password: Password::new("x"),
            maintenance_db: "postgres".to_owned(),
            tls: Tls::Off,
        }
    }

    fn limited(per_server: usize, wait: Duration) -> Client {
        Client::with_limits(
            per_server,
            Duration::from_secs(10),
            Duration::from_secs(10),
            wait,
        )
    }

    #[tokio::test]
    async fn a_connection_lost_after_a_session_opened_is_told_from_one_never_made() {
        let client = limited(1, Duration::from_secs(1));
        let target = server("db");
        let never = client
            .change(&target, |_| async move {
                Err::<(), _>(error::failure(CONNECT, "refused"))
            })
            .await
            .unwrap_err();
        assert_eq!(never.key(), CONNECT);
        let lost = client
            .change(&target, |_| async move {
                track(Backend::Postgres { pid: 1, started: 0 }).release();
                Err::<(), _>(error::failure(CONNECT, "reset by peer"))
            })
            .await
            .unwrap_err();
        assert_eq!(lost.key(), LOST);
        assert_eq!(error::detail(&lost), "reset by peer");
    }

    #[tokio::test]
    async fn a_dropped_caller_does_not_cut_the_operation_short() {
        let client = Client::default();
        let (done, finished) = oneshot::channel();
        let target = server("db");
        let call = client.change(&target, move |_| async move {
            tokio::time::sleep(Duration::from_millis(100)).await;
            done.send(())
                .map_err(|_| error::failure(INTERNAL, "gone"))?;
            Ok(())
        });
        assert!(
            tokio::time::timeout(Duration::from_millis(10), call)
                .await
                .is_err()
        );
        tokio::time::timeout(Duration::from_secs(5), finished)
            .await
            .expect("the operation finished on its own")
            .expect("the operation reported");
    }

    #[tokio::test]
    async fn one_server_gets_at_most_its_share_of_connections_at_once_in_any_spelling() {
        let client = Arc::new(limited(2, Duration::from_secs(10)));
        let active = Arc::new(AtomicUsize::new(0));
        let peak = Arc::new(AtomicUsize::new(0));
        let mut calls = Vec::new();
        for host in ["::1", "0:0:0:0:0:0:0:1", "::1", "0::1", "::0:1"] {
            let client = Arc::clone(&client);
            let (active, peak) = (Arc::clone(&active), Arc::clone(&peak));
            calls.push(tokio::spawn(async move {
                client
                    .read(&server(host), move |_| async move {
                        let now = active.fetch_add(1, Ordering::SeqCst) + 1;
                        peak.fetch_max(now, Ordering::SeqCst);
                        tokio::time::sleep(Duration::from_millis(30)).await;
                        active.fetch_sub(1, Ordering::SeqCst);
                        Ok(())
                    })
                    .await
            }));
        }
        for call in calls {
            call.await.unwrap().unwrap();
        }
        assert_eq!(peak.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn changes_on_one_server_run_one_at_a_time_while_reads_run_beside_them() {
        let client = Arc::new(limited(4, Duration::from_secs(10)));
        let changing = Arc::new(AtomicUsize::new(0));
        let peak = Arc::new(AtomicUsize::new(0));
        let read_during_change = Arc::new(AtomicUsize::new(0));
        let mut calls = Vec::new();
        for _ in 0..3 {
            let client = Arc::clone(&client);
            let (changing, peak) = (Arc::clone(&changing), Arc::clone(&peak));
            calls.push(tokio::spawn(async move {
                client
                    .change(&server("db"), move |_| async move {
                        let now = changing.fetch_add(1, Ordering::SeqCst) + 1;
                        peak.fetch_max(now, Ordering::SeqCst);
                        tokio::time::sleep(Duration::from_millis(40)).await;
                        changing.fetch_sub(1, Ordering::SeqCst);
                        Ok(())
                    })
                    .await
            }));
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
        let seen = {
            let (changing, seen) = (Arc::clone(&changing), Arc::clone(&read_during_change));
            client
                .read(&server("db"), move |_| async move {
                    seen.store(changing.load(Ordering::SeqCst), Ordering::SeqCst);
                    Ok(())
                })
                .await
        };
        seen.unwrap();
        for call in calls {
            call.await.unwrap().unwrap();
        }
        assert_eq!(peak.load(Ordering::SeqCst), 1);
        assert_eq!(read_during_change.load(Ordering::SeqCst), 1);
        let other = client.change(&server("other"), |_| async { Ok(()) }).await;
        other.unwrap();
    }

    #[tokio::test]
    async fn a_change_waits_for_the_lock_within_its_bound_and_the_wait_is_not_its_time() {
        let client = Arc::new(Client::with_limits(
            4,
            Duration::from_millis(300),
            Duration::from_millis(300),
            Duration::from_millis(400),
        ));
        let first = {
            let client = Arc::clone(&client);
            tokio::spawn(async move {
                client
                    .change(&server("db"), |_| async {
                        tokio::time::sleep(Duration::from_millis(250)).await;
                        Ok(())
                    })
                    .await
            })
        };
        tokio::time::sleep(Duration::from_millis(20)).await;
        client
            .change(&server("db"), |_| async {
                tokio::time::sleep(Duration::from_millis(200)).await;
                Ok(())
            })
            .await
            .expect("the wait for the lock is not counted in the time limit");
        first.await.unwrap().unwrap();
        let blocked = Arc::new(Client::with_limits(
            4,
            Duration::from_secs(5),
            Duration::from_secs(5),
            Duration::from_millis(50),
        ));
        let long = {
            let blocked = Arc::clone(&blocked);
            tokio::spawn(async move {
                blocked
                    .change(&server("db"), |_| async {
                        tokio::time::sleep(Duration::from_millis(300)).await;
                        Ok(())
                    })
                    .await
            })
        };
        tokio::time::sleep(Duration::from_millis(20)).await;
        let busy = blocked
            .change(&server("db"), |_| async { Ok(()) })
            .await
            .unwrap_err();
        assert_eq!(busy.key(), BUSY);
        long.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn a_patient_change_outwaits_the_others_and_is_halted_only_while_it_waits() {
        let client = Arc::new(Client {
            patient: Duration::from_secs(20),
            ..limited(4, Duration::from_millis(20))
        });
        let target = server("db");
        let hold = async |time: Duration| {
            let (client, target) = (Arc::clone(&client), target.clone());
            let (begin, begun) = oneshot::channel();
            let held = tokio::spawn(async move {
                client
                    .change(&target, move |_| async move {
                        let _ = begin.send(());
                        tokio::time::sleep(time).await;
                        Ok(())
                    })
                    .await
            });
            begun.await.expect("the other change began");
            [held]
        };
        let [held] = hold(Duration::from_millis(100)).await;
        let (halt, asked) = oneshot::channel();
        let (begin, begun) = oneshot::channel();
        let patient = client.change_patiently(&target, asked, move |_| async move {
            let _ = begin.send(());
            tokio::time::sleep(Duration::from_millis(50)).await;
            Ok(())
        });
        let late = async {
            begun.await.expect("the patient change began");
            drop(halt);
        };
        let (done, ()) = tokio::join!(patient, late);
        done.expect("a change that began is not halted");
        held.await.unwrap().unwrap();

        let [held] = hold(Duration::from_secs(2)).await;
        let (halt, asked) = oneshot::channel();
        let waiting = client.change_patiently(&target, asked, |_| async { Ok(()) });
        let (halted, ()) = tokio::join!(waiting, async { drop(halt) });
        assert_eq!(halted.unwrap_err().key(), BUSY);
        assert!(!held.is_finished());
        held.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn an_operation_past_its_overall_limit_fails_with_a_timeout_and_a_long_one_gets_more() {
        let client = Client::with_limits(
            1,
            Duration::from_millis(50),
            Duration::from_secs(5),
            Duration::from_secs(5),
        );
        let error = client
            .read(&server("db"), |_| async {
                tokio::time::sleep(Duration::from_millis(300)).await;
                Ok(())
            })
            .await
            .unwrap_err();
        assert_eq!(error.key(), TIMEOUT);
        client
            .change_long(&server("db"), |_| async {
                tokio::time::sleep(Duration::from_millis(300)).await;
                Ok(())
            })
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn a_gate_goes_away_with_its_last_holder_and_a_bad_host_never_gets_one() {
        let client = limited(4, Duration::from_secs(5));
        let refused = client
            .read(&server("db host"), |_| async { Ok(()) })
            .await
            .unwrap_err();
        assert_eq!(refused.key(), "dbclient.error.host");
        assert_eq!(client.gate_count(), 0);
        let (release, released) = oneshot::channel::<()>();
        let target = server("db");
        let call = client.change(&target, move |_| async move {
            released.await.map_err(|_| error::failure(INTERNAL, "gone"))
        });
        let watch = async {
            tokio::time::sleep(Duration::from_millis(20)).await;
            let during = client.gate_count();
            release.send(()).unwrap();
            during
        };
        let (outcome, during) = tokio::join!(call, watch);
        outcome.unwrap();
        assert_eq!(during, 1);
        for _ in 0..50 {
            if client.gate_count() == 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(client.gate_count(), 0);
    }

    #[tokio::test]
    async fn a_postgresql_login_has_no_client_addresses_to_set() {
        let hosts = [ClientHost::parse("%").unwrap()];
        let error = Client::default()
            .set_hosts(&server("db"), "shop", &hosts)
            .await
            .unwrap_err();
        assert_eq!(error.key(), UNSUPPORTED);
    }
}
