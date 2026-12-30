use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::mem;
use std::sync::{Mutex, MutexGuard, PoisonError};

use keel::prelude::*;
use keel::sdk::chrono::{DateTime, TimeDelta, Utc};
use keel::sdk::futures::future::try_join_all;
use keel::sdk::sea_orm::{
    ActiveModelTrait, ColumnTrait, EntityTrait, QueryFilter, QuerySelect, Set,
};
use keel::sdk::serde_json;
use keel::sdk::system::CallerOptions;
use keel_system::cron::api::owner;
use keel_vm_agent::errors::passing;
use keel_vm_agent::images::ImagesFound;
use keel_vm_agent::names::{IMAGE_DROP, IMAGE_LIST};
use keel_vm_agent::ops::image::{ImageDropArgs, ImageListArgs};
use keel_vm_nodes::api::{Polled, Remote, Room};

use crate::delivery::{Links, StoredDelivery, named};
use crate::functions::parsed;
use crate::record::{Answer, Verdict, hold};
use crate::{copy, image, stray};

const CHANGE: &str = "vm.image.stray.change";
const KEPT_FOR: TimeDelta = TimeDelta::days(1);
const LISTED_EVERY: TimeDelta = TimeDelta::minutes(5);
const LONGEST_GAP: TimeDelta = TimeDelta::minutes(30);
const SUMS: [usize; 2] = [64, 128];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct Place {
    node: Id,
    storage: Id,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "lowercase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "lowercase")]
enum Change {
    Erase,
    Erased { operation: Id },
    Refused { operation: Id },
}

#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct StrayChange {
    node: Id,
    storage: Id,
    digest: String,
    change: Change,
}

struct Sight {
    asked: DateTime<Utc>,
    looked: Option<DateTime<Utc>>,
    since: BTreeMap<String, DateTime<Utc>>,
}

pub(crate) struct Sweeper {
    delivery: Arc<StoredDelivery>,
    seen: Mutex<HashMap<Place, Sight>>,
}

struct Visit<'a> {
    sweeper: &'a Sweeper,
    links: &'a Links,
    remote: Remote,
    request: String,
    place: Place,
    storage: &'a str,
    now: DateTime<Utc>,
}

impl Sweeper {
    pub(crate) fn new(delivery: Arc<StoredDelivery>) -> Self {
        Self {
            delivery,
            seen: Mutex::default(),
        }
    }

    pub(crate) async fn look(&self, polled: &Polled) -> Result<()> {
        let links = self.delivery.links()?;
        let node = polled.node;
        let mut rooms = links.directory.room(&links.db, &node).await?;
        rooms.retain(|room| room.prepared);
        self.seen().retain(|place, sight| {
            let is_kept =
                place.node != node || rooms.iter().any(|room| room.storage == place.storage);
            if !is_kept {
                sight.forget();
            }
            is_kept || !sight.is_due(polled.at)
        });
        let visits = rooms
            .iter()
            .map(|room| Visit::to(self, links, polled, room))
            .collect::<Result<Vec<_>>>()?;
        try_join_all(visits.iter().map(|visit| visit.look())).await?;
        Ok(())
    }

    fn seen(&self) -> MutexGuard<'_, HashMap<Place, Sight>> {
        self.seen.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Sight {
    fn begun(asked: DateTime<Utc>) -> Self {
        Self {
            asked,
            looked: None,
            since: BTreeMap::new(),
        }
    }

    fn is_due(&self, now: DateTime<Utc>) -> bool {
        !(TimeDelta::zero()..LISTED_EVERY).contains(&(now - self.asked))
    }

    fn is_unbroken(&self, now: DateTime<Utc>) -> bool {
        self.looked
            .is_some_and(|looked| (TimeDelta::zero()..=LONGEST_GAP).contains(&(now - looked)))
    }

    fn forget(&mut self) {
        self.looked = None;
        self.since.clear();
    }
}

impl<'a> Visit<'a> {
    fn to(sweeper: &'a Sweeper, links: &'a Links, polled: &Polled, room: &'a Room) -> Result<Self> {
        let request = Id::generate().to_string();
        Ok(Self {
            sweeper,
            links,
            remote: links.nodes.host(&polled.node, &request)?,
            request,
            place: Place {
                node: polled.node,
                storage: room.storage,
            },
            storage: &room.name,
            now: polled.at,
        })
    }

