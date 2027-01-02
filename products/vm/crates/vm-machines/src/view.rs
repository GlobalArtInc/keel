use std::collections::{BTreeSet, HashMap};

use keel::prelude::*;
use keel::sdk::sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder, Select};
use keel::sdk::serde_json;
use keel::sdk::system::{Caller, CallerOptions, Texts};
use keel_system::cron::api::owner;
use keel_vm_nodes::api::{NodeCard, NodeDirectory};

use crate::close::ORDER;
use crate::{interface, interface_address, machine, operation};

const NOT_FOUND: &str = "keel.error.not_found";
const NO_TRANSACTION: &str = "keel.error.read_call_has_no_transaction";
const CLUSTERS: &str = "vm.node.cluster.options";
const IMAGES: &str = "vm.image.options";
const UNIT: &str = "vm.machine.unit";
const OF_THE_HOST: &str = "host.error.";
const OF_THE_STORAGE: [&str; 2] = ["vm.image.error.storage", "vm.image.error.room"];
const OF_THE_OPERATION: [&str; 3] = [operation::KIND, operation::ROW, ORDER];
const HOST: &str = "vm.machine.error.host";
const UNTOLD: &str = "-";
const MIB_IN_GIB: i64 = 1024;
const MAX_OPTIONS: usize = 100;

pub(crate) struct Words<'a> {
    texts: Arc<dyn Texts>,
    lang: &'a str,
    is_admin: bool,
}

impl<'a> Words<'a> {
    pub(crate) fn of<P: Send + Sync>(call: &'a Call<P>) -> Result<Self> {
        Ok(Self {
            texts: call.require::<dyn Texts>()?,
            lang: call.principal().lang.as_str(),
            is_admin: is_admin(call),
        })
    }

    pub(crate) fn say(&self, key: &str, params: &Value) -> String {
        self.texts
            .text(self.lang, key, params)
            .unwrap_or_else(|| key.to_owned())
    }

    pub(crate) fn reason(&self, key: &str, detail: Option<&str>, about: &About<'_>) -> String {
        let is_inner = key.starts_with(OF_THE_HOST) || OF_THE_STORAGE.contains(&key);
        if is_inner && !self.is_admin {
            return self.say(HOST, &json!({}));
        }
        let id = if OF_THE_OPERATION.contains(&key) {
            about.operation.unwrap_or(UNTOLD)
        } else {
            about.machine
        };
        let told = detail.filter(|_| self.is_admin).unwrap_or(UNTOLD);
        let params = json!({ "id": id, "detail": told, "member": told });
        self.say(key, &params)
    }

    pub(crate) fn size(&self, mib: i64) -> String {
        let (unit, number) = if mib % MIB_IN_GIB == 0 {
            ("gib", mib / MIB_IN_GIB)
        } else {
            ("mib", mib)
        };
        self.say(&format!("{UNIT}.{unit}"), &json!({ "number": number }))
    }
}

pub(crate) struct About<'a> {
    pub(crate) machine: &'a str,
    pub(crate) operation: Option<&'a str>,
}

pub(crate) struct Card {
    pub(crate) row: interface::Model,
    pub(crate) addresses: Vec<String>,
}

pub(crate) fn not_found() -> KeelError {
    KeelError::not_found(NOT_FOUND)
}

pub(crate) fn within_transaction(tx: &Db) -> Result<()> {
    if tx.is_transaction() {
        Ok(())
    } else {
        Err(KeelError::internal(NO_TRANSACTION))
    }
}

pub(crate) fn is_admin<P>(call: &Call<P>) -> bool {
    call.principal().level >= Level::Admin
}

pub(crate) fn living<P>(call: &Call<P>) -> Select<machine::Entity> {
    allowed(call).filter(machine::Column::DeletedAt.is_null())
}

fn allowed<P>(call: &Call<P>) -> Select<machine::Entity> {
    call.account_scope().apply(machine::Entity::find())
}

pub(crate) async fn reached<P: Send + Sync>(call: &Call<P>, id: &str) -> Result<machine::Model> {
    let machine = known(call, id).await?;
    if machine.deleted_at.is_none() || operation::is_never_made(call.db(), &machine.id).await? {
        Ok(machine)
    } else {
        Err(not_found())
    }
}

