use std::future::ready;
use std::io::ErrorKind;
use std::pin::pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use keel_age::Identity;
use keel_sdk::TaskHandle;
use keel_sdk::bytes::Bytes;
use keel_sdk::prelude::*;
use keel_sdk::sea_orm::sea_query::Expr;
use keel_sdk::sea_orm::{
    ActiveModelTrait, ColumnTrait, EntityTrait, QueryFilter, QuerySelect, Set, UpdateMany,
};
use keel_sdk::system::SecretCipher;
use keel_sdk::types::Platform;
use keel_storage::{Client, Fault, Step, Unsent, Why};
use tokio::fs::File;
use tokio::time::sleep;

use super::archive::{Archive, Unopened, opened};
use super::clean::{aborted, erase, or_left};
use super::describe::{Origin, described, name_of};
use super::entity::{ActiveModel, Column, Entity};
use super::room::{Picked, Taken, locked, noted, shortage, take};
use super::service::Ledger;
use super::{
    DELETING, ERROR, QUEUED, SEND, SENDING, STORED, TOLD, begin, brief, commit, halt, later,
};
use crate::backup::storage::check::{examined, state_after};
use crate::backup::storage::files::{Present, lay, turn};
use crate::backup::storage::given::Reached;
use crate::backup::storage::key;
use crate::backup::storage::probe::Reach;
use crate::backup::storage::reason::{Reason, kept};
use crate::backup::storage::seal::{self, ERROR_KEY_SEALED};
use crate::backup::storage::{DOWN, FULL, ID_MAX, MANAGE, WORKS, entity as storage, record};

const WATCH: Duration = Duration::from_secs(2);
const GLANCE: Duration = Duration::from_millis(500);
const AGAIN: Duration = Duration::from_secs(1);
const ERROR_MISSING: &str = "backup.copy.error.missing";
const ERROR_CHANGED: &str = "backup.copy.error.changed";
const ERROR_UNREAD: &str = "backup.copy.error.unread";
pub(super) const ERROR_STOPPED: &str = "backup.copy.error.stopped";
const ERROR_UNRECORDED: &str = "backup.copy.error.unrecorded";

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde")]
#[schemars(crate = "keel_sdk::schemars", rename = "BackupCopyDue")]
struct Due {
    #[schemars(length(min = 1, max = ID_MAX))]
    storage: String,
    #[serde(default)]
    again: bool,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde")]
#[schemars(crate = "keel_sdk::schemars", rename = "BackupCopySent")]
struct Sent {
    sent: u64,
}

struct Means {
    clock: Arc<dyn Clock>,
    cipher: Arc<dyn SecretCipher>,
    origin: Origin,
}

struct Failure {
    error: KeelError,
    state: &'static str,
    storage: Option<&'static str>,
    is_sent: bool,
    is_stored: bool,
    left: Option<String>,
}

impl Failure {
    fn of_copy(state: &'static str, error: KeelError) -> Self {
        Self {
            error,
            state,
            storage: None,
            is_sent: false,
            is_stored: false,
            left: None,
        }
    }

    fn of_storage(state: &'static str, error: KeelError) -> Self {
        Self {
            storage: Some(state),
            ..Self::of_copy(QUEUED, error)
        }
    }

    fn stopped() -> Self {
        Self::of_copy(QUEUED, KeelError::unavailable(ERROR_STOPPED))
    }

    fn changed() -> Self {
        Self::of_copy(ERROR, KeelError::conflict(ERROR_CHANGED))
    }

    fn unread(kind: ErrorKind) -> Self {
        let error = KeelError::unavailable(ERROR_UNREAD).param("reason", kind.to_string());
        Self::of_copy(QUEUED, error)
    }

