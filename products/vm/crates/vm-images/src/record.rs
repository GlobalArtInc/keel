use keel::prelude::*;
use keel::sdk::sea_orm::{
    ActiveModelTrait, ColumnTrait, ConnectionTrait, DbBackend, EntityTrait, ModelTrait,
    PaginatorTrait, QueryFilter, QuerySelect, Select, Set, Statement,
};
use keel_vm_nodes::api::NodeDirectory;

use crate::api::CopyState;
use crate::copy::{Attempt, Numbers};
use crate::functions::{announce, not_found};
use crate::{copy, image, stray};

pub(crate) const CHANGE: &str = "vm.image.copy.change";
pub(crate) const CHANGED: &str = "vm.image.copy.changed";
pub(crate) const INTERRUPTED: &str = "vm.image.error.interrupted";
pub(crate) const CANCELLED: &str = "vm.image.error.cancelled";
pub(crate) const NO_STORAGE: &str = "vm.image.error.storage";
const NO_DIGEST: &str = "vm.image.error.no_digest";
const ATTEMPTS_AGAIN: u32 = 5;
const HOLD: &str =
    "SELECT pg_advisory_xact_lock(hashtextextended('vm_image_copy:' || $1 || ':' || $2, 0))";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
pub(crate) struct Spot {
    pub(crate) image: Id,
    pub(crate) node: Id,
    pub(crate) storage: Id,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "lowercase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "lowercase")]
pub(crate) enum Stage {
    Fetching,
    Checking,
    Converting,
}

#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "lowercase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "lowercase")]
pub(crate) enum Change {
    Claim,
    Step {
        work: Id,
        state: Stage,
    },
    Ready {
        work: Id,
        digest: String,
        disk: i64,
    },
    Renew {
        work: Id,
        queued: bool,
    },
    Failed {
        work: Option<Id>,
        error: String,
        detail: Option<String>,
        held: bool,
    },
    Lost {
        digest: String,
    },
    Drop,
    Gone {
        drop: Id,
    },
}

#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
pub(crate) struct CopyChange {
    pub(crate) image: Id,
    pub(crate) node: Id,
    pub(crate) storage: Id,
    pub(crate) change: Change,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "lowercase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "lowercase")]
pub(crate) enum Verdict {
    Changed,
    Kept,
    Wait,
}

#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
pub(crate) struct Answer {
    pub(crate) verdict: Verdict,
}

enum Next {
    Keep,
    Wait,
    Write(Box<copy::Model>),
    Erase,
}

impl Stage {
    pub(crate) const fn state(self) -> CopyState {
        match self {
            Stage::Fetching => CopyState::Fetching,
            Stage::Checking => CopyState::Checking,
            Stage::Converting => CopyState::Converting,
        }
    }
}

pub(crate) fn change() -> FunctionDef {
    function::<CopyChange, Answer>(CHANGE)
        .kind(Kind::Action)
        .mode(Mode::Write)
        .level(Level::Admin)
        .unowned()
        .internal()
        .key("image")
        .handler(|call: Call<CopyChange>| async move {
            let verdict = changed(&call).await?;
            Ok(Answer { verdict })
        })
}

async fn changed(call: &Call<CopyChange>) -> Result<Verdict> {
    let CopyChange {
        image,
        node,
        storage,
        change,
    } = call.params();
    let spot = Spot {
        image: *image,
        node: *node,
        storage: *storage,
    };
    let tx = call.tx()?;
    let Some(image) = image::Entity::find_by_id(image.to_string())
        .lock_exclusive()
        .one(tx)
        .await?
    else {
        return Ok(Verdict::Kept);
    };
    hold(tx, node, storage).await?;
    let known = at(&spot).lock_exclusive().one(tx).await?;
    let is_known = known.is_some();
    match next(call, &spot, change, &image, known).await? {
        Next::Keep => return Ok(Verdict::Kept),
        Next::Wait => return Ok(Verdict::Wait),
        Next::Write(row) => {
            let row = copy::ActiveModel::from(*row).reset_all();
            if is_known {
                copy::Entity::update(row).exec(tx).await?;
            } else {
                copy::Entity::insert(row).exec_without_returning(tx).await?;
            }
        }
        Next::Erase => {
            copy::Entity::delete_by_id(key(&spot)).exec(tx).await?;
            let left = copy::Entity::find()
                .filter(copy::Column::ImageId.eq(image.id.as_str()))
                .count(tx)
                .await?;
            if left == 0 && image.state == image::DELETING {
                image.clone().delete(tx).await?;
            }
        }
    }
    announce(call, CHANGED, &image)?;
    Ok(Verdict::Changed)
}

pub(crate) async fn hold(tx: &Db, node: &Id, storage: &Id) -> Result<()> {
    tx.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        HOLD,
        [node.to_string().into(), storage.to_string().into()],
    ))
    .await?;
    Ok(())
}

