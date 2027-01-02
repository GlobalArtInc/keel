use std::collections::HashMap;

use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder};
use keel::sdk::serde_json;
use keel::sdk::types::ErrorCode;
use keel_vm_networks::api::Networks;
use keel_vm_nodes::api::NodeDirectory;

use crate::close::CANCEL;
use crate::delete::{CANNOT_DELETE, delete_action};
use crate::listing::{ACCOUNT_DELETED, LIST};
use crate::operation::{self, OperationKind, Stage};
use crate::power::{CANNOT_START, CANNOT_STOP, IS_NOT_UP, LeftOff};
use crate::protect::{CANNOT_PROTECT, CANNOT_UNPROTECT, protect_action, unprotect_action};
use crate::resize::{CANNOT_RESIZE, edit_action, grow_action};
use crate::state::State;
use crate::view::{About, Card, Words, cards, clusters, is_admin, reached, system_of, systems};
use crate::{disk, machine, power};

pub(crate) const GET: &str = "vm.machine.get";
const ACCOUNTS: &str = "keel.account.options";
const TEXT: &str = "vm.machine.text";

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Pick {
    id: Id,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "VmOperation",
    rename_all = "camelCase"
)]
struct Running {
    kind: OperationKind,
    step: Option<Stage>,
    since: DateTime<Utc>,
    can_cancel: bool,
    will_stop: bool,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "VmMachine",
    rename_all = "camelCase"
)]
struct MachineView {
    name: String,
    #[schemars(extend("x-ui" = json!({ "badge": "stateTone" })))]
    state: State,
    state_tone: &'static str,
    operation: Option<Running>,
    left_off: Option<LeftOff>,
    previous_error: Option<String>,
    #[schemars(extend("x-keel" = json!({ "level": "admin" })))]
    detail: Option<String>,
    system: Option<String>,
    vcpu: i32,
    memory: String,
    disks: Vec<String>,
    interfaces: Vec<String>,
    cluster: Option<String>,
    #[schemars(extend("x-keel" = json!({ "level": "admin" })))]
    node: Option<String>,
    #[schemars(extend("x-keel" = json!({ "level": "reseller" })))]
    owner: Option<String>,
    cpu_level: String,
    firmware: String,
    restart_needed: bool,
    protected: bool,
    #[schemars(extend("x-keel" = json!({ "level": "admin" })))]
    seed: Option<String>,
    #[schemars(extend("x-keel" = json!({ "level": "admin" })))]
    epoch: Option<i64>,
    made_at: DateTime<Utc>,
    #[schemars(extend("x-keel" = json!({ "level": "admin" })))]
    deleted_at: Option<DateTime<Utc>>,
    id: String,
}

fn tone_name(tone: Tone) -> &'static str {
    match tone {
        Tone::Success => "success",
        Tone::Warning => "warning",
        Tone::Danger => "danger",
        Tone::Info => "info",
        Tone::Neutral => "neutral",
    }
}

fn disk_lines(
    disks: &[disk::Model],
    storages: &HashMap<String, String>,
    words: &Words<'_>,
) -> Vec<String> {
    disks
        .iter()
        .map(|disk| {
            let number = disk.position + 1;
            let size = words.size(disk.size_mib);
            match storages.get(&disk.storage_id) {
                Some(storage) => words.say(
                    &format!("{TEXT}.disk_on"),
                    &json!({ "number": number, "size": size, "storage": storage }),
                ),
                None => words.say(
                    &format!("{TEXT}.disk"),
                    &json!({ "number": number, "size": size }),
                ),
            }
        })
        .collect()
}

async fn card_lines(
    call: &Call<Pick>,
    machine: &machine::Model,
    cards: &[Card],
) -> Result<Vec<String>> {
    let networks = call.require::<dyn Networks>()?;
    let account = read(machine, &machine.account_id, "account")?;
    let mut lines = Vec::new();
    for card in cards {
        let id = read(machine, &card.row.network_id, "network")?;
        let network = if is_admin(call) {
            networks.by_id(call.db(), &id).await?
        } else {
            networks.one_usable_by(call.db(), &id, &account).await?
        };
        let told: Vec<String> = network
            .map(|network| network.name)
            .into_iter()
            .chain(card.addresses.iter().cloned())
            .collect();
        lines.push(if told.is_empty() {
            card.row.mac.clone()
        } else {
            format!("{}: {}", card.row.mac, told.join(", "))
        });
    }
    Ok(lines)
}

pub(crate) async fn owner_of<P: Send + Sync>(call: &Call<P>, account: &str) -> Result<String> {
    let answer = match call.invoke(ACCOUNTS, json!({ "values": [account] })).await {
        Err(error) if error.code() == ErrorCode::Forbidden => return Ok(account.to_owned()),
        answer => answer?,
    };
    let found: Choices = serde_json::from_value(answer)?;
    Ok(found
        .data
        .into_iter()
        .next()
        .map_or_else(|| account.to_owned(), |choice| choice.label))
}

fn read(machine: &machine::Model, id: &str, member: &str) -> Result<Id> {
    id.parse().map_err(|_| machine.unreadable(member))
}