    async fn look(&self) -> Result<()> {
        if self.is_time_to_list() {
            self.list().await?;
        }
        for stray in marked(&self.links.db, &self.place).await? {
            self.erase(&stray).await?;
        }
        Ok(())
    }

    fn is_time_to_list(&self) -> bool {
        let mut seen = self.sweeper.seen();
        match seen.get_mut(&self.place) {
            Some(sight) if !sight.is_due(self.now) => false,
            Some(sight) => {
                sight.asked = self.now;
                true
            }
            None => {
                seen.insert(self.place, Sight::begun(self.now));
                true
            }
        }
    }

    async fn list(&self) -> Result<()> {
        let Links { db, .. } = self.links;
        let Place { node, storage } = self.place;
        let mut taken = owned(db, &self.place).await?;
        let args = ImageListArgs {
            storage: self.storage.to_owned(),
        };
        let found: ImagesFound = match self.remote.op(IMAGE_LIST, &args).await {
            Ok(found) => found,
            Err(error) => {
                let key = named(error.key());
                tracing::warn!(%node, %storage, name = self.storage, key, "the images that lie in a storage are not known");
                if !passing(error.key()) {
                    self.change_sight(Sight::forget);
                }
                return Ok(());
            }
        };
        taken.extend(owned(db, &self.place).await?);
        let lying = found.images.into_iter().map(|image| image.digest);
        let strays = lying
            .chain(found.broken)
            .filter(|digest| is_a_sum(digest) && !taken.contains(digest))
            .collect();
        let known = marked(db, &self.place).await?;
        let mut due = self.noticed(strays);
        due.retain(|digest| known.iter().all(|stray| stray.digest != *digest));
        for digest in due {
            self.change(&digest, Change::Erase).await?;
        }
        Ok(())
    }

    fn noticed(&self, strays: BTreeSet<String>) -> Vec<String> {
        let Place { node, storage } = self.place;
        let mut seen = self.sweeper.seen();
        let sight = seen
            .entry(self.place)
            .or_insert_with(|| Sight::begun(self.now));
        if !sight.is_unbroken(self.now) {
            sight.forget();
        }
        let known = mem::take(&mut sight.since);
        let mut due = Vec::new();
        for digest in strays {
            let since = known.get(&digest).copied().unwrap_or_else(|| {
                tracing::warn!(%node, %storage, name = self.storage, digest, "a file in the storage is the image of nobody, it is erased if it stays so for a day");
                self.now
            });
            if self.now - since >= KEPT_FOR {
                due.push(digest.clone());
            }
            sight.since.insert(digest, since);
        }
        sight.looked = Some(self.now);
        due
    }

    async fn erase(&self, stray: &stray::Model) -> Result<()> {
        let Place { node, storage } = self.place;
        let digest = stray.digest.as_str();
        let operation = parsed(digest, "operation", &stray.operation)?;
        let args = ImageDropArgs {
            operation,
            storage: self.storage.to_owned(),
            digest: digest.to_owned(),
        };
        let Err(error) = self.remote.op::<_, ()>(IMAGE_DROP, &args).await else {
            self.change(digest, Change::Erased { operation }).await?;
            self.change_sight(|sight| {
                sight.since.remove(digest);
            });
            return Ok(());
        };
        let key = named(error.key());
        tracing::warn!(%node, %storage, name = self.storage, digest, key, "a file that is the image of nobody is not erased yet");
        if passing(error.key()) {
            return Ok(());
        }
        self.change(digest, Change::Refused { operation }).await?;
        self.change_sight(|sight| {
            sight.since.insert(digest.to_owned(), self.now);
        });
        Ok(())
    }