    fn after_the_object(self) -> Self {
        Self {
            is_sent: true,
            is_stored: true,
            ..self
        }
    }
}

impl From<KeelError> for Failure {
    fn from(error: KeelError) -> Self {
        Self::of_copy(QUEUED, error)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Settled {
    Written,
    Gone,
    Other,
}

enum Shipped {
    Stored,
    Dropped,
    Passed(KeelError),
    Halted(KeelError),
}

struct Shipment<'a> {
    call: &'a Call<Due>,
    means: &'a Means,
    taken: Taken<'a>,
    is_gone: AtomicBool,
    is_unrecorded: AtomicBool,
}

pub(super) fn send() -> FunctionDef {
    function::<Due, Sent>(SEND)
        .kind(Kind::Action)
        .mode(Mode::Read)
        .access(Level::Admin, MANAGE)
        .unowned()
        .internal()
        .handler(|call: Call<Due>| async move { sending(&call).await })
}

async fn sending(call: &Call<Due>) -> Result<Sent> {
    let ledger = call.require::<Ledger>()?;
    let instance = ledger
        .parts()?
        .instance
        .ok_or_else(|| KeelError::unavailable("keel.error.unavailable"))?;
    let means = Means {
        clock: call.require::<dyn Clock>()?,
        cipher: call.require::<dyn SecretCipher>()?,
        origin: Origin {
            instance,
            keel: call.require::<Platform>()?.version.clone(),
            server: rustix::system::uname()
                .nodename()
                .to_string_lossy()
                .into_owned(),
        },
    };
    let due = call.params();
    let mut sent = 0;
    let mut failed = None;
    loop {
        halt(call)?;
        let Picked { taken, refused } = take(call.db(), &ledger, &due.storage, due.again).await?;
        for copy in &refused {
            told(call, copy, QUEUED).await;
        }
        let Some(taken) = taken else {
            break;
        };
        let shipment = Shipment {
            call,
            means: &means,
            taken,
            is_gone: AtomicBool::new(false),
            is_unrecorded: AtomicBool::new(false),
        };
        match shipment.shipped().await? {
            Shipped::Stored => sent += 1,
            Shipped::Dropped => {}
            Shipped::Passed(error) => failed = failed.or(Some(error)),
            Shipped::Halted(error) => return Err(error),
        }
    }
    if due.again {
        looked_at(call).await?;
    }
    match failed {
        Some(error) => Err(error),
        None => Ok(Sent { sent }),
    }
}

async fn looked_at(call: &Call<Due>) -> Result<()> {
    let found = storage::Entity::find_by_id(call.params().storage.as_str())
        .one(call.db())
        .await?;
    let Some(storage) = found.filter(|storage| storage.state != WORKS) else {
        return Ok(());
    };
    if storage.state == FULL && shortage(call.db(), &storage).await?.is_some() {
        return Ok(());
    }
    let looked = tokio::select! {
        biased;
        stopped = stopped(call) => return Err(stopped),
        looked = examined(call, call.principal().clone(), &storage) => looked?,
    };
    let state = match looked.reason() {
        Some(reason) => reason.stored(),
        None => WORKS.to_owned(),
    };
    note(call, &format!("the storage was checked: {state}")).await;
    Ok(())
}

async fn stopped(call: &Call<Due>) -> KeelError {
    loop {
        if let Err(stopped) = halt(call) {
            return stopped;
        }
        sleep(GLANCE).await;
    }
}

async fn note(call: &Call<Due>, line: &str) {
    if let Some(task) = call.task()
        && let Err(error) = task.log(line).await
    {
        tracing::warn!(error = %error, "a line of the journal of a task could not be written");
    }
}

async fn told(call: &Call<Due>, copy: &str, state: &str) {
    let outcome = json!({ "id": copy, "state": state });
    if let Err(error) = record(call, call.principal().clone(), TOLD, outcome).await {
        tracing::warn!(
            copy = %copy,
            error = %error,
            "what became of a copy could not be told, so the open lists show it only when they are read again"
        );
    }
}

impl Shipment<'_> {
    async fn shipped(&self) -> Result<Shipped> {
        let cipher = self.means.cipher.as_ref();
        let (reach, end) = match Reached::kept(&self.taken.storage, cipher) {
            Ok(reached) => {
                let reach = Reach::of(self.call, reached);
                let end = self.guarded(&reach).await;
                (Some(reach), end)
            }
            Err(error) => (None, Err(Failure::of_storage(DOWN, error))),
        };
        let settled = self.settled_twice(&end).await?;
        let failure = end.err();
        if settled == Settled::Written {
            let state = failure.as_ref().map_or(STORED, |failure| failure.state);
            told(self.call, &self.taken.row.id, state).await;
        }
        if let Some(reach) = &reach {
            let is_stored = failure.as_ref().is_some_and(|failure| failure.is_stored);
            let left = failure.as_ref().and_then(|failure| failure.left.as_deref());
            match settled {
                Settled::Gone => self.removed(reach.client(), left).await,
                Settled::Written if is_stored => self.unstored(reach.client()).await,
                _ => {}
            }
        }
        let row = &self.taken.row;
        if settled != Settled::Written {
            note(self.call, &format!("{}: is not wanted any more", row.id)).await;
            return Ok(Shipped::Dropped);
        }
        let Some(failure) = failure else {
            note(self.call, &format!("{}: sent, {} bytes", row.id, row.bytes)).await;
            return Ok(Shipped::Stored);
        };
        note(self.call, &format!("{}: {}", row.id, kept(&failure.error))).await;
        Ok(if failure.storage.is_some() {
            Shipped::Halted(failure.error)
        } else {
            Shipped::Passed(failure.error)
        })
    }

