use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use keel_link::message::{Apply, Beat, EnrolRefusal, Hello, Kept, Refusal};
use keel_link::panel::{Applied, Beaten, Gate, Greeting, Session, Shown};
use keel_link::pki::{Authority, Fingerprint};
use keel_sdk::async_trait::async_trait;
use keel_sdk::chrono::{DateTime, Utc};
use keel_sdk::sea_orm::sea_query::LockType;
use keel_sdk::sea_orm::{ConnectionTrait, DbBackend, QueryResult, Statement};
use keel_sdk::serde_json::Value;
use keel_sdk::types::ErrorCode;
use keel_sdk::{Clock, Db, Id, KeelError, Result};
use tokio::sync::{Notify, watch};
use tokio::time::{Instant, timeout};

use super::admission::{self, Verdict, hash, standing};
use super::api::{ClusterNodes, Doubt, ERROR_STORED};
use super::authority::{Authorities, Current, ERROR_AUTHORITY, broken};
use super::entity::state;
use super::nodes::{Registry, doubt};
use super::number::{Counted, Decision, decide};
use super::records::{self, Carried, Standing};
use super::sessions::{Known, Live, REPLACED, REVOKED, Sessions};
use super::{begin, commit, restore, rollback};

const SILENT: &str = "silent";
const FAREWELL: Duration = Duration::from_secs(5);
const FORGOTTEN: Duration = Duration::from_secs(60);
const ASKED_AGAIN: Duration = Duration::from_secs(5);
const DRIFT_MS: u64 = 1000;

const EXPECTED: &str = "WITH valid AS ( \
        SELECT held.not_after, held.issued_at, held.used_at, held.ended_as, held.ended_at \
        FROM cluster_certificate held \
        JOIN cluster_authority authority ON authority.id = held.authority_id \
        WHERE authority.state = 'current' AND held.not_after > $1 \
    ), waiting AS ( \
        SELECT key_hash, expires_at FROM cluster_admission \
        WHERE decided_at IS NULL AND expires_at > $1 \
    ), enrolling AS ( \
        SELECT expires_at AS until FROM waiting WHERE key_hash IS NOT NULL \
        UNION ALL \
        SELECT LEAST(not_after, issued_at + INTERVAL '1 day') FROM valid \
        WHERE used_at IS NULL AND ended_as IS NULL AND ended_at IS NULL \
    ) SELECT EXISTS (SELECT 1 FROM valid) OR EXISTS (SELECT 1 FROM waiting) \
        OR EXISTS (SELECT 1 FROM cluster_node WHERE kind = 'remote' AND removed_at IS NULL) \
        AS called, \
        (SELECT max(until) FROM enrolling) AS until";
const ADDRESSES: &str = "SELECT DISTINCT link.addr FROM cluster_link link \
    JOIN cluster_node node ON node.id = link.node_id \
    WHERE node.state = 'active' AND node.removed_at IS NULL AND link.addr IS NOT NULL";

pub struct Keeping {
    pub db: Db,
    pub clock: Arc<dyn Clock>,
    pub registry: Arc<Registry>,
    pub authorities: Authorities,
    pub instance: Id,
    pub keel: String,
    pub patience: Duration,
}

#[derive(Default)]
struct Expected {
    enrolling_until: Option<DateTime<Utc>>,
    known: HashSet<IpAddr>,
}

struct Applying {
    key: String,
    server: Fingerprint,
    keep: Option<Kept>,
    time: i64,
    since: Instant,
    admission: Id,
    asked: Instant,
}

impl Applying {
    fn is_repeated_by(&self, asked: &Apply, key: &str, server: Fingerprint) -> bool {
        let waited = i64::try_from(self.since.elapsed().as_millis()).unwrap_or(i64::MAX);
        let time = self.time.saturating_add(waited);
        self.key == key
            && self.server == server
            && self.keep == asked.keep
            && asked.time.abs_diff(time) <= DRIFT_MS
    }
}

struct Met<'a> {
    shown: &'a Shown,
    hello: &'a Hello,
    is_copy: bool,
    lock: LockType,
}

impl Met<'_> {
    fn proven_at(&self, authority: &Authority) -> Option<i64> {
        let proof = self.hello.proof.as_ref()?;
        authority.proves(&self.shown.node, self.hello.session, proof.expose())
    }
}

