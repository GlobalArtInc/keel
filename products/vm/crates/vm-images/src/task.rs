use std::collections::BTreeSet;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use keel::prelude::*;
use keel::sdk::sea_orm::{
    ActiveModelTrait, ColumnTrait, Condition, EntityTrait, QueryFilter, QueryOrder, QuerySelect,
};
use keel::sdk::serde_json;
use keel::sdk::system::{CallerOptions, TaskRunner, TaskSpec};
use keel::sdk::tokio::time::Instant;
use keel::sdk::{TaskHandle, TaskStop};
use keel::types::{ErrorCode, TaskState, TaskTitle};
use keel_system::cron::api::owner;
use keel_vm_nodes::api::{NodeCard, NodeDirectory, Room};

use crate::api::{CopyState, Delivered, Watch};
use crate::copy::{Numbers, Reason};
use crate::delivery::{StoredDelivery, UNKNOWN};
use crate::functions::{announce, parsed};
use crate::record::{CANCELLED, CHANGED, NO_STORAGE, Spot, failed, waiting};
use crate::{copy, image};

const DISTRIBUTE: &str = "vm.image.distribute";
const TEND: &str = "vm.image.copy.tend";
const CLASS: &str = "vm.image";
const DELIVERING: &str = "vm.image.task.distribute";
const ERASING: &str = "vm.image.task.erase";
const WRITTEN: &str = "vm.image.task.written";
const TOLD_EVERY: Duration = Duration::from_secs(10);

struct OfTask {
    task: Option<TaskHandle>,
    patience: Duration,
    told: Mutex<Option<Instant>>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Tend {
    node: Id,
}

struct Errand {
    row: copy::Model,
    former: Option<copy::Model>,
    needs_a_task: bool,
}

struct Ward<'a> {
    db: &'a Db,
    directory: &'a dyn NodeDirectory,
    runner: &'a dyn TaskRunner,
    node: Id,
}

#[async_trait]
impl Watch for OfTask {
    async fn stop(&self) -> Result<Option<TaskStop>> {
        Ok(self.task.as_ref().and_then(TaskHandle::stop))
    }

    fn patience(&self) -> Option<Duration> {
        Some(self.patience)
    }

    async fn written(&self, bytes: u64) {
        let is_due = {
            let mut told = self.told.lock().unwrap_or_else(PoisonError::into_inner);
            let is_due = told.is_none_or(|at| at.elapsed() >= TOLD_EVERY);
            if is_due {
                *told = Some(Instant::now());
            }
            is_due
        };
        if is_due
            && let Some(task) = &self.task
            && let Err(error) = task.progress(bytes >> 20, None, Some(WRITTEN)).await
        {
            tracing::warn!(task = %task.id(), error = %error, "how far the delivery of an image is was not kept");
        }
    }
}

pub(crate) fn distribute(delivery: Arc<StoredDelivery>) -> FunctionDef {
    function::<Spot, ()>(DISTRIBUTE)
        .kind(Kind::Action)
        .mode(Mode::Read)
        .level(Level::Admin)
        .unowned()
        .internal()
        .class(CLASS)
        .resumable()
        .handler(move |call: Call<Spot>| {
            let delivery = Arc::clone(&delivery);
            async move { distributed(&call, &delivery).await }
        })
}

async fn distributed(call: &Call<Spot>, delivery: &StoredDelivery) -> Result<()> {
    let spot = *call.params();
    let watch = OfTask {
        task: call.task().cloned(),
        patience: delivery.links()?.config.patience(),
        told: Mutex::default(),
    };
    let told = match delivery.go_on(spot, &watch).await {
        Ok(told) => told,
        Err(error) => {
            if let Err(untold) = delivery.stumbled(spot, &error).await {
                let Spot { image, node, .. } = spot;
                tracing::error!(%image, %node, error = %untold, "why a delivery stopped is not written down");
            }
            return Err(error);
        }
    };
    match (told, &watch.task) {
        (Delivered::Stopped(stop), Some(task)) => {
            if stop == TaskStop::Cancelled
                && let Err(error) = delivery.give_up(spot).await
            {
                let Spot { image, node, .. } = spot;
                tracing::error!(%image, %node, error = %error, "a cancelled delivery is not cleared yet, the next look at the node goes on with it");
            }
            Err(task.stopped(stop))
        }
        (Delivered::Failed { error, detail }, _) => {
            Err(KeelError::unavailable(error).param("detail", detail.unwrap_or_default()))
        }
        (Delivered::Gone, _) => {
            delivery.links()?.nodes.poke(&spot.node);
            Ok(())
        }
        (Delivered::Ready { .. } | Delivered::Silent | Delivered::Stopped(_), _) => Ok(()),
    }
}

pub(crate) async fn look(delivery: &StoredDelivery, node: Id) -> Result<()> {
    let links = delivery.links()?;
    let ward = Ward {
        db: &links.db,
        directory: links.directory.as_ref(),
        runner: links.runner.as_ref(),
        node,
    };
    if !ward.errands().await?.is_empty() {
        let params = serde_json::to_value(Tend { node })?;
        let options = CallerOptions::default();
        links.caller.call(owner(), TEND, params, options).await?;
    }
    Ok(())
}