    async fn guarded(&self, reach: &Reach) -> Result<(), Failure> {
        let mut sent = pin!(self.sent(reach));
        tokio::select! {
            biased;
            end = &mut sent => end,
            () = self.unwanted() => sent.await,
        }
    }

    async fn sent(&self, reach: &Reach) -> Result<(), Failure> {
        let (file, identity) = tokio::select! {
            biased;
            () = self.halted() => return Err(Failure::stopped()),
            made = self.made_ready(reach) => made?,
        };
        let (row, plan) = (&self.taken.row, &self.taken.plan);
        let recipient = identity.as_ref().map(Identity::recipient);
        let archive = Archive::new(file, recipient).map_err(internal)?;
        reach
            .client()
            .send(
                &plan.object,
                plan.bytes.unsigned_abs(),
                archive,
                || self.is_stopped(),
                |upload| {
                    let upload = upload.to_owned();
                    async move { self.is_recorded(&upload).await }
                },
                |archive| ready(archive.confirms(row.size.unsigned_abs(), &row.digest)),
            )
            .await
            .map_err(|unsent| self.unsent(reach, unsent))?;
        let description = described(row, &self.means.origin, identity.as_ref())
            .map_err(|error| Failure::from(error).after_the_object())?;
        let name = name_of(&plan.object);
        brief(reach.client().put(&name, Bytes::from(description)))
            .await
            .map_err(|fault| self.failed(reach, Step::Write, &fault).after_the_object())
    }

    async fn made_ready(&self, reach: &Reach) -> Result<(File, Option<Identity>), Failure> {
        self.cleared(reach).await?;
        let identity = match &self.taken.plan.key_id {
            Some(key_id) => Some(self.keyed(reach, key_id).await?),
            None => None,
        };
        let row = &self.taken.row;
        let file = opened(&row.path, row.size.unsigned_abs())
            .await
            .map_err(|unopened| match unopened {
                Unopened::Missing => Failure::of_copy(ERROR, KeelError::not_found(ERROR_MISSING)),
                Unopened::Changed => Failure::changed(),
                Unopened::Unread(kind) => Failure::unread(kind),
            })?;
        Ok((file, identity))
    }

    async fn cleared(&self, reach: &Reach) -> Result<(), Failure> {
        let (row, plan) = (&self.taken.row, &self.taken.plan);
        let is_renamed = row.object != plan.object;
        if row.upload.is_none() && !is_renamed {
            return Ok(());
        }
        if let Some(upload) = &row.upload {
            let cipher = self.means.cipher.as_ref();
            let aborted = aborted(reach.client(), cipher, &row.object, upload).await;
            self.passed(reach, aborted)?;
        }
        if is_renamed && row.attempts > 1 {
            self.passed(reach, erase(reach.client(), &row.object).await)?;
        }
        let cleared = self
            .mine()
            .col_expr(Column::Object, Expr::value(plan.object.as_str()))
            .col_expr(Column::Upload, Expr::value(Option::<String>::None))
            .exec(self.call.db())
            .await
            .map_err(KeelError::from)?;
        if cleared.rows_affected == 0 {
            self.is_gone.store(true, Ordering::Relaxed);
            return Err(Failure::stopped());
        }
        Ok(())
    }

    fn passed(&self, reach: &Reach, cleared: Result<(), Fault>) -> Result<(), Failure> {
        match cleared {
            Err(fault) if fault.is_passing() => Err(self.failed(reach, Step::Parts, &fault)),
            Err(fault) => {
                tracing::warn!(
                    copy = %self.taken.row.id,
                    error = %fault,
                    "what an earlier sending left in the storage could not be removed"
                );
                Ok(())
            }
            Ok(()) => Ok(()),
        }
    }

