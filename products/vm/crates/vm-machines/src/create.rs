use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::sea_orm::{ActiveModelTrait, ConnectionTrait, DbBackend, Set, Statement};
use keel::sdk::serde_json;
use keel::sdk::system::{AccountSource, LimitSource, SecretCipher};
use keel::types::{AccountState, ErrorCode};
use keel_vm_addresses::api::{AddressRef, Addresses};
use keel_vm_agent::Mac;
use keel_vm_agent::ops::seed::{SeedAddress, hostname};
use keel_vm_images::api::{Firmware, ImageRef, Images};
use keel_vm_networks::api::{NetworkRef, Networks};
use keel_vm_nodes::api::NodeDirectory;

use crate::api::Source;
use crate::choices::{NETWORKS, POOLS, STORAGES, is_ready};
use crate::form::FORM;
use crate::history::{self, Entry, EventKind};
use crate::limits::{Amounts, Quota};
use crate::listing::NODE_OPTIONS;
use crate::numbers::Numbers;
use crate::operation::{self, Begin, OperationKind};
use crate::placement::{self, Choice, Demand, Guest, Place, Reason, Unfit};
use crate::run::{self, Job};
use crate::seed::{Access, Prepared, random};
use crate::state::State;
use crate::view::{Words, is_admin, not_found};
use crate::{disk, interface, interface_address, machine, secret};

pub(crate) const CREATE: &str = "vm.machine.create";
const PREPARED: &str = "prepared";
const CREATED: &str = "vm.machine.created";
pub(crate) const SUBJECT: &str = "vm.machine";
const NAME: &str = "vm.machine.error.name";
const NAME_TAKEN: &str = "vm.machine.error.name_taken";
const SUSPENDED: &str = "vm.machine.error.suspended";
const NOT_READY: &str = "vm.machine.error.image_not_ready";
const SMALL_DISK: &str = "vm.machine.error.small_disk";
const FAMILY: &str = "vm.machine.error.family";
const NO_ADDRESS: &str = "vm.machine.error.no_address";
const NO_ROOM: &str = "vm.machine.error.no_room";
pub(crate) const UNFIT: &str = "vm.machine.error";
const NO_MAC: &str = "vm.machine.error.mac";
const FORGED: &str = "vm.machine.error.forged";
const UNPREPARED: &str = "vm.machine.error.password";
const REQUIRED: &str = "keel.schema.required";
const NETWORK_CHOSEN: &str = "!empty(network)";
const NAME_LIMIT: usize = 63;
const VCPU: u16 = 2;
const MEMORY_MIB: u32 = 4096;
const DISK_MIB: u32 = 40_960;
pub(crate) const MEMORY_LEAST_MIB: u32 = 512;
const MAC_ATTEMPTS: usize = 8;
const LOCAL_CARD: u8 = 0x02;
const NAMED: &str = "SELECT 1 FROM vm_machine \
    WHERE account_id = $1 AND deleted_at IS NULL AND lower(name) = lower($2)";
const CARD: &str = "SELECT 1 FROM vm_interface WHERE mac = $1 AND NOT gone";