pub struct Keeper {
    with: Keeping,
    sessions: Arc<Sessions>,
    expected: Mutex<Expected>,
    applying: Mutex<HashMap<SocketAddr, Applying>>,
    lost: Notify,
    noting: tokio::sync::Mutex<()>,
}

impl Keeper {
    pub fn new(with: Keeping) -> Self {
        Self {
            sessions: with.registry.sessions().clone(),
            with,
            expected: Mutex::default(),
            applying: Mutex::default(),
            lost: Notify::new(),
            noting: tokio::sync::Mutex::default(),
        }
    }

    pub fn session(&self, node: &str) -> Option<Session> {
        self.sessions.of(node).map(|live| live.session)
    }

    pub(super) fn changes(&self) -> watch::Receiver<u64> {
        self.with.registry.changes()
    }

    pub(super) async fn lost(&self) {
        self.lost.notified().await;
    }

    pub async fn look(&self) -> Result<Option<Current>> {
        let (db, now) = (&self.with.db, self.with.clock.now());
        let asked = Statement::from_sql_and_values(DbBackend::Postgres, EXPECTED, [now.into()]);
        let row = db
            .query_one(asked)
            .await?
            .ok_or_else(|| KeelError::internal(ERROR_STORED))?;
        let until: Option<DateTime<Utc>> = row.try_get("", "until")?;
        let is_called = row.try_get("", "called")?;
        let addresses = Statement::from_string(DbBackend::Postgres, ADDRESSES);
        let known = db
            .query_all(addresses)
            .await?
            .iter()
            .map(address)
            .collect::<Result<_>>()?;
        *locked(&self.expected) = Expected {
            enrolling_until: until,
            known,
        };
        if is_called {
            self.with.authorities.current(db, now).await
        } else {
            Ok(None)
        }
    }

    pub async fn note_losses(&self) -> bool {
        let _turn = self.noting.lock().await;
        let mut losses = self.sessions.take_losses().into_iter();
        while let Some(loss) = losses.next() {
            if let Err(error) = records::lost(&self.with.db, &loss).await {
                tracing::warn!(node = loss.node, error = %error, "the end of a session was not recorded; it is tried again");
                self.sessions.put_back(loss);
                losses.for_each(|loss| self.sessions.put_back(loss));
                return false;
            }
        }
        true
    }

    pub(super) async fn stop(&self) {
        let sessions = self.sessions.stop();
        let ended = async {
            for session in &sessions {
                session.ended().await;
            }
        };
        if timeout(FAREWELL, ended).await.is_err() {
            tracing::warn!("a node did not take its leave in time; its connection is cut");
        }
        self.note_losses().await;
    }

    async fn committed(&self, tx: Db, changed: bool) -> Result<()> {
        let registry = self.with.registry.clone();
        let committing = tokio::spawn(async move {
            commit(tx).await?;
            if changed {
                registry.changed();
            }
            Ok(())
        });
        committing
            .await
            .map_err(|error| KeelError::new(ErrorCode::Internal).source(error))?
    }

    async fn greeted(&self, shown: &Shown, hello: &Hello) -> Result<Greeting> {
        let now = self.with.clock.now();
        let db = &self.with.db;
        let is_copy = match records::standing(db, &shown.node, shown.fingerprint, now).await? {
            Standing::Holds | Standing::Unlisted => {
                self.is_second(hello, self.sessions.of(&shown.node)).await?
            }
            Standing::Refused(Refusal::Superseded) => false,
            Standing::Refused(refusal) => return Ok(Greeting::Refused(refusal)),
        };
        for lock in [LockType::Share, LockType::Update] {
            let met = Met {
                shown,
                hello,
                is_copy,
                lock,
            };
            if let Some(greeting) = self.settled(met).await? {
                return Ok(greeting);
            }
        }
        Err(KeelError::internal(ERROR_STORED))
    }