pub(crate) async fn remembered<P: Send + Sync>(call: &Call<P>, id: &str) -> Result<machine::Model> {
    if is_admin(call) {
        known(call, id).await
    } else {
        reached(call, id).await
    }
}

async fn known<P: Send + Sync>(call: &Call<P>, id: &str) -> Result<machine::Model> {
    let select = allowed(call).filter(machine::Column::Id.eq(id));
    select.one(call.db()).await?.ok_or_else(not_found)
}

pub(crate) async fn cards(db: &Db, machines: &[&str]) -> Result<HashMap<String, Vec<Card>>> {
    let rows = interface::Entity::find()
        .filter(interface::Column::MachineId.is_in(machines.iter().copied()))
        .order_by_asc(interface::Column::Position)
        .all(db)
        .await?;
    let mut addresses: HashMap<String, Vec<String>> = HashMap::new();
    let held = interface_address::Entity::find()
        .filter(
            interface_address::Column::InterfaceId.is_in(rows.iter().map(|row| row.id.as_str())),
        )
        .order_by_asc(interface_address::Column::Position)
        .all(db)
        .await?;
    for row in held {
        addresses.entry(row.interface_id).or_default().push(row.ip);
    }
    let mut cards: HashMap<String, Vec<Card>> = HashMap::new();
    for row in rows {
        let addresses = addresses.remove(&row.id).unwrap_or_default();
        cards
            .entry(row.machine_id.clone())
            .or_default()
            .push(Card { row, addresses });
    }
    Ok(cards)
}

pub(crate) fn first_address(cards: &[Card]) -> Option<String> {
    let mut all = cards.iter().flat_map(|card| &card.addresses);
    all.clone()
        .find(|ip| !ip.contains(':'))
        .or_else(|| all.next())
        .cloned()
}

pub(crate) async fn clusters<P: Send + Sync>(call: &Call<P>) -> Result<Vec<Choice>> {
    let caller = call.require::<dyn Caller>()?;
    let mut found: Vec<Choice> = Vec::new();
    let mut query = json!({ "limit": MAX_OPTIONS });
    loop {
        let options = CallerOptions {
            request_id: Some(call.request_id().to_owned()),
            task: None,
        };
        let answer = caller
            .call(owner(), CLUSTERS, query.clone(), options)
            .await?;
        let page: Choices = serde_json::from_value(answer)?;
        found.extend(page.data);
        match found.last() {
            Some(last) if page.more => query["cursor"] = json!(last.value),
            _ => return Ok(found),
        }
    }
}

pub(crate) async fn nodes<P: Send + Sync>(call: &Call<P>) -> Result<Vec<NodeCard>> {
    let directory = call.require::<dyn NodeDirectory>()?;
    let mut nodes = Vec::new();
    for cluster in clusters(call).await? {
        let id = cluster.value.parse().map_err(|_| {
            KeelError::internal("keel.error.internal").param("cluster", cluster.value.as_str())
        })?;
        nodes.extend(directory.nodes(call.db(), &id).await?);
    }
    nodes.sort_by_key(|node| node.id);
    Ok(nodes)
}

pub(crate) async fn systems<P: Send + Sync>(
    call: &Call<P>,
    machines: &[machine::Model],
) -> Result<HashMap<String, String>> {
    let images: BTreeSet<&str> = machines
        .iter()
        .filter_map(|machine| machine.image_id.as_deref())
        .collect();
    let images: Vec<&str> = images.into_iter().collect();
    let mut names = HashMap::new();
    for some in images.chunks(MAX_OPTIONS) {
        let query = json!({ "limit": MAX_OPTIONS, "values": some });
        let page: Choices = serde_json::from_value(call.invoke(IMAGES, query).await?)?;
        names.extend(
            page.data
                .into_iter()
                .map(|choice| (choice.value, choice.label)),
        );
    }
    Ok(names)
}

pub(crate) fn system_of(
    machine: &machine::Model,
    names: &HashMap<String, String>,
) -> Option<String> {
    machine
        .image_id
        .as_ref()
        .and_then(|image| names.get(image).cloned())
        .or_else(|| machine.image_name.clone())
}
