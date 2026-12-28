use std::ffi::OsString;
use std::future::Future;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::pin::{Pin, pin};
use std::sync::Arc;
use std::time::Duration;

use keel_sdk::async_trait::async_trait;
use keel_sdk::futures::FutureExt;
use keel_sdk::{KeelError, Result};
use rand::TryRng;
use rand::rngs::SysRng;
use tokio::process::Command;
use tokio::sync::{OwnedSemaphorePermit, oneshot};
use zeroize::Zeroizing;

use super::fault::{self, RESTORE};
use super::files::{self, Desk, blocking, local};
use super::process::{Ended, Running, heard, kept};
use super::program::{Program, Programs};
use super::toc::{Extension, Toc};
use super::{
    BASE, Gauge, PASSWORD, SESSION, SYSTEM_ROOTS, Slots, environment, halted, late, remote,
    time_for,
};
use crate::api::{DbReturns, Password, Return, Returned, Server, Shape, Watch, Withdrawn};
use crate::error::{
    self, INTERNAL, RESTORE_FAILED, RESTORE_FILE, RESTORE_STOPPED, RESTORE_TIMEOUT, RESTORE_VERSION,
};
use crate::name::postgres_identifier as ident;
use crate::network;
use crate::postgres::Claim;

const FLAGS: [&str; 6] = [
    "--format=custom",
    "--no-owner",
    "--no-privileges",
    "--no-tablespaces",
    "--no-password",
    "--verbose",
];
const STRICT: &str = "--exit-on-error";
const ALIVE: &str = "-c tcp_keepalives_idle=60 -c tcp_keepalives_interval=15";
const TRANSACTION_TIMEOUT: u32 = 17;
const TOO_NEW: &str = "unsupported version";
const SPARE_LIFETIME: Duration = Duration::from_secs(60 * 60);
const SECRET: usize = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Opened {
    Empty,
    Restored,
}

pub(crate) struct Lacking {
    pub(crate) extensions: Vec<Extension>,
    pub(crate) schemas: Vec<String>,
}

pub(crate) struct Finished {
    pub(crate) login_left: Option<String>,
    pub(crate) handover: Vec<String>,
}

#[async_trait]
pub(crate) trait Back: Gauge {
    async fn open(
        &self,
        server: &Server,
        claim: &Claim,
        shape: Option<Shape>,
        source: &str,
    ) -> Result<Opened>;
    async fn lacking(
        &self,
        server: &Server,
        claim: &Claim,
        extensions: &[Extension],
    ) -> Result<Lacking>;
    async fn admit(
        &self,
        server: &Server,
        claim: &Claim,
        password: &Password,
        lifetime: Duration,
    ) -> Result<()>;
    async fn confirm(&self, server: &Server, claim: &Claim) -> Result<()>;
    async fn finish(
        &self,
        server: &Server,
        claim: &Claim,
        owner: Option<&str>,
        halt: oneshot::Receiver<()>,
    ) -> Result<Finished>;
    async fn withdraw(&self, server: &Server, claim: &Claim) -> Result<Withdrawn>;
}

#[derive(Clone)]
pub(crate) struct Returns {
    back: Arc<dyn Back>,
    programs: Programs,
    roots: PathBuf,
    slots: Arc<Slots>,
    base: Duration,
}

struct Errand {
    returns: Returns,
    server: Server,
    claim: Claim,
    what: Return,
}

struct Ready {
    program: Program,
    major: u32,
    toc: Toc,
    extensions: Vec<Extension>,
    size: u64,
    host: String,
    addresses: Vec<IpAddr>,
    desk: Desk,
    _slots: [OwnedSemaphorePermit; 2],
}

impl Returns {
    pub(crate) fn new(back: Arc<dyn Back>) -> Self {
        Self {
            back,
            programs: Programs::default(),
            roots: PathBuf::from(SYSTEM_ROOTS),
            slots: Arc::default(),
            base: BASE,
        }
    }

    async fn turn(&self, id: &str) -> Result<OwnedSemaphorePermit> {
        self.slots.turn(format!("the return {id}")).await
    }
}

#[async_trait]
impl DbReturns for Returns {
    async fn put_back(&self, server: &Server, what: &Return, watch: Watch) -> Result<Returned> {
        remote(server)?;
        if !what.file.is_absolute() {
            return Err(error::failure(
                INTERNAL,
                "the file of a copy is named by its whole path",
            ));
        }
        let errand = Errand {
            returns: self.clone(),
            server: server.clone(),
            claim: Claim::new(server, &what.id, &what.database)?,
            what: what.clone(),
        };
        let (mut answer, answered) = oneshot::channel();
        tokio::spawn(async move {
            let outcome = {
                let halted = pin!(halted(&mut answer, &watch));
                errand.run(halted).await
            };
            if answer.send(outcome).is_err() {
                tracing::warn!("nobody waits for the return of a database any more");
            }
        });
        answered
            .await
            .map_err(|_| error::failure(INTERNAL, "the return ended without an answer"))?
    }