    async fn keyed(&self, reach: &Reach, key_id: &str) -> Result<Identity, Failure> {
        let _turn = turn().await;
        let key = key::found(self.call.db(), key_id)
            .await?
            .ok_or_else(|| Failure::of_storage(DOWN, KeelError::unavailable(ERROR_KEY_SEALED)))?;
        let identity = seal::opened(self.means.cipher.as_ref(), &key.identity_sealed)
            .map_err(|error| Failure::of_storage(DOWN, error))?;
        lay(reach, key_id, &key.file, Present::Kept)
            .await
            .map_err(|unlaid| {
                let reason = unlaid.reason(reach.place(), self.means.clock.now());
                Failure::of_storage(unlaid.state(), reason.error())
            })?;
        Ok(identity)
    }

    fn unsent(&self, reach: &Reach, unsent: Unsent) -> Failure {
        let failure = match unsent.why {
            Why::Storage(Fault::TooMany) => Failure {
                state: ERROR,
                storage: None,
                ..self.failed(reach, Step::Write, &Fault::TooMany)
            },
            Why::Storage(fault) => self.failed(reach, Step::Write, &fault),
            Why::Size { .. } => self.failed(reach, Step::Write, &Fault::Mismatch),
            Why::Stopped => Failure::stopped(),
            Why::Source(kind) => Failure::unread(kind),
            Why::Rejected if self.is_gone.load(Ordering::Relaxed) => Failure::stopped(),
            Why::Rejected if self.is_unrecorded.load(Ordering::Relaxed) => {
                Failure::of_copy(QUEUED, KeelError::unavailable(ERROR_UNRECORDED))
            }
            Why::Length | Why::Rejected => Failure::changed(),
        };
        Failure {
            is_sent: true,
            is_stored: unsent.stored,
            left: unsent.left,
            ..failure
        }
    }

    fn failed(&self, reach: &Reach, step: Step, fault: &Fault) -> Failure {
        let reason = Reason::of(step, fault, reach.place(), self.means.clock.now());
        Failure::of_storage(state_after(Some(&(step, fault.clone()))), reason.error())
    }

    async fn is_recorded(&self, upload: &str) -> bool {
        match self.record(upload).await {
            Ok(true) => true,
            Ok(false) => {
                self.is_gone.store(true, Ordering::Relaxed);
                false
            }
            Err(error) => {
                tracing::warn!(
                    copy = %self.taken.row.id,
                    error = %error,
                    "the start of an upload could not be written down, so nothing is sent"
                );
                self.is_unrecorded.store(true, Ordering::Relaxed);
                false
            }
        }
    }

    async fn record(&self, upload: &str) -> Result<bool> {
        let sealed = self.means.cipher.seal(upload.as_bytes())?;
        let kept = self
            .mine()
            .col_expr(Column::Upload, Expr::value(sealed))
            .exec(self.call.db())
            .await?;
        Ok(kept.rows_affected == 1)
    }

    fn mine(&self) -> UpdateMany<Entity> {
        let row = &self.taken.row;
        Entity::update_many()
            .filter(Column::Id.eq(row.id.as_str()))
            .filter(Column::State.eq(SENDING))
            .filter(Column::Attempts.eq(row.attempts))
    }

    fn is_stopped(&self) -> bool {
        self.is_gone.load(Ordering::Relaxed)
            || self.call.task().is_some_and(TaskHandle::is_stopping)
    }

    async fn halted(&self) {
        while !self.is_stopped() {
            sleep(GLANCE).await;
        }
    }

    async fn unwanted(&self) {
        loop {
            sleep(WATCH).await;
            match self.is_wanted().await {
                Ok(true) => {}
                Ok(false) => {
                    self.is_gone.store(true, Ordering::Relaxed);
                    return;
                }
                Err(error) => tracing::warn!(
                    copy = %self.taken.row.id,
                    error = %error,
                    "whether a copy is still wanted could not be read"
                ),
            }
        }
    }

    async fn is_wanted(&self) -> Result<bool> {
        let row = &self.taken.row;
        let mine = Entity::find_by_id(row.id.as_str())
            .filter(Column::State.eq(SENDING))
            .filter(Column::Attempts.eq(row.attempts))
            .one(self.call.db())
            .await?;
        Ok(mine.is_some())
    }