pub(crate) fn tend() -> FunctionDef {
    function::<Tend, ()>(TEND)
        .kind(Kind::Action)
        .mode(Mode::Write)
        .level(Level::Admin)
        .unowned()
        .internal()
        .key("node")
        .handler(|call: Call<Tend>| async move { tended(&call).await })
}

async fn tended(call: &Call<Tend>) -> Result<()> {
    let tx = call.tx()?;
    let directory = call.require::<dyn NodeDirectory>()?;
    let runner = call.require::<dyn TaskRunner>()?;
    let ward = Ward {
        db: tx,
        directory: directory.as_ref(),
        runner: runner.as_ref(),
        node: call.params().node,
    };
    let expected = ward.errands().await?;
    let expected: BTreeSet<&str> = expected
        .iter()
        .map(|errand| errand.row.image_id.as_str())
        .collect();
    let held: Vec<image::Model> = image::Entity::find()
        .filter(image::Column::Id.is_in(expected))
        .order_by_asc(image::Column::Id)
        .lock_exclusive()
        .all(tx)
        .await?;
    for errand in ward.errands().await? {
        let Errand {
            mut row,
            former,
            needs_a_task,
        } = errand;
        let Some(image) = held.iter().find(|image| image.id == row.image_id) else {
            continue;
        };
        if needs_a_task {
            row.task_id = Some(enqueued(call, &runner, &row, image).await?.to_string());
        }
        let is_news = former
            .as_ref()
            .is_none_or(|former| (&former.state, &former.error) != (&row.state, &row.error));
        let row = copy::ActiveModel::from(row).reset_all();
        if former.is_some() {
            copy::Entity::update(row).exec(tx).await?;
        } else {
            copy::Entity::insert(row).exec_without_returning(tx).await?;
        }
        if is_news {
            announce(call, CHANGED, image)?;
        }
    }
    Ok(())
}

async fn enqueued(
    call: &Call<Tend>,
    runner: &Arc<dyn TaskRunner>,
    row: &copy::Model,
    image: &image::Model,
) -> Result<Id> {
    let (image_id, node, storage) = (&row.image_id, &row.node_id, &row.storage_id);
    let tx = call.tx()?;
    let spec = TaskSpec {
        function: DISTRIBUTE.to_owned(),
        params: json!({ "image": image_id, "node": node, "storage": storage }),
        principal: owner(),
        class: CLASS.to_owned(),
        sequence: vec![format!("{image_id}:{node}:{storage}")],
        resumable: true,
        request_id: Some(call.request_id().to_owned()),
    };
    let task = runner.enqueue(tx, spec).await?;
    let title = if row.is_going() { DELIVERING } else { ERASING };
    let title = TaskTitle::new(title)?.with("name", image.name.as_str())?;
    runner.title(tx, task, title).await?;
    let runner = Arc::clone(runner);
    call.after_commit(move |_| async move { runner.wake(task).await });
    Ok(task)
}