    async fn withdraw(&self, server: &Server, id: &str, database: &str) -> Result<Withdrawn> {
        remote(server)?;
        let claim = Claim::new(server, id, database)?;
        let _turn = self.turn(id).await?;
        self.back.withdraw(server, &claim).await
    }
}

fn stopped() -> KeelError {
    error::failure(RESTORE_STOPPED, "it was asked to stop")
}

fn unless<H: Future<Output = ()>>(halted: Pin<&mut H>) -> Result<()> {
    match halted.now_or_never() {
        Some(()) => Err(stopped()),
        None => Ok(()),
    }
}

impl Errand {
    async fn run<H>(self, mut halted: Pin<&mut H>) -> Result<Returned>
    where
        H: Future<Output = ()> + Send,
    {
        let ready = async {
            let turn = self.returns.turn(&self.what.id).await?;
            Ok::<_, KeelError>((turn, self.ready().await?))
        };
        let (_turn, ready) = tokio::select! {
            biased;
            () = halted.as_mut() => return Err(stopped()),
            ready = ready => ready?,
        };
        unless(halted.as_mut())?;
        let opened = self
            .returns
            .back
            .open(
                &self.server,
                &self.claim,
                self.what.shape.clone(),
                &self.what.source,
            )
            .await?;
        if opened == Opened::Empty
            && let Some(waiting) = self.filled(&ready, halted.as_mut()).await?
        {
            return Ok(waiting);
        }
        unless(halted.as_mut())?;
        let finished = self.finished(halted).await?;
        Ok(Returned::Done {
            left_out: ready.toc.left_out(),
            login_left: finished.login_left,
            handover: finished.handover,
        })
    }

    async fn filled<H>(&self, ready: &Ready, mut halted: Pin<&mut H>) -> Result<Option<Returned>>
    where
        H: Future<Output = ()> + Send,
    {
        let (back, server, claim) = (&self.returns.back, &self.server, &self.claim);
        unless(halted.as_mut())?;
        let lacking = back.lacking(server, claim, &ready.extensions).await?;
        if !lacking.extensions.is_empty() {
            return Ok(Some(self.waiting(&lacking.extensions)));
        }
        let list = ready.toc.chosen(ready.major, &lacking.schemas);
        let list = ready.desk.write("use", &list)?;
        let time = time_for(self.returns.base, ready.size);
        let password = one_time()?;
        unless(halted.as_mut())?;
        back.admit(
            server,
            claim,
            &password,
            time.saturating_add(SPARE_LIFETIME),
        )
        .await?;
        let guest = Server {
            login: claim.login.clone(),
            password,
            ..server.clone()
        };
        self.fill(ready, &guest, &list, time, halted).await?;
        back.confirm(server, claim).await?;
        Ok(None)
    }

    async fn finished<H>(&self, halted: Pin<&mut H>) -> Result<Finished>
    where
        H: Future<Output = ()> + Send,
    {
        let (halt, asked) = oneshot::channel();
        let owner = self.what.owner.as_deref();
        let back = &self.returns.back;
        let mut finishing = pin!(back.finish(&self.server, &self.claim, owner, asked));
        tokio::select! {
            biased;
            finished = finishing.as_mut() => return finished,
            () = halted => drop(halt),
        }
        finishing.await.map_err(|failure| {
            tracing::warn!(database = %self.claim.database, error = %failure, "a return was stopped before its end");
            stopped()
        })
    }

    async fn ready(&self) -> Result<Ready> {
        let programs = self.returns.programs.clone();
        let program = blocking(move || programs.newest(&RESTORE)).await?;
        let slots = self.returns.slots.take(&self.server).await?;
        let held = files::weigh(&self.what.file).await?;
        if held.sha256 != self.what.sha256 {
            return Err(error::failure(
                RESTORE_FILE,
                format!(
                    "its SHA-256 is {}, and {} was expected",
                    held.sha256,
                    error::clip(&self.what.sha256)
                ),
            ));
        }
        let (tls, roots) = (self.server.tls.clone(), self.returns.roots.clone());
        let desk = blocking(move || Desk::open(&tls, &roots)).await?;
        let listed = self
            .offline(&program, &desk, &["--list".into()], "toc")
            .await?;
        let mut toc = Toc::parse(&listed)?;
        let extensions = self.extensions(&program, &desk, &mut toc).await?;
        let gauged = self
            .returns
            .back
            .gauge(&self.server, &self.server.maintenance_db)
            .await?;
        if gauged.major < self.what.major {
            return Err(error::failure(
                RESTORE_VERSION,
                format!(
                    "the copy was made from PostgreSQL {}, and the server runs {}",
                    self.what.major, gauged.major
                ),
            ));
        }
        let (host, addresses) = network::checked(&self.server).await?;
        let known = self.what.shape.as_ref().and_then(|shape| shape.size_bytes);
        Ok(Ready {
            program,
            major: gauged.major,
            toc,
            extensions,
            size: known.unwrap_or(0).max(held.bytes),
            host,
            addresses,
            desk,
            _slots: slots,
        })
    }