    async fn is_second(&self, hello: &Hello, present: Option<Live>) -> Result<bool> {
        let Some(Live {
            session,
            fingerprint,
            beaten,
            answered,
            ..
        }) = present
        else {
            return Ok(false);
        };
        if session.run() == hello.run {
            session.close(REPLACED);
            return Ok(false);
        }
        let now = self.with.clock.now();
        let standing = records::standing(&self.with.db, session.node(), fingerprint, now).await?;
        if standing != Standing::Holds {
            session.close(REVOKED);
            return Ok(false);
        }
        if !beaten {
            return Ok(false);
        }
        let mut answered = answered.lock().await;
        if answered.is_some_and(|at| at.elapsed() < ASKED_AGAIN) {
            return Ok(true);
        }
        let is_there = session.ask(self.with.patience).await;
        if is_there {
            *answered = Some(Instant::now());
        } else {
            session.close(SILENT);
        }
        Ok(is_there)
    }

    async fn settled(&self, met: Met<'_>) -> Result<Option<Greeting>> {
        let Met { shown, hello, .. } = met;
        let (node, now) = (shown.node.as_str(), self.with.clock.now());
        let tx = begin(&self.with.db).await?;
        let state: state::Model = restore::held(&tx, met.lock)
            .await?
            .ok_or_else(|| KeelError::internal(ERROR_STORED))?;
        let Current { authority, .. } = self
            .with
            .authorities
            .shared(&tx)
            .await?
            .ok_or_else(|| KeelError::conflict(ERROR_AUTHORITY))?;
        records::lock(&tx, node).await?;
        match records::standing(&tx, node, shown.fingerprint, now).await? {
            Standing::Holds => {}
            Standing::Unlisted => return self.unlisted(tx, &state, &authority, met).await,
            Standing::Refused(refusal) => {
                let is_copy = refusal == Refusal::Superseded;
                let doubted = is_copy && doubt(&tx, node, Doubt::Copied, now).await?;
                return self.refused(tx, refusal, doubted).await;
            }
        }
        if met.is_copy {
            let doubted = doubt(&tx, node, Doubt::Copied, now).await?;
            return self.refused(tx, Refusal::Copied, doubted).await;
        }
        let numbers = records::numbers(&tx, node).await?;
        let counted = Counted {
            term: state.term,
            issued: numbers.issued,
            proven: numbers.proven,
            replaced: state.replaced_by.is_some(),
        };
        let decision = decide(counted, hello.session, met.proven_at(&authority));
        let (term, number, changed) = match decision {
            Decision::Issue(number) => (state.term, number, false),
            Decision::CatchUp(number) => {
                let doubted = doubt(&tx, node, Doubt::Restored, now).await?;
                (state.term, number, doubted)
            }
            Decision::Copied => {
                let doubted = doubt(&tx, node, Doubt::Copied, now).await?;
                return self.refused(tx, Refusal::Copied, doubted).await;
            }
            Decision::Newer(term) => return self.replaced(tx, &state, term, &met).await,
            Decision::RolledBack { .. } if met.lock != LockType::Update => {
                rollback(tx).await?;
                return Ok(None);
            }
            Decision::RolledBack { term, number } => {
                let back = restore::rolled_back(&tx, Some(term), now).await?;
                tracing::warn!(
                    node,
                    term = back.term,
                    nodes = back.doubted,
                    "a node knows a session this database has forgotten; the database is an older copy"
                );
                (back.term, number, true)
            }
        };
        let proof = authority
            .session_proof(node, term, number)
            .map_err(broken)?;
        records::greeted(&tx, shown, hello, number, now).await?;
        self.committed(tx, changed).await?;
        self.sessions
            .welcome(node, number, shown.fingerprint, hello.agent.as_ref());
        Ok(Some(Greeting::Welcome {
            term,
            session: number,
            proof,
            keel: self.with.keel.clone(),
        }))
    }

    async fn unlisted(
        &self,
        tx: Db,
        state: &state::Model,
        authority: &Authority,
        met: Met<'_>,
    ) -> Result<Option<Greeting>> {
        let (shown, now) = (met.shown, self.with.clock.now());
        if shown.authority != authority.fingerprint() {
            return self.refused(tx, Refusal::Unknown, false).await;
        }
        match met.proven_at(authority) {
            Some(term) if term > state.term => return self.replaced(tx, state, term, &met).await,
            _ if state.replaced_by.is_some() => {
                return self.refused(tx, Refusal::Panel, false).await;
            }
            _ => {}
        }
        if met.is_copy {
            let doubted = doubt(&tx, &shown.node, Doubt::Copied, now).await?;
            return self.refused(tx, Refusal::Copied, doubted).await;
        }
        let (refusal, changed) = admission::returned(&tx, shown, met.hello, now).await?;
        self.committed(tx, changed).await?;
        if changed {
            tracing::warn!(
                node = shown.node,
                "a node shows a certificate this database does not know; an administrator has to decide"
            );
        }
        Ok(Some(Greeting::Refused(refusal)))
    }