async fn view(call: &Call<Pick>, machine: machine::Model) -> Result<MachineView> {
    let db = call.db();
    let words = Words::of(call)?;
    let admin = is_admin(call);
    let state = machine.shown()?;
    let disks = disk::Entity::find()
        .filter(disk::Column::MachineId.eq(machine.id.as_str()))
        .order_by_asc(disk::Column::Position)
        .all(db)
        .await?;
    let cards = cards(db, &[machine.id.as_str()])
        .await?
        .remove(&machine.id)
        .unwrap_or_default();
    let interfaces = card_lines(call, &machine, &cards).await?;
    let open = operation::open(db, &machine.id).await?;
    let ended = operation::last_ended(db, &machine.id).await?;
    let ended = ended.filter(|ended| ended.error.is_some());
    let told = open.as_ref().or(ended.as_ref());
    let detail = told.and_then(|told| told.detail.clone()).filter(|_| admin);
    let previous_error = ended.and_then(|ended| {
        let detail = ended.detail.as_deref();
        let about = About {
            machine: &machine.id,
            operation: Some(&ended.id),
        };
        Some(words.reason(ended.error.as_deref()?, detail, &about))
    });
    let left_off = LeftOff::of(&machine, open.as_ref());
    let operation = match open {
        Some(open) => Some(Running {
            kind: open.kind()?,
            can_cancel: open.can_be_cancelled(),
            will_stop: open.will_stop(),
            step: open.stage()?,
            since: open.created_at,
        }),
        None => None,
    };
    let clusters = clusters(call).await?;
    let cluster = if admin || clusters.len() > 1 {
        clusters
            .into_iter()
            .find(|cluster| cluster.value == machine.cluster_id)
            .map(|cluster| cluster.label)
    } else {
        None
    };
    let mut storages = HashMap::new();
    let mut node = None;
    if admin {
        let directory = call.require::<dyn NodeDirectory>()?;
        let id = read(&machine, &machine.node_id, "node")?;
        let home = read(&machine, &machine.cluster_id, "cluster")?;
        node = directory
            .nodes(db, &home)
            .await?
            .into_iter()
            .find(|card| card.id == id)
            .map(|card| card.name);
        storages = directory
            .room(db, &id)
            .await?
            .into_iter()
            .map(|room| (room.storage.to_string(), room.name))
            .collect();
    }
    let mut seed = None;
    if admin && !machine.seed_sealed && machine.deleted_at.is_none() {
        let creation = operation::creation_of(db, &machine.id).await?;
        if creation.is_none_or(|creation| creation.may_have_left_a_seed()) {
            seed = Some(words.say(&format!("{TEXT}.seed_open"), &json!({})));
        }
    }
    let owner = if call.principal().level >= Level::Reseller {
        Some(owner_of(call, &machine.account_id).await?)
    } else {
        None
    };
    let machines = [machine];
    let systems = systems(call, &machines).await?;
    let [machine] = machines;
    Ok(MachineView {
        state,
        state_tone: tone_name(state.tone()),
        operation,
        left_off,
        previous_error,
        detail,
        system: system_of(&machine, &systems),
        vcpu: machine.vcpu,
        memory: words.size(machine.memory_mib),
        disks: disk_lines(&disks, &storages, &words),
        interfaces,
        cluster,
        node,
        owner,
        restart_needed: machine.restart_needed,
        protected: machine.protected,
        seed,
        epoch: admin.then_some(machine.epoch),
        made_at: machine.created_at,
        deleted_at: machine.deleted_at.filter(|_| admin),
        name: machine.name,
        cpu_level: machine.cpu_level,
        firmware: machine.firmware.to_uppercase(),
        id: machine.id,
    })
}

pub(crate) fn get() -> FunctionDef {
    function::<Pick, MachineView>(GET)
        .kind(Kind::Get)
        .access(Level::User, crate::READ)
        .owned::<machine::Entity>()
        .key("id")
        .ui(ObjectScreen::new("vm.machine.get.title")
            .invalidate_on(["vm.machine.*", ACCOUNT_DELETED])
            .after(LIST)
            .action(
                power::start_action()
                    .params([("id", "$screen.params.id")])
                    .hidden_if(&format!("empty(disks) || {CANNOT_START}")),
            )
            .action(
                power::shutdown_action()
                    .params([("id", "$screen.params.id")])
                    .hidden_if(IS_NOT_UP),
            )
            .action(
                power::restart_action()
                    .params([("id", "$screen.params.id")])
                    .hidden_if(IS_NOT_UP),
            )
            .action(
                power::stop_action()
                    .params([("id", "$screen.params.id")])
                    .hidden_if(CANNOT_STOP),
            )
            .action(
                Action::new("cancel", ActionRole::Button)
                    .function(CANCEL)
                    .params([("id", "$screen.params.id")])
                    .icon("x")
                    .confirm()
                    .hidden_if("!operation.canCancel"),
            )
            .action(
                edit_action()
                    .params([("id", "$screen.params.id")])
                    .hidden_if(&format!("empty(disks) || {CANNOT_RESIZE}")),
            )
            .action(
                grow_action()
                    .params([("id", "$screen.params.id")])
                    .hidden_if(&format!("empty(disks) || {CANNOT_RESIZE}")),
            )
            .action(
                protect_action()
                    .params([("id", "$screen.params.id"), ("to", "on")])
                    .hidden_if(&format!("empty(disks) || {CANNOT_PROTECT}")),
            )
            .action(
                unprotect_action()
                    .params([("id", "$screen.params.id"), ("to", "off")])
                    .hidden_if(&format!("empty(disks) || {CANNOT_UNPROTECT}")),
            )
            .action(
                delete_action()
                    .params([("id", "$screen.params.id")])
                    .hidden_if(&format!("empty(disks) || {CANNOT_DELETE}")),
            ))
        .handler(|call: Call<Pick>| async move {
            let machine = reached(&call, &call.params().id.to_string()).await?;
            view(&call, machine).await
        })
}