impl Ward<'_> {
    async fn errands(&self) -> Result<Vec<Errand>> {
        let Some(card) = self.directory.node(self.db, &self.node).await? else {
            return Ok(Vec::new());
        };
        let rooms = self.directory.room(self.db, &self.node).await?;
        let copies = self.copies_on(&self.node).await?;
        let mut errands = Vec::new();
        for copy in &copies {
            if let Some(row) = self.gone_on(copy, &rooms).await? {
                errands.push(Errand {
                    former: Some(copy.clone()),
                    needs_a_task: !row.rests() && !is_shut(&row, &rooms),
                    row,
                });
            }
        }
        errands.extend(self.placed(&card, &rooms, &copies).await?);
        Ok(errands)
    }

    async fn gone_on(&self, copy: &copy::Model, rooms: &[Room]) -> Result<Option<copy::Model>> {
        if copy.rests() {
            return Ok(None);
        }
        let Some(end) = self.end_of_its_task(copy).await? else {
            return Ok(None);
        };
        if copy.is_going() {
            let fails = |error| Some(failed(copy.clone(), copy.numbers.attempt, error, None));
            if end == TaskState::Cancelled {
                return Ok(fails(CANCELLED));
            }
            let is_lost = if copy.is_refreshed() {
                room_of(copy, rooms).is_none()
            } else {
                !is_open(copy, rooms)
            };
            if is_lost {
                return Ok(fails(NO_STORAGE));
            }
        }
        if is_shut(copy, rooms) {
            return Ok(None);
        }
        let failures = if end == TaskState::Failed {
            copy.numbers.failures + 1
        } else {
            0
        };
        let copy = copy::Model {
            numbers: Numbers {
                failures,
                ..copy.numbers.clone()
            },
            ..copy.clone()
        };
        Ok(Some(if copy.is_exhausted() {
            given_up(copy)
        } else {
            copy
        }))
    }

    async fn placed(
        &self,
        card: &NodeCard,
        rooms: &[Room],
        copies: &[copy::Model],
    ) -> Result<Vec<Errand>> {
        let Some(arch) = card.arch.as_ref().filter(|_| card.takes_machines()) else {
            return Ok(Vec::new());
        };
        let roomy: Vec<&Room> = rooms
            .iter()
            .filter(|room| room.clones && !room.closed(0))
            .collect();
        if roomy.is_empty() {
            return Ok(Vec::new());
        }
        let images = image::Entity::find()
            .filter(image::Column::State.eq(image::ACTIVE))
            .filter(
                Condition::any()
                    .add(image::Column::Digest.is_not_null())
                    .add(image::Column::Catalog.is_not_null()),
            )
            .filter(image::Column::Arch.eq(arch.as_str()))
            .order_by_asc(image::Column::Id)
            .all(self.db)
            .await?;
        let held = self.held(&card.cluster, &images).await?;
        let mut errands = Vec::new();
        for image in images.iter().filter(|image| !held.contains(&image.id)) {
            let there = |storage: &Id| {
                let storage = storage.to_string();
                let mut copies = copies.iter();
                copies.find(|copy| copy.image_id == image.id && copy.storage_id == storage)
            };
            let is_free = |room: &&&Room| {
                there(&room.storage).is_none_or(|copy| copy.rests() && copy.failed_with(NO_STORAGE))
            };
            let free = roomy.iter().filter(is_free);
            let Some(room) = free.max_by_key(|room| room.free_mib) else {
                continue;
            };
            let known = there(&room.storage).cloned();
            let former = known.clone();
            let row = match known {
                Some(copy) => copy.tried_again(None),
                None => waiting(&Spot {
                    image: parsed(&image.id, "id", &image.id)?,
                    node: self.node,
                    storage: room.storage,
                }),
            };
            errands.push(Errand {
                row,
                former,
                needs_a_task: true,
            });
        }
        Ok(errands)
    }

    async fn held(&self, cluster: &Id, images: &[image::Model]) -> Result<BTreeSet<String>> {
        let images = images.iter().map(|image| image.id.as_str());
        let copies = copy::Entity::find()
            .filter(copy::Column::ImageId.is_in(images))
            .all(self.db)
            .await?;
        let mut held = BTreeSet::new();
        if copies.is_empty() {
            return Ok(held);
        }
        for node in self.directory.nodes(self.db, cluster).await? {
            let name = node.id.to_string();
            if copies.iter().all(|copy| copy.node_id != name) {
                continue;
            }
            let rooms = self.directory.room(self.db, &node.id).await?;
            let there = copies.iter().filter(|copy| copy.node_id == name);
            let holding = there.filter(|copy| holds(copy, &rooms));
            held.extend(holding.map(|copy| copy.image_id.clone()));
        }
        Ok(held)
    }

    async fn copies_on(&self, node: &Id) -> Result<Vec<copy::Model>> {
        let copies = copy::Entity::find()
            .filter(copy::Column::NodeId.eq(node.to_string()))
            .order_by_asc(copy::Column::ImageId)
            .order_by_asc(copy::Column::StorageId)
            .all(self.db)
            .await?;
        Ok(copies)
    }

    async fn end_of_its_task(&self, copy: &copy::Model) -> Result<Option<TaskState>> {
        let Some(task) = copy.task_id.as_deref().and_then(|id| id.parse().ok()) else {
            return Ok(Some(TaskState::Done));
        };
        match self.runner.state(task).await {
            Ok(TaskState::Queued | TaskState::Running | TaskState::Interrupted) => Ok(None),
            Ok(end) => Ok(Some(end)),
            Err(error) if error.code() == ErrorCode::NotFound => Ok(Some(TaskState::Done)),
            Err(error) => Err(error),
        }
    }
}

fn room_of<'a>(copy: &copy::Model, rooms: &'a [Room]) -> Option<&'a Room> {
    rooms
        .iter()
        .find(|room| room.storage.to_string() == copy.storage_id)
}

fn is_open(copy: &copy::Model, rooms: &[Room]) -> bool {
    room_of(copy, rooms).is_some_and(|room| room.prepared)
}

fn is_shut(copy: &copy::Model, rooms: &[Room]) -> bool {
    room_of(copy, rooms).is_some_and(|room| !room.prepared)
}

fn given_up(copy: copy::Model) -> copy::Model {
    let reason = copy.numbers.reason.clone().unwrap_or_else(|| Reason {
        error: UNKNOWN.to_owned(),
        detail: None,
    });
    let Reason { error, detail } = reason;
    if copy.is_going() {
        let attempt = copy.numbers.attempt;
        return failed(copy, attempt, &error, detail);
    }
    match copy.error {
        Some(_) => copy,
        None => copy::Model {
            error: Some(error),
            error_detail: detail,
            ..copy
        },
    }
}

fn holds(copy: &copy::Model, rooms: &[Room]) -> bool {
    if copy.is(CopyState::Failed) {
        !copy.failed_with(NO_STORAGE)
    } else {
        !copy.is(CopyState::Dropping) && is_open(copy, rooms)
    }
}