    async fn extensions(
        &self,
        program: &Program,
        desk: &Desk,
        toc: &mut Toc,
    ) -> Result<Vec<Extension>> {
        let Some(list) = toc.named() else {
            return Ok(Vec::new());
        };
        let list = desk.write("named", &list)?;
        let what = [named("--use-list=", &list), "--no-owner".into()];
        let script = self.offline(program, desk, &what, "script").await?;
        toc.learn(&String::from_utf8_lossy(&script))
    }

    async fn offline(
        &self,
        program: &Program,
        desk: &Desk,
        what: &[OsString],
        into: &str,
    ) -> Result<Vec<u8>> {
        let path = desk.file(into);
        let mut command = Command::new(&program.path);
        command
            .args(what)
            .arg(named("--file=", &path))
            .arg(&self.what.file)
            .env_clear()
            .env("LC_ALL", "C")
            .env("HOME", desk.home())
            .env("PGSYSCONFDIR", desk.home())
            .current_dir(desk.home());
        let mut running = Running::start(&RESTORE, &mut command, kept)?;
        let time = self.returns.base;
        let ending = match tokio::time::timeout(time, running.ended()).await {
            Ok(ending) => ending,
            Err(_) => Err(error::failure(
                RESTORE_TIMEOUT,
                format!(
                    "the list of the copy was not read in {} min",
                    time.as_secs().div_ceil(60)
                ),
            )),
        };
        let ended = match ending {
            Ok(ended) => ended,
            Err(failure) => {
                running.cut().await;
                return Err(failure);
            }
        };
        if !ended.is_success() {
            let key = if ended.said.contains(TOO_NEW) {
                RESTORE_VERSION
            } else {
                RESTORE_FAILED
            };
            let detail = fault::detail(&RESTORE, &ended, &self.server.password);
            return Err(error::failure(key, detail));
        }
        blocking(move || std::fs::read(&path).map_err(|source| local(&path, &source))).await
    }

    fn waiting(&self, missing: &[Extension]) -> Returned {
        let mut commands = vec![format!("\\c {}", ident(&self.claim.database))];
        commands.extend(missing.iter().map(|wanted| {
            format!(
                "CREATE EXTENSION IF NOT EXISTS {} WITH SCHEMA {} CASCADE;",
                ident(&wanted.name),
                ident(&wanted.schema)
            )
        }));
        Returned::Waiting {
            extensions: missing.iter().map(|wanted| wanted.name.clone()).collect(),
            commands,
        }
    }

    async fn fill<H>(
        &self,
        ready: &Ready,
        guest: &Server,
        list: &Path,
        time: Duration,
        halted: Pin<&mut H>,
    ) -> Result<()>
    where
        H: Future<Output = ()> + Send,
    {
        let spares =
            ready.major < TRANSACTION_TIMEOUT && ready.program.major >= TRANSACTION_TIMEOUT;
        let mut command = self.command(ready, guest, list, spares);
        let mut running = Running::start(&RESTORE, &mut command, move |pipe| heard(pipe, spares))?;
        let ending = tokio::select! {
            biased;
            () = halted => Err(stopped()),
            () = tokio::time::sleep(time) => Err(late(&RESTORE, time, ready.size)),
            ending = running.heard() => ending,
        };
        let (status, heard) = match ending {
            Ok((Some(status), heard)) => (Some(status), heard),
            Ok((None, heard)) => {
                running.cut().await;
                (None, heard)
            }
            Err(failure) => {
                running.cut().await;
                return Err(failure);
            }
        };
        if status.is_some_and(|status| heard.is_success(status)) {
            return Ok(());
        }
        let ended = Ended {
            status,
            said: heard.said,
            place: heard.place,
        };
        Err(fault::of(&RESTORE, &ended, &guest.password))
    }

    fn command(&self, ready: &Ready, guest: &Server, list: &Path, spares: bool) -> Command {
        let mut command = Command::new(&ready.program.path);
        command
            .args(FLAGS)
            .args((!spares).then_some(STRICT))
            .arg(format!("--role={}", self.claim.owner))
            .arg(named("--use-list=", list))
            .arg(format!("--dbname={}", self.claim.database))
            .arg(&self.what.file)
            .env_clear()
            .envs(environment(
                guest,
                &ready.host,
                &ready.addresses,
                &ready.desk,
                &self.claim.database,
                "keel-restore",
                &format!("{SESSION} {ALIVE}"),
            ))
            .env(PASSWORD, guest.password.expose())
            .current_dir(ready.desk.home());
        command
    }
}

fn named(option: &str, path: &Path) -> OsString {
    let mut argument = OsString::from(option);
    argument.push(path);
    argument
}

fn one_time() -> Result<Password> {
    let mut bytes = Zeroizing::new([0u8; SECRET]);
    SysRng
        .try_fill_bytes(&mut *bytes)
        .map_err(|_| error::failure(INTERNAL, "the system random source failed"))?;
    let mut text = String::with_capacity(2 * SECRET);
    for byte in bytes.iter() {
        text.push_str(&format!("{byte:02x}"));
    }
    Ok(Password::new(text))
}

#[cfg(test)]
mod tests;