#[derive(Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
struct MachineCreate {
    #[serde(default)]
    #[schemars(extend("x-keel" = json!({ "level": "reseller", "options": "keel.account.options" }), "x-ui" = json!({ "help": "vm.machine.hint.account" })))]
    account: Option<Id>,
    source: Source,
    #[schemars(length(min = 1, max = NAME_LIMIT), extend("x-ui" = json!({ "help": "vm.machine.hint.name" })))]
    name: String,
    #[schemars(range(min = 1), extend("default" = json!(VCPU)))]
    vcpu: u16,
    #[schemars(range(min = MEMORY_LEAST_MIB), extend("default" = json!(MEMORY_MIB)))]
    memory_mib: u32,
    #[schemars(range(min = 1), extend("default" = json!(DISK_MIB)))]
    disk_mib: u32,
    #[schemars(extend("x-keel" = json!({ "options": NETWORKS })))]
    network: Id,
    #[serde(default)]
    #[schemars(extend("x-keel" = json!({ "options": POOLS }), "x-ui" = json!({ "clearable": true })))]
    pool4: Option<Id>,
    #[serde(default)]
    #[schemars(extend("x-ui" = json!({ "help": "vm.machine.hint.ip" })))]
    ip4: Option<Ipv4Addr>,
    #[serde(default)]
    #[schemars(extend("x-keel" = json!({ "options": POOLS }), "x-ui" = json!({ "clearable": true })))]
    pool6: Option<Id>,
    #[serde(default)]
    #[schemars(extend("x-ui" = json!({ "help": "vm.machine.hint.ip" })))]
    ip6: Option<Ipv6Addr>,
    #[serde(default)]
    #[schemars(extend("x-keel" = json!({ "secret": true }), "x-ui" = json!({ "control": "textarea", "help": "vm.machine.hint.keys" })))]
    keys: Option<Secret>,
    #[schemars(extend("x-ui" = json!({ "control": "checkbox", "caption": "vm.machine.caption.password", "help": "vm.machine.hint.password" })))]
    password: bool,
    #[serde(default)]
    #[schemars(extend("x-ui" = json!({ "help": "vm.machine.hint.sshPassword" })))]
    ssh_password: Option<bool>,
    #[serde(default)]
    #[schemars(extend("x-keel" = json!({ "secret": true }), "x-ui" = json!({ "control": "textarea", "help": "vm.machine.hint.userData" })))]
    user_data: Option<Secret>,
    #[serde(default = "at_once")]
    start: bool,
    #[serde(default)]
    #[schemars(extend("x-keel" = json!({ "level": "admin", "options": NODE_OPTIONS }), "x-ui" = json!({ "help": "vm.machine.hint.node", "clearable": true })))]
    node: Option<Id>,
    #[serde(default)]
    #[schemars(extend("x-keel" = json!({ "level": "admin", "options": STORAGES }), "x-ui" = json!({ "help": "vm.machine.hint.storage", "clearable": true })))]
    storage: Option<Id>,
    #[serde(default)]
    #[schemars(skip)]
    prepared: Option<String>,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "VmMachineCreated")]
struct Created {
    id: Id,
    login: String,
    #[schemars(extend("x-keel" = json!({ "once": true })))]
    password: Option<String>,
}

struct Wish {
    is_v4: bool,
    pool: Option<Id>,
    ip: Option<IpAddr>,
    fields: [&'static str; 2],
}

struct Draft<'a> {
    id: Id,
    account: Id,
    network: &'a NetworkRef,
    image: &'a ImageRef,
    place: &'a Place,
    now: DateTime<Utc>,
}

const fn at_once() -> bool {
    true
}

const fn firmware_name(firmware: Firmware) -> &'static str {
    match firmware {
        Firmware::Bios => "bios",
        Firmware::Uefi => "uefi",
    }
}

pub(crate) fn create() -> FunctionDef {
    function::<MachineCreate, Created>(CREATE)
        .kind(Kind::Form)
        .access(Level::User, crate::MANAGE)
        .owned::<machine::Entity>()
        .ui(screen())
        .handler(|call: Call<MachineCreate>| async move { made(&call).await })
}

fn screen() -> Form {
    let placed = format!("{NETWORK_CHOSEN} && $principal.level in ['admin', 'owner']");
    [
        "account",
        "source",
        "vcpu",
        "memoryMib",
        "diskMib",
        "network",
        "node",
        "storage",
    ]
    .into_iter()
    .fold(
        Form::new("vm.machine.create.title")
            .submit("vm.machine.create.submit")
            .page("system", ["account", "name", "source"])
            .page("size", ["vcpu", "memoryMib", "diskMib"])
            .page("network", ["network", "pool4", "ip4", "pool6", "ip6"])
            .page(
                "access",
                ["keys", "password", "sshPassword", "userData", "start"],
            )
            .page("placement", ["node", "storage"])
            .show_if(&placed),
        |form, field| form.field(field).recompute(FORM),
    )
    .field("pool4")
    .show_if(NETWORK_CHOSEN)
    .field("ip4")
    .show_if("!empty(network) && !empty(pool4)")
    .field("pool6")
    .show_if(NETWORK_CHOSEN)
    .field("ip6")
    .show_if("!empty(network) && !empty(pool6)")
    .field("sshPassword")
    .show_if("password")
}