    async fn replaced(
        &self,
        tx: Db,
        state: &state::Model,
        term: i64,
        met: &Met<'_>,
    ) -> Result<Option<Greeting>> {
        if state.replaced_by >= Some(term) {
            return self.refused(tx, Refusal::Panel, false).await;
        }
        if met.lock != LockType::Update {
            rollback(tx).await?;
            return Ok(None);
        }
        restore::replace(&tx, term).await?;
        tracing::warn!(
            node = met.shown.node,
            term,
            "a node has met a newer panel of this installation; this one no longer manages the cluster"
        );
        self.refused(tx, Refusal::Panel, true).await
    }

    async fn refused(&self, tx: Db, refusal: Refusal, changed: bool) -> Result<Option<Greeting>> {
        if changed {
            self.committed(tx, true).await?;
        } else {
            rollback(tx).await?;
        }
        Ok(Some(Greeting::Refused(refusal)))
    }

    async fn beaten(&self, live: &Live, beat: &Beat) -> Result<Option<&'static str>> {
        let (db, carried, now) = (&self.with.db, carried(live), self.with.clock.now());
        let decisions = self.with.registry.decisions();
        let learned = |is_frozen| {
            let known = Known {
                decisions,
                is_frozen,
                is_closed: false,
            };
            self.sessions.learn(&live.session, known);
        };
        let is_proven = live.recorded.is_some();
        if is_proven && let Some(is_frozen) = records::beaten(db, &carried, beat, now).await? {
            learned(is_frozen);
            return Ok(None);
        }
        let tx = begin(db).await?;
        let is_back = admission::withdraw(&tx, carried.node, carried.fingerprint, now).await?;
        let recorded = match (is_proven, is_back) {
            (true, false) => None,
            (true, true) => records::beaten(&tx, &carried, beat, now).await?,
            (false, _) => records::proven(&tx, &carried, beat, now).await?,
        };
        if let Some(is_frozen) = recorded {
            self.committed(tx, is_back).await?;
            learned(is_frozen);
            return Ok(None);
        }
        rollback(tx).await?;
        let standing = records::standing(db, carried.node, carried.fingerprint, now).await?;
        Ok(Some(match standing {
            Standing::Holds => REPLACED,
            Standing::Unlisted | Standing::Refused(_) => REVOKED,
        }))
    }

    async fn tell(&self, session: &Session) {
        let node = session.node();
        let Some(live) = self
            .sessions
            .of(node)
            .filter(|live| live.session == *session)
        else {
            return;
        };
        let Some(facts) = self.sessions.untold(session) else {
            return;
        };
        let now = self.with.clock.now();
        let told = records::told(&self.with.db, &carried(&live), Value::clone(&facts), now).await;
        match told {
            Ok(Some(differs)) => {
                self.sessions.told(session, &facts);
                if differs {
                    self.with.registry.linked();
                }
            }
            Ok(None) => tracing::debug!(
                node,
                "the facts of a session that is over were not recorded"
            ),
            Err(error) => {
                tracing::warn!(node, error = %error, "the facts of the agent of a node were not recorded; they are tried again");
            }
        }
    }

    async fn applied(&self, asked: &Apply, from: SocketAddr) -> Result<Verdict> {
        let (db, instance) = (&self.with.db, &self.with.instance);
        let (key, server) = (hash(asked.key.expose()), asked.public_key.fingerprint());
        let since = Instant::now();
        let known = {
            let mut applying = locked(&self.applying);
            applying.retain(|_, other| other.asked.elapsed() < FORGOTTEN);
            applying
                .get_mut(&from)
                .filter(|other| other.is_repeated_by(asked, &key, server))
                .map(|other| {
                    other.asked = Instant::now();
                    other.admission
                })
        };
        let now = self.with.clock.now();
        if let Some(admission) = known {
            return standing(db, instance, &admission, now).await;
        }
        let tx = begin(db).await?;
        let applied = admission::apply(&tx, instance, asked, from.ip(), now).await?;
        self.committed(tx, applied.changed).await?;
        if let Some(admission) = applied.admission {
            locked(&self.applying).insert(
                from,
                Applying {
                    key,
                    server,
                    keep: asked.keep.clone(),
                    time: asked.time,
                    since,
                    admission,
                    asked: Instant::now(),
                },
            );
        }
        Ok(applied.verdict)
    }
}