async fn next(
    call: &Call<CopyChange>,
    spot: &Spot,
    change: &Change,
    image: &image::Model,
    known: Option<copy::Model>,
) -> Result<Next> {
    let tx = call.tx()?;
    let now = call.require::<dyn Clock>()?.now();
    let going = |copy: &copy::Model, work: &Id| copy.is_going() && copy.work() == Some(*work);
    let next = match (change, known) {
        (Change::Claim, known) => claimed(call, spot, image, known).await?,
        (Change::Step { work, state }, Some(copy))
            if going(&copy, work) && copy.digest.is_none() && !copy.is(state.state()) =>
        {
            write(copy::Model {
                state: state.state().as_str().to_owned(),
                seen_at: Some(now),
                ..copy
            })
        }
        (Change::Ready { work, digest, disk }, Some(copy)) if going(&copy, work) => {
            if *disk > image.min_disk_mib {
                image::ActiveModel {
                    id: Set(image.id.clone()),
                    min_disk_mib: Set(*disk),
                    updated_at: Set(now),
                    ..Default::default()
                }
                .update(tx)
                .await?;
            }
            write(copy::Model {
                state: CopyState::Ready.as_str().to_owned(),
                digest: Some(digest.clone()),
                numbers: Numbers::default(),
                error: None,
                error_detail: None,
                seen_at: Some(now),
                ..copy
            })
        }
        (Change::Renew { work, queued }, Some(copy)) if going(&copy, work) => {
            write(renewed(copy, *queued))
        }
        (
            Change::Failed {
                work,
                error,
                detail,
                held,
            },
            Some(copy),
        ) if (copy.is_going() || copy.is(CopyState::Failed)) && copy.work() == *work => {
            let attempt = copy.numbers.attempt.filter(|_| *held);
            write(failed(copy, attempt, error, detail.clone()))
        }
        (Change::Lost { digest }, Some(copy))
            if copy.is(CopyState::Ready) && copy.digest.as_ref() == Some(digest) =>
        {
            write(copy::Model {
                state: CopyState::Waiting.as_str().to_owned(),
                numbers: Numbers {
                    target: copy.digest,
                    ..copy.numbers
                },
                digest: None,
                task_id: None,
                ..copy
            })
        }
        (Change::Drop, Some(copy))
            if copy.is(CopyState::Dropping) && copy.numbers.drop.is_none() =>
        {
            dropped(tx, spot, copy).await?
        }
        (Change::Gone { drop }, Some(copy))
            if copy.is(CopyState::Dropping) && copy.numbers.drop == Some(*drop) =>
        {
            Next::Erase
        }
        _ => Next::Keep,
    };
    Ok(next)
}