pub(crate) async fn prepare(call: Call<Value>) -> Result<Before> {
    let params = call.params();
    if params.get(PREPARED).is_some() {
        return Err(KeelError::forbidden(FORGED));
    }
    if params.get("password") != Some(&json!(true)) {
        return Ok(Before::Proceed);
    }
    let cipher = call.require::<dyn SecretCipher>()?;
    let sealed = Prepared::fresh().await?.seal(cipher.as_ref())?;
    Ok(Before::Enrich(json!({ PREPARED: sealed })))
}

async fn made(call: &Call<MachineCreate>) -> Result<Created> {
    let params = call.params();
    if !hostname(&params.name) || params.name.contains('.') {
        return Err(KeelError::validation(NAME).field("name"));
    }
    if params.pool4.or(params.pool6).is_none() {
        return Err(KeelError::validation(NO_ADDRESS).field("pool4"));
    }
    let cipher = call.require::<dyn SecretCipher>()?;
    let (password, password_hash) = match (params.password, &params.prepared) {
        (false, _) => (None, None),
        (true, None) => return Err(KeelError::internal(UNPREPARED)),
        (true, Some(sealed)) => {
            let Prepared { password, hash } = Prepared::open(cipher.as_ref(), sealed)?;
            (Some(password), Some(hash))
        }
    };
    let secrets = Access {
        keys: params.keys.as_ref(),
        password_hash,
        ssh: params.ssh_password,
        user_data: params.user_data.as_ref(),
    }
    .secrets()?;

    let tx = call.tx()?;
    let account = call.resolve_account(params.account).await?;
    refuse_out_of_service(call, tx, account).await?;
    let clock = call.require::<dyn Clock>()?;
    let quota = Quota::new(call.require::<dyn LimitSource>()?, Arc::clone(&clock));
    quota.reserve(tx, &account, &params.amounts()).await?;
    quota.trash_allows(tx, &account, 0).await?;
    refuse_name(tx, &account, &params.name).await?;

    let network = network(call, tx, &account).await?;
    let image = image(call, tx, &account).await?;
    let place = place(call, tx, &network, &image).await?;
    let draft = Draft {
        id: Id::generate(),
        account,
        network: &network,
        image: &image,
        place: &place,
        now: clock.now(),
    };
    draft.insert(tx, params).await?;
    let mut held = Vec::new();
    for wish in params.wishes() {
        held.extend(draft.take(call, tx, &wish).await?);
    }
    draft.furnish(tx, params, &held).await?;
    secret::keep(tx, cipher.as_ref(), &draft.id, &secrets, draft.now).await?;
    draft.begin(call, tx, held).await?;
    let subject = EventSubject {
        kind: SUBJECT.to_owned(),
        id: draft.id,
        account_id: Some(account),
    };
    let told = json!({ "id": draft.id, "name": params.name });
    call.emit_about(CREATED, subject, &told)?;
    Ok(Created {
        id: draft.id,
        login: image.login,
        password,
    })
}

impl MachineCreate {
    fn amounts(&self) -> Amounts {
        Amounts {
            machines: 1,
            vcpu: self.vcpu.into(),
            memory_mib: self.memory_mib.into(),
            disk_mib: self.disk_mib.into(),
            ipv4: self.pool4.is_some().into(),
        }
    }

    fn wishes(&self) -> [Wish; 2] {
        let wish = |is_v4, pool, ip, fields| Wish {
            is_v4,
            pool,
            ip,
            fields,
        };
        [
            wish(
                true,
                self.pool4,
                self.ip4.map(IpAddr::from),
                ["pool4", "ip4"],
            ),
            wish(
                false,
                self.pool6,
                self.ip6.map(IpAddr::from),
                ["pool6", "ip6"],
            ),
        ]
    }
}

impl Wish {
    fn refusal(&self, error: KeelError) -> KeelError {
        let [pool, ip] = self.fields;
        match (error.code(), self.ip) {
            (ErrorCode::NotFound, _) | (ErrorCode::Conflict, None) => error.field(pool),
            (ErrorCode::Conflict | ErrorCode::Validation, Some(_)) => error.field(ip),
            _ => error,
        }
    }
}