#[async_trait]
impl Gate for Keeper {
    fn enrolling(&self) -> bool {
        let until = locked(&self.expected).enrolling_until;
        until.is_some_and(|until| self.with.clock.now() < until) && !self.sessions.is_stopping()
    }

    fn known(&self, address: IpAddr) -> bool {
        locked(&self.expected)
            .known
            .contains(&address.to_canonical())
    }

    async fn greet(&self, shown: Shown, hello: &Hello) -> Greeting {
        if self.sessions.is_stopping() {
            return Greeting::Ask;
        }
        self.greeted(&shown, hello).await.unwrap_or_else(|error| {
            tracing::warn!(node = shown.node, error = %error, "a node cannot be greeted yet");
            Greeting::Ask
        })
    }

    async fn beat(&self, node: &str, session: &Session, beat: &Beat) -> Beaten {
        let is_up = records::is_up(beat);
        let Some(live) = self.sessions.heard(session, is_up) else {
            return Beaten::Close(REPLACED.to_owned());
        };
        match self.beaten(&live, beat).await {
            Ok(None) => {
                if self.sessions.record(session, is_up) {
                    self.with.registry.linked();
                }
                self.tell(session).await;
                Beaten::Recorded
            }
            Ok(Some(reason)) => {
                if reason == REPLACED {
                    tracing::info!(
                        node,
                        "a later number was given to the node; the session ends"
                    );
                } else {
                    tracing::warn!(
                        node,
                        "the certificate of a session no longer holds; the session ends"
                    );
                }
                Beaten::Close(reason.to_owned())
            }
            Err(error) => {
                tracing::warn!(node, error = %error, "a signal of a node was not recorded");
                Beaten::NotRecorded
            }
        }
    }

    async fn facts(&self, _: &str, session: &Session, facts: Value) {
        self.sessions.tell(session, facts);
        self.tell(session).await;
    }

    async fn renewed(&self, node: &str, _: &Session, _: &str, _: &[u8]) -> Option<String> {
        tracing::warn!(node, "a node renews a certificate nobody asked it to renew");
        None
    }

    async fn apply(&self, asked: Apply, from: SocketAddr) -> Applied {
        let verdict = self.applied(&asked, from).await;
        if !matches!(verdict, Ok(Verdict::Waiting)) {
            locked(&self.applying).remove(&from);
        }
        match verdict {
            Ok(Verdict::Waiting) => Applied::Waiting,
            Ok(Verdict::Approved(approved)) => Applied::Approved(approved),
            Ok(Verdict::Refused(reason)) => {
                if reason != EnrolRefusal::Key {
                    tracing::info!(%from, ?reason, "a server was not let in");
                }
                Applied::Refused(reason)
            }
            Err(error) => {
                tracing::warn!(%from, error = %error, "a server that enrols has to wait for the database");
                Applied::Waiting
            }
        }
    }

    fn opened(&self, _: &str, session: Session) {
        self.sessions.open(session);
    }

    fn closed(&self, node: &str, session: &Session, reason: &str) {
        let is_live = self.sessions.close(session, reason, self.with.clock.now());
        tracing::info!(
            node,
            number = session.number(),
            reason,
            "a session of a node ended"
        );
        if is_live {
            self.with.registry.linked();
        }
        self.lost.notify_one();
    }
}

pub(super) fn carried(live: &Live) -> Carried<'_> {
    Carried {
        node: live.session.node(),
        number: live.session.number(),
        fingerprint: live.fingerprint,
    }
}

fn address(row: &QueryResult) -> Result<IpAddr> {
    let address: String = row.try_get("", "addr")?;
    address
        .parse()
        .map_err(|_| KeelError::internal(ERROR_STORED).param("value", address))
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