async fn claimed(
    call: &Call<CopyChange>,
    spot: &Spot,
    image: &image::Model,
    known: Option<copy::Model>,
) -> Result<Next> {
    let waits = |copy: &copy::Model| copy.is(CopyState::Waiting);
    let is_new = known.as_ref().is_none_or(|copy| {
        (waits(copy) || copy.is(CopyState::Failed)) && copy.numbers.attempt.is_none()
    });
    if !is_new || image.state != image::ACTIVE {
        return Ok(Next::Keep);
    }
    let target = image
        .digest
        .as_deref()
        .ok_or_else(|| KeelError::conflict(NO_DIGEST))?;
    let tx = call.tx()?;
    let directory = call.require::<dyn NodeDirectory>()?;
    let rooms = directory.room(tx, &spot.node).await?;
    if !rooms.iter().any(|room| room.storage == spot.storage) {
        return Err(not_found());
    }
    if is_being_dropped(tx, spot, target).await? {
        return Ok(Next::Wait);
    }
    Ok(write(copy::Model {
        numbers: Numbers {
            target: Some(target.to_owned()),
            attempt: Some(Attempt::new()),
            ..Numbers::default()
        },
        task_id: known.filter(waits).and_then(|copy| copy.task_id),
        ..waiting(spot)
    }))
}

fn write(row: copy::Model) -> Next {
    Next::Write(Box::new(row))
}

pub(crate) fn waiting(spot: &Spot) -> copy::Model {
    copy::Model {
        image_id: spot.image.to_string(),
        node_id: spot.node.to_string(),
        storage_id: spot.storage.to_string(),
        digest: None,
        state: CopyState::Waiting.as_str().to_owned(),
        numbers: Numbers::default(),
        error: None,
        error_detail: None,
        task_id: None,
        seen_at: None,
    }
}

fn renewed(copy: copy::Model, queued: bool) -> copy::Model {
    let attempts = copy.numbers.attempts + u32::from(!queued);
    if attempts > ATTEMPTS_AGAIN {
        return failed(copy, None, INTERRUPTED, None);
    }
    copy::Model {
        state: CopyState::Waiting.as_str().to_owned(),
        numbers: Numbers {
            attempts,
            attempt: Some(Attempt::new()),
            ..copy.numbers
        },
        ..copy
    }
}

pub(crate) fn failed(
    copy: copy::Model,
    attempt: Option<Attempt>,
    error: &str,
    detail: Option<String>,
) -> copy::Model {
    copy::Model {
        state: CopyState::Failed.as_str().to_owned(),
        numbers: Numbers {
            target: copy.numbers.target,
            attempt,
            ..Numbers::default()
        },
        error: Some(error.to_owned()),
        error_detail: detail,
        ..copy
    }
}

async fn dropped(tx: &Db, spot: &Spot, copy: copy::Model) -> Result<Next> {
    let Some(sum) = copy.sum() else {
        return Ok(Next::Erase);
    };
    let is_alive =
        |copy: &copy::Model| !copy.is(CopyState::Dropping) && !copy.is(CopyState::Failed);
    if same_file(tx, spot, sum).await?.iter().any(is_alive) {
        return Ok(Next::Erase);
    }
    Ok(write(copy::Model {
        numbers: Numbers {
            target: copy.numbers.target,
            drop: Some(Id::generate()),
            ..Numbers::default()
        },
        ..copy
    }))
}

pub(crate) async fn is_being_dropped(db: &Db, spot: &Spot, sum: &str) -> Result<bool> {
    let copies = same_file(db, spot, sum).await?;
    if copies.iter().any(|copy| copy.is(CopyState::Dropping)) {
        return Ok(true);
    }
    let stray = (
        spot.node.to_string(),
        spot.storage.to_string(),
        sum.to_owned(),
    );
    Ok(stray::Entity::find_by_id(stray).one(db).await?.is_some())
}

async fn same_file(db: &Db, spot: &Spot, sum: &str) -> Result<Vec<copy::Model>> {
    let mut others = copy::Entity::find()
        .filter(copy::Column::NodeId.eq(spot.node.to_string()))
        .filter(copy::Column::StorageId.eq(spot.storage.to_string()))
        .filter(copy::Column::ImageId.ne(spot.image.to_string()))
        .all(db)
        .await?;
    others.retain(|copy| copy.sum() == Some(sum));
    Ok(others)
}

pub(crate) fn at(spot: &Spot) -> Select<copy::Entity> {
    copy::Entity::find_by_id(key(spot))
}

fn key(spot: &Spot) -> (String, String, String) {
    (
        spot.image.to_string(),
        spot.node.to_string(),
        spot.storage.to_string(),
    )
}
