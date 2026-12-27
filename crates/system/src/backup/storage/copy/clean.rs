use keel_sdk::prelude::*;
use keel_sdk::sea_orm::sea_query::Expr;
use keel_sdk::sea_orm::{ColumnTrait, Condition, EntityTrait, QueryFilter, QueryOrder};
use keel_sdk::system::SecretCipher;
use keel_storage::{Client, Fault, Step};

use super::describe::name_of;
use super::entity::{Column, Entity};
use super::room::{locked, within};
use super::service::Ledger;
use super::{CLEAN, DELETING, ERROR, QUEUED, begin, brief, commit};
use crate::backup::storage::given::Reached;
use crate::backup::storage::reason::Reason;
use crate::backup::storage::{ID_MAX, MANAGE};

const PAGES: usize = 50;
const UNSUPPORTED: u16 = 501;
const NOT_IMPLEMENTED: &str = "NotImplemented";

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde")]
#[schemars(crate = "keel_sdk::schemars", rename = "BackupCopyLeft")]
struct Left {
    #[schemars(length(min = 1, max = ID_MAX))]
    storage: String,
    #[serde(default)]
    sweep: bool,
}

#[derive(Default, Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde")]
#[schemars(crate = "keel_sdk::schemars", rename = "BackupCopyCleaned")]
struct Cleaned {
    removed: u64,
    aborted: u64,
}

pub(super) fn clean() -> FunctionDef {
    function::<Left, Cleaned>(CLEAN)
        .kind(Kind::Action)
        .mode(Mode::Read)
        .access(Level::Admin, MANAGE)
        .unowned()
        .internal()
        .handler(|call: Call<Left>| async move { cleaning(&call).await })
}

async fn cleaning(call: &Call<Left>) -> Result<Cleaned> {
    let ledger = call.require::<Ledger>()?;
    let cipher = call.require::<dyn SecretCipher>()?;
    let left = call.params();
    let tx = begin(call.db()).await?;
    let Some(storage) = locked(&tx, &left.storage).await? else {
        return Ok(Cleaned::default());
    };
    let rows = Entity::find()
        .filter(Column::StorageId.eq(storage.id.as_str()))
        .filter(unfinished())
        .order_by_asc(Column::Id)
        .all(&tx)
        .await?;
    commit(tx).await?;
    let reached = Reached::kept(&storage, cipher.as_ref())?;
    let now = ledger.parts()?.clock.now();
    let refused = |step: Step, fault: &Fault| Reason::of(step, fault, &reached.place, now).error();
    let mut cleaned = Cleaned::default();
    let mut failed = None;
    for row in rows {
        halt(call)?;
        if ledger.is_live(&row.id) {
            continue;
        }
        let is_deleting = row.state == DELETING;
        let cut = match &row.upload {
            Some(upload) => aborted(&reached.client, cipher.as_ref(), &row.object, upload).await,
            None => Ok(()),
        };
        let cut = if is_deleting {
            or_left(cut, &row.object)
        } else {
            cut
        };
        let done = match cut {
            Ok(()) if is_deleting => erase(&reached.client, &row.object)
                .await
                .map_err(|fault| (Step::Delete, fault)),
            cut => cut.map_err(|fault| (Step::Parts, fault)),
        };
        match done {
            Ok(()) if is_deleting => {
                cleaned.removed += Entity::delete_many()
                    .filter(Column::Id.eq(row.id.as_str()))
                    .filter(Column::State.eq(DELETING))
                    .exec(call.db())
                    .await?
                    .rows_affected;
            }
            Ok(()) => {
                cleaned.aborted += Entity::update_many()
                    .col_expr(Column::Upload, Expr::value(Option::<String>::None))
                    .filter(Column::Id.eq(row.id.as_str()))
                    .filter(Column::Upload.eq(row.upload))
                    .exec(call.db())
                    .await?
                    .rows_affected;
            }
            Err((step, fault)) => {
                let error = refused(step, &fault);
                if fault.is_passing() {
                    return Err(error);
                }
                failed = failed.or(Some(error));
            }
        }
    }
    if let (true, Some(instance)) = (left.sweep, ledger.parts()?.instance) {
        cleaned.aborted += swept(call, &ledger, &reached.client, instance)
            .await
            .map_err(|fault| refused(Step::Parts, &fault))?;
        halt(call)?;
    }
    match failed {
        Some(error) => Err(error),
        None => Ok(cleaned),
    }
}

async fn swept(
    call: &Call<Left>,
    ledger: &Ledger,
    client: &Client,
    instance: Id,
) -> Result<u64, Fault> {
    let uploads = match client.uploads_all(&within(instance, None), PAGES).await {
        Ok(found) => found.uploads,
        Err(fault) if is_unlisted(&fault) => {
            tracing::info!(
                storage = %call.params().storage,
                error = %fault,
                "the storage does not list unfinished uploads, so none is looked for"
            );
            return Ok(0);
        }
        Err(fault) => return Err(fault),
    };
    let mut aborted = 0;
    for upload in uploads {
        if halt(call).is_err() {
            break;
        }
        if copy_of(&upload.key).is_some_and(|copy| ledger.is_live(copy)) {
            continue;
        }
        brief(client.abort(&upload.key, &upload.id)).await?;
        aborted += 1;
    }
    Ok(aborted)
}

fn is_unlisted(fault: &Fault) -> bool {
    match fault {
        Fault::Denied => true,
        Fault::Refused { status, code } => {
            *status == UNSUPPORTED || code.as_deref() == Some(NOT_IMPLEMENTED)
        }
        _ => false,
    }
}

pub(super) fn unfinished() -> Condition {
    Condition::any().add(Column::State.eq(DELETING)).add(
        Condition::all()
            .add(Column::Upload.is_not_null())
            .add(Column::State.is_in([QUEUED, ERROR])),
    )
}

pub(super) async fn erase(client: &Client, object: &str) -> Result<(), Fault> {
    brief(client.delete(&name_of(object))).await?;
    brief(client.delete(object)).await
}

pub(super) async fn aborted(
    client: &Client,
    cipher: &dyn SecretCipher,
    object: &str,
    upload: &str,
) -> Result<(), Fault> {
    let upload = cipher
        .open(upload)
        .ok()
        .and_then(|upload| String::from_utf8(upload).ok());
    match upload {
        Some(upload) => brief(client.abort(object, &upload)).await,
        None => {
            tracing::warn!(
                object = %object,
                "the record of an unfinished upload cannot be read; the daily pass looks for it"
            );
            Ok(())
        }
    }
}

pub(super) fn or_left(cut: Result<(), Fault>, object: &str) -> Result<(), Fault> {
    match cut {
        Err(fault) if !fault.is_passing() => {
            tracing::warn!(
                object = %object,
                error = %fault,
                "an unfinished upload could not be cancelled; the daily pass looks for it"
            );
            Ok(())
        }
        cut => cut,
    }
}

fn halt(call: &Call<Left>) -> Result<()> {
    match call.task() {
        Some(task) if task.is_cancelled() => Err(task.cancelled()),
        _ => Ok(()),
    }
}

fn copy_of(object: &str) -> Option<&str> {
    let (_, name) = object.rsplit_once('/')?;
    Some(name.split_once('.').map_or(name, |(copy, _)| copy))
}