impl Draft<'_> {
    async fn insert(&self, tx: &Db, params: &MachineCreate) -> Result<()> {
        let want = if params.start {
            State::Running
        } else {
            State::Stopped
        };
        machine::ActiveModel {
            id: Set(self.id.to_string()),
            instance: Set(Id::generate().to_string()),
            account_id: Set(self.account.to_string()),
            name: Set(params.name.clone()),
            cluster_id: Set(self.network.cluster.to_string()),
            node_id: Set(self.place.node.to_string()),
            image_id: Set(Some(self.image.id.to_string())),
            image_name: Set(Some(self.image.name.clone())),
            epoch: Set(self.now.timestamp_millis()),
            spec_rev: Set(1),
            vcpu: Set(params.vcpu.into()),
            memory_mib: Set(params.memory_mib.into()),
            cpu_level: Set(self.place.cpu_level.clone()),
            firmware: Set(firmware_name(self.image.firmware).to_owned()),
            want: Set(want.as_str().to_owned()),
            state: Set(State::Creating.as_str().to_owned()),
            created_at: Set(self.now),
            ..Default::default()
        }
        .insert(tx)
        .await?;
        Ok(())
    }

    async fn take(
        &self,
        call: &Call<MachineCreate>,
        tx: &Db,
        wish: &Wish,
    ) -> Result<Option<AddressRef>> {
        let [field, _] = wish.fields;
        let Some(pool) = &wish.pool else {
            let required = || KeelError::validation(REQUIRED).param("property", field);
            return wish.ip.map_or(Ok(None), |_| Err(required().field(field)));
        };
        let (network, account) = (&self.network.id, &self.account);
        let taken = call
            .require::<dyn Addresses>()?
            .take(tx, network, pool, wish.ip, account, &self.id)
            .await
            .map_err(|error| wish.refusal(error))?;
        if taken.ip.is_ipv4() != wish.is_v4 {
            return Err(KeelError::validation(FAMILY).field(field));
        }
        Ok(Some(taken))
    }

    async fn furnish(&self, tx: &Db, params: &MachineCreate, held: &[AddressRef]) -> Result<()> {
        disk::ActiveModel {
            id: Set(Id::generate().to_string()),
            machine_id: Set(self.id.to_string()),
            storage_id: Set(self.place.storage.to_string()),
            position: Set(0),
            size_mib: Set(params.disk_mib.into()),
            written_mib: Set(None),
            measured_at: Set(None),
            created_at: Set(self.now),
        }
        .insert(tx)
        .await?;
        let card = interface::ActiveModel {
            id: Set(Id::generate().to_string()),
            machine_id: Set(self.id.to_string()),
            network_id: Set(self.network.id.to_string()),
            position: Set(0),
            mac: Set(free_mac(tx).await?),
            created_at: Set(self.now),
        }
        .insert(tx)
        .await?;
        for (position, address) in (0..).zip(held) {
            interface_address::ActiveModel {
                address_id: Set(address.id.to_string()),
                interface_id: Set(card.id.clone()),
                position: Set(position),
                ip: Set(address.ip.to_string()),
            }
            .insert(tx)
            .await?;
        }
        Ok(())
    }

    async fn begin(
        &self,
        call: &Call<MachineCreate>,
        tx: &Db,
        held: Vec<AddressRef>,
    ) -> Result<()> {
        let principal = Some(&call.principal().id);
        let addresses = held.into_iter().map(|held| SeedAddress {
            ip: held.ip,
            prefix: held.prefix,
            gateway: held.gateway,
            resolvers: held.resolvers,
        });
        let numbers = Numbers::fresh(&self.place.storage_name, addresses.collect());
        let begin = Begin {
            machine: &self.id,
            kind: OperationKind::Create,
            principal,
            numbers: serde_json::to_value(numbers)?,
            at: self.now,
        };
        let operation = operation::begin(tx, begin).await?;
        let entry = Entry {
            machine: &self.id,
            kind: EventKind::Created,
            reason: None,
            operation: Some(&operation),
            principal,
            node: Some(&self.place.node),
            at: self.now,
        };
        history::record(tx, entry).await?;
        let job = Job {
            operation: &operation.to_string(),
            kind: OperationKind::Create,
            machine: &self.id.to_string(),
            name: &call.params().name,
            node: &self.place.node,
        };
        run::enqueue(call, job).await
    }
}