    async fn settled_twice(&self, end: &Result<(), Failure>) -> Result<Settled> {
        let refused = match self.settled(end).await {
            Ok(settled) => return Ok(settled),
            Err(refused) => refused,
        };
        tracing::warn!(
            copy = %self.taken.row.id,
            error = %refused,
            "the outcome of a sending could not be written; it is written once more"
        );
        sleep(AGAIN).await;
        self.settled(end).await
    }

    async fn settled(&self, end: &Result<(), Failure>) -> Result<Settled> {
        let taken = &self.taken;
        let now = self.means.clock.now();
        let tx = begin(self.call.db()).await?;
        let storage = locked(&tx, &taken.storage.id).await?;
        let row = Entity::find_by_id(taken.row.id.as_str())
            .lock_exclusive()
            .one(&tx)
            .await?
            .filter(|row| row.state != DELETING);
        let (Some(storage), Some(row)) = (storage, row) else {
            return Ok(Settled::Gone);
        };
        if row.state != SENDING || row.attempts != taken.row.attempts {
            return Ok(Settled::Other);
        }
        let mut row: ActiveModel = row.into();
        row.updated_at = Set(now);
        match end {
            Ok(()) => {
                row.state = Set(STORED.to_owned());
                row.upload = Set(None);
                row.stored_at = Set(Some(now));
            }
            Err(failure) => {
                row.state = Set(failure.state.to_owned());
                row.error = Set(Some(kept(&failure.error)));
                row.next_at = Set(later(now));
                if failure.is_sent {
                    let left = failure.left.as_deref();
                    row.upload = Set(left
                        .map(|left| self.means.cipher.seal(left.as_bytes()))
                        .transpose()?);
                }
            }
        }
        row.update(&tx).await?;
        if storage.updated_at == taken.storage.updated_at {
            let verdict = match end {
                Ok(()) => match shortage(&tx, &storage).await? {
                    Some(error) => Some((FULL, Some(error))),
                    None => (storage.state != WORKS).then_some((WORKS, None)),
                },
                Err(failure) => failure
                    .storage
                    .map(|state| (state, Some(kept(&failure.error)))),
            };
            if let Some((state, error)) = verdict {
                noted(&tx, storage, state, error, now).await?;
            }
        }
        commit(tx).await?;
        Ok(Settled::Written)
    }

    async fn unstored(&self, client: &Client) {
        let object = &self.taken.plan.object;
        if let Err(fault) = erase(client, object).await {
            tracing::warn!(
                copy = %self.taken.row.id,
                object = %object,
                error = %fault,
                "a copy that is not whole stays in the storage until it is sent again"
            );
        }
    }

    async fn removed(&self, client: &Client, left: Option<&str>) {
        let row = &self.taken.row;
        if let Err(fault) = self.erased(client, left).await {
            tracing::warn!(
                copy = %row.id,
                object = %self.taken.plan.object,
                error = %fault,
                "a copy nobody wants any more could not be removed from the storage"
            );
            return;
        }
        let deleted = Entity::delete_many()
            .filter(Column::Id.eq(row.id.as_str()))
            .filter(Column::State.eq(DELETING))
            .exec(self.call.db())
            .await;
        if let Err(error) = deleted {
            tracing::warn!(
                copy = %row.id,
                error = %error,
                "the row of a removed copy stays until the next pass"
            );
        }
    }

    async fn erased(&self, client: &Client, left: Option<&str>) -> Result<(), Fault> {
        let (row, plan) = (&self.taken.row, &self.taken.plan);
        let cut = match left {
            Some(upload) => or_left(
                brief(client.abort(&plan.object, upload)).await,
                &plan.object,
            ),
            None => Ok(()),
        };
        let earlier = match &row.upload {
            Some(upload) => or_left(
                aborted(client, self.means.cipher.as_ref(), &row.object, upload).await,
                &row.object,
            ),
            None => Ok(()),
        };
        let sent = erase(client, &plan.object).await;
        let renamed = if row.object == plan.object {
            Ok(())
        } else {
            erase(client, &row.object).await
        };
        cut.and(earlier).and(sent).and(renamed)
    }
}

fn internal(error: keel_age::Error) -> KeelError {
    KeelError::internal("keel.error.internal").source(error)
}