    fn change_sight(&self, change: impl FnOnce(&mut Sight)) {
        if let Some(sight) = self.sweeper.seen().get_mut(&self.place) {
            change(sight);
        }
    }

    async fn change(&self, digest: &str, change: Change) -> Result<()> {
        let Place { node, storage } = self.place;
        let params = serde_json::to_value(StrayChange {
            node,
            storage,
            digest: digest.to_owned(),
            change,
        })?;
        let options = CallerOptions {
            request_id: Some(self.request.clone()),
            task: None,
        };
        let caller = &self.links.caller;
        caller.call(owner(), CHANGE, params, options).await?;
        Ok(())
    }
}

pub(crate) fn change() -> FunctionDef {
    function::<StrayChange, Answer>(CHANGE)
        .kind(Kind::Action)
        .mode(Mode::Write)
        .level(Level::Admin)
        .unowned()
        .internal()
        .key("digest")
        .audit_result()
        .handler(|call: Call<StrayChange>| async move {
            let is_changed = changed(&call).await?;
            Ok(Answer {
                verdict: if is_changed {
                    Verdict::Changed
                } else {
                    Verdict::Kept
                },
            })
        })
}

async fn changed(call: &Call<StrayChange>) -> Result<bool> {
    let StrayChange {
        node,
        storage,
        digest,
        change,
    } = call.params();
    let place = Place {
        node: *node,
        storage: *storage,
    };
    let tx = call.tx()?;
    hold(tx, node, storage).await?;
    let key = (node.to_string(), storage.to_string(), digest.clone());
    let known = stray::Entity::find_by_id(key.clone()).one(tx).await?;
    match (change, known) {
        (Change::Erase, None) => {
            if owned(tx, &place).await?.contains(digest) {
                return Ok(false);
            }
            stray::ActiveModel {
                node_id: Set(key.0),
                storage_id: Set(key.1),
                digest: Set(key.2),
                operation: Set(Id::generate().to_string()),
                created_at: Set(call.require::<dyn Clock>()?.now()),
            }
            .insert(tx)
            .await?;
            Ok(true)
        }
        (Change::Erased { operation } | Change::Refused { operation }, Some(stray))
            if stray.operation == operation.to_string() =>
        {
            stray::Entity::delete_by_id(key).exec(tx).await?;
            Ok(true)
        }
        _ => Ok(false),
    }
}

async fn marked(db: &Db, place: &Place) -> Result<Vec<stray::Model>> {
    let marked = stray::Entity::find()
        .filter(stray::Column::NodeId.eq(place.node.to_string()))
        .filter(stray::Column::StorageId.eq(place.storage.to_string()))
        .all(db)
        .await?;
    Ok(marked)
}

async fn owned(db: &Db, place: &Place) -> Result<BTreeSet<String>> {
    let images: Vec<Option<String>> = image::Entity::find()
        .select_only()
        .column(image::Column::Digest)
        .into_tuple()
        .all(db)
        .await?;
    let copies = copy::Entity::find()
        .filter(copy::Column::NodeId.eq(place.node.to_string()))
        .filter(copy::Column::StorageId.eq(place.storage.to_string()))
        .all(db)
        .await?;
    let of_copies = copies.into_iter().flat_map(|copy| {
        let old = copy.numbers.old.map(|old| old.digest);
        [copy.digest, copy.numbers.target, old]
    });
    Ok(images.into_iter().chain(of_copies).flatten().collect())
}

fn is_a_sum(digest: &str) -> bool {
    let is_a_digit = |byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f');
    SUMS.contains(&digest.len()) && digest.bytes().all(is_a_digit)
}
