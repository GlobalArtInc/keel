use keel::prelude::*;
use keel::sdk::sea_orm::{
    ActiveModelTrait, ColumnTrait, ConnectionTrait, DbBackend, EntityTrait, ModelTrait,
    PaginatorTrait, QueryFilter, QuerySelect, Select, Set, Statement,
};
use keel_vm_nodes::api::{NodeDirectory, Room};

use crate::api::CopyState;
use crate::copy::{Attempt, Numbers, Old, Reason};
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
        #[serde(default)]
        mismatched: bool,
    },
    Void {
        work: Id,
    },
    Shed {
        drop: Id,
    },
    Failed {
        work: Option<Id>,
        error: String,
        detail: Option<String>,
        held: bool,
    },
    Stumbled {
        error: String,
        detail: Option<String>,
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
    let going = |copy: &copy::Model, work: &Id| {
        copy.is_going() && copy.work() == Some(*work) && !copy.numbers.void
    };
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
            let old = match &copy.digest {
                Some(old) if old != digest => left(tx, spot, old).await?,
                _ => None,
            };
            write(copy::Model {
                state: CopyState::Ready.as_str().to_owned(),
                digest: Some(digest.clone()),
                numbers: Numbers {
                    old,
                    ..Numbers::default()
                },
                error: None,
                error_detail: None,
                seen_at: Some(now),
                ..copy
            })
        }
        (
            Change::Renew {
                work,
                queued,
                mismatched,
            },
            Some(copy),
        ) if going(&copy, work) => write(renewed(copy, image, *queued, *mismatched)),
        (Change::Void { work }, Some(copy)) if copy.numbers.void && copy.work() == Some(*work) => {
            write(copy::Model {
                numbers: Numbers {
                    attempt: None,
                    void: false,
                    ..copy.numbers
                },
                ..copy
            })
        }
        (Change::Shed { drop }, Some(copy))
            if copy
                .numbers
                .old
                .as_ref()
                .is_some_and(|old| old.drop == *drop) =>
        {
            write(copy::Model {
                numbers: Numbers {
                    old: None,
                    ..copy.numbers
                },
                ..copy
            })
        }
        (
            Change::Failed {
                work,
                error,
                detail,
                held,
            },
            Some(copy),
        ) if (copy.is_going() || copy.has_failed())
            && copy.work() == *work
            && !copy.numbers.void =>
        {
            let attempt = copy.numbers.attempt.filter(|_| *held);
            write(failed(copy, attempt, error, detail.clone()))
        }
        (Change::Stumbled { error, detail }, Some(copy)) if !copy.rests() => {
            let reason = Reason {
                error: error.clone(),
                detail: detail.clone(),
            };
            write(copy::Model {
                numbers: Numbers {
                    reason: Some(reason),
                    ..copy.numbers
                },
                ..copy
            })
        }
        (Change::Lost { digest }, Some(copy))
            if copy.is(CopyState::Ready) && copy.digest.as_ref() == Some(digest) =>
        {
            write(copy::Model {
                state: CopyState::Waiting.as_str().to_owned(),
                numbers: Numbers {
                    target: copy.numbers.target.or(copy.digest),
                    failures: 0,
                    reason: None,
                    ..copy.numbers
                },
                digest: None,
                error: None,
                error_detail: None,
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
    let waits = |copy: &copy::Model| copy.is(CopyState::Waiting) || copy.is_refreshed();
    let is_new = known.as_ref().is_none_or(|copy| {
        (waits(copy) || copy.is(CopyState::Failed))
            && copy.numbers.attempt.is_none()
            && copy.numbers.old.is_none()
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
    let is_the_storage = |room: &Room| room.storage == spot.storage && !room.is_away();
    let is_there = rooms.iter().any(is_the_storage);
    if !is_there || directory.is_being_deleted(tx, &spot.storage).await? {
        return Err(not_found());
    }
    let known = known.unwrap_or_else(|| waiting(spot));
    if known.is_refreshed() && known.digest.as_deref() == Some(target) {
        return Ok(write(known.tried_again(Some(target.to_owned()))));
    }
    if is_being_dropped(tx, spot, target).await? {
        return Ok(Next::Wait);
    }
    let numbers = Numbers {
        target: Some(target.to_owned()),
        attempt: Some(Attempt::new()),
        ..known.numbers.clone()
    };
    Ok(write(if known.is_refreshed() {
        copy::Model { numbers, ..known }
    } else {
        copy::Model {
            numbers,
            task_id: known.task_id.clone().filter(|_| waits(&known)),
            ..waiting(spot)
        }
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

fn renewed(copy: copy::Model, image: &image::Model, queued: bool, mismatched: bool) -> copy::Model {
    let attempts = copy.numbers.attempts + u32::from(!queued);
    if attempts > ATTEMPTS_AGAIN {
        return failed(copy, None, INTERRUPTED, None);
    }
    let of_the_catalogue = image.digest.clone().filter(|_| image.catalog.is_some());
    let is_the_same = of_the_catalogue.is_none() || of_the_catalogue == copy.numbers.target;
    let state = if copy.is_refreshed() {
        CopyState::Ready
    } else {
        CopyState::Waiting
    };
    copy::Model {
        state: state.as_str().to_owned(),
        numbers: Numbers {
            attempts,
            target: of_the_catalogue.or(copy.numbers.target),
            attempt: is_the_same.then(Attempt::new),
            mismatched: copy.numbers.mismatched || mismatched,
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
    let is_there = copy.is(CopyState::Ready);
    let state = if is_there {
        CopyState::Ready
    } else {
        CopyState::Failed
    };
    copy::Model {
        state: state.as_str().to_owned(),
        numbers: Numbers {
            target: copy.numbers.target.filter(|_| !is_there),
            attempt,
            old: copy.numbers.old,
            ..Numbers::default()
        },
        error: Some(error.to_owned()),
        error_detail: detail,
        ..copy
    }
}

async fn dropped(tx: &Db, spot: &Spot, copy: copy::Model) -> Result<Next> {
    if let (Some(digest), Some(target)) = (&copy.digest, &copy.numbers.target)
        && digest != target
    {
        let old = left(tx, spot, target).await?;
        return Ok(write(copy::Model {
            numbers: Numbers {
                old,
                ..Numbers::default()
            },
            ..copy
        }));
    }
    let Some(sum) = copy.sum() else {
        return Ok(Next::Erase);
    };
    if is_needed(tx, spot, sum).await? {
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
    if neighbours(db, spot)
        .await?
        .iter()
        .any(|copy| copy.drops(sum))
    {
        return Ok(true);
    }
    let stray = (
        spot.node.to_string(),
        spot.storage.to_string(),
        sum.to_owned(),
    );
    Ok(stray::Entity::find_by_id(stray).one(db).await?.is_some())
}

async fn left(db: &Db, spot: &Spot, sum: &str) -> Result<Option<Old>> {
    let is_needed = is_needed(db, spot, sum).await?;
    Ok((!is_needed).then(|| Old {
        digest: sum.to_owned(),
        drop: Id::generate(),
    }))
}

async fn is_needed(db: &Db, spot: &Spot, sum: &str) -> Result<bool> {
    let is_alive =
        |copy: &copy::Model| !copy.is(CopyState::Dropping) && !copy.is(CopyState::Failed);
    let copies = neighbours(db, spot).await?;
    Ok(copies.iter().any(|copy| is_alive(copy) && copy.uses(sum)))
}

async fn neighbours(db: &Db, spot: &Spot) -> Result<Vec<copy::Model>> {
    let copies = copy::Entity::find()
        .filter(copy::Column::NodeId.eq(spot.node.to_string()))
        .filter(copy::Column::StorageId.eq(spot.storage.to_string()))
        .filter(copy::Column::ImageId.ne(spot.image.to_string()))
        .all(db)
        .await?;
    Ok(copies)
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