async fn refuse_out_of_service(call: &Call<MachineCreate>, tx: &Db, account: Id) -> Result<()> {
    let accounts = call.require::<dyn AccountSource>()?;
    let chain = accounts.ancestry(account, tx).await?;
    let mut serves = chain.contains(&account);
    for link in chain.into_iter().rev() {
        let held = accounts.held_by_id(link, tx).await?;
        serves &= held.is_some_and(|held| held.state == AccountState::Active);
    }
    if serves {
        Ok(())
    } else {
        Err(KeelError::conflict(SUSPENDED).field("account"))
    }
}

async fn refuse_name(tx: &Db, account: &Id, name: &str) -> Result<()> {
    if exists(tx, NAMED, vec![account.to_string(), name.to_owned()]).await? {
        return Err(KeelError::conflict(NAME_TAKEN)
            .field("name")
            .param("name", name));
    }
    Ok(())
}

async fn network(call: &Call<MachineCreate>, tx: &Db, account: &Id) -> Result<NetworkRef> {
    let missing = || not_found().field("network");
    let networks = call.require::<dyn Networks>()?;
    let id = &call.params().network;
    let seen = networks.by_id(tx, id).await?.ok_or_else(missing)?;
    placement::hold(tx, &seen.cluster).await?;
    let network = networks.one_usable_by(tx, id, account).await?;
    network.ok_or_else(missing)
}

async fn image(call: &Call<MachineCreate>, tx: &Db, account: &Id) -> Result<ImageRef> {
    let params = call.params();
    let Source::Image { image } = params.source;
    let image = call
        .require::<dyn Images>()?
        .one_usable_by(tx, &image, account)
        .await?
        .ok_or_else(|| not_found().field("source"))?;
    if !is_ready(&image) {
        return Err(KeelError::conflict(NOT_READY).field("source"));
    }
    if u64::from(params.disk_mib) < image.min_disk_mib {
        return Err(KeelError::validation(SMALL_DISK)
            .field("diskMib")
            .param("min", image.min_disk_mib));
    }
    Ok(image)
}

async fn place(
    call: &Call<MachineCreate>,
    tx: &Db,
    network: &NetworkRef,
    image: &ImageRef,
) -> Result<Place> {
    let params = call.params();
    let demand = Demand {
        cluster: network.cluster,
        vcpus: params.vcpu.into(),
        memory_mib: params.memory_mib.into(),
        disk_mib: params.disk_mib.into(),
        guest: Guest::New {
            bridge: &network.bridge,
            vlan: network.vlan,
            image,
        },
        node: params.node,
        storage: params.storage,
    };
    let directory = call.require::<dyn NodeDirectory>()?;
    let choice = placement::choose(tx, directory.as_ref(), &demand).await?;
    let words = Words::of(call)?;
    let told = |reason: Reason| words.say(&reason.key(), &json!({}));
    match choice {
        Choice::Found(place) => Ok(place),
        Choice::Refused { field, reason } => Err(KeelError::conflict(format!("{UNFIT}.{field}"))
            .field(field)
            .param("reason", told(reason))),
        Choice::Nowhere(_) if !is_admin(call) => Err(KeelError::conflict(NO_ROOM)),
        Choice::Nowhere(unfit) => {
            let node = |one: &Unfit| {
                let reason = told(one.reason);
                json!({ "id": one.node, "name": one.name, "reason": reason })
            };
            let nodes: Vec<Value> = unfit.iter().map(node).collect();
            Err(KeelError::conflict(NO_ROOM).param("nodes", nodes))
        }
    }
}

async fn free_mac(tx: &Db) -> Result<String> {
    for _ in 0..MAC_ATTEMPTS {
        let [a, b, c, d, e] = random()?;
        let mac = Mac::new([LOCAL_CARD, a, b, c, d, e]).to_string();
        if !exists(tx, CARD, vec![mac.clone()]).await? {
            return Ok(mac);
        }
    }
    Err(KeelError::unavailable(NO_MAC))
}

async fn exists(tx: &Db, sql: &str, values: Vec<String>) -> Result<bool> {
    let values = values.into_iter().map(Into::into);
    let statement =
        Statement::from_sql_and_values(DbBackend::Postgres, sql, values.collect::<Vec<_>>());
    Ok(tx.query_one(statement).await?.is_some())
}
