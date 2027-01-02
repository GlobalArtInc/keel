use std::collections::BTreeMap;
use std::net::IpAddr;

use keel::prelude::*;
use keel::sdk::serde::de::DeserializeOwned;
use keel::sdk::serde_json::{self, Map};
use keel::sdk::system::LimitSource;
use keel_vm_addresses::api::{Addresses, PoolOffer};
use keel_vm_images::api::{ImageRef, Images};
use keel_vm_networks::api::{NetworkRef, Networks};
use keel_vm_nodes::api::NodeDirectory;

use crate::api::Source;
use crate::choices::{is_ready, network_choices, pool_choice};
use crate::limits::{IPV4_WORD, Left, Quota};
use crate::placement::{self, Demand, Guest, Place};
use crate::view::{Words, is_admin, not_found};

pub(crate) const FORM: &str = "vm.machine.form";
const ACCOUNT: &str = "account";
const SOURCE: &str = "source";
const VCPU: &str = "vcpu";
const MEMORY: &str = "memoryMib";
const DISK: &str = "diskMib";
const NETWORK: &str = "network";
const NODE: &str = "node";
const STORAGE: &str = "storage";
const FAMILIES: [(bool, &str, &str); 2] = [(true, "pool4", "ip4"), (false, "pool6", "ip6")];

#[derive(Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Filled {
    values: Map<String, Value>,
    changed: String,
}

#[derive(Default, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "VmMachineForm")]
struct Told {
    values: Map<String, Value>,
    options: BTreeMap<String, Vec<Choice>>,
    limits: BTreeMap<&'static str, Left>,
    pools: Vec<PoolView>,
    image: Option<ImageView>,
    #[schemars(extend("x-keel" = json!({ "level": "admin" })))]
    nodes: Option<Vec<NodeView>>,
    #[schemars(extend("x-keel" = json!({ "level": "admin" })))]
    place: Option<PlaceView>,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "VmMachineFormPool")]
struct PoolView {
    id: Id,
    subnet: String,
    next: Option<IpAddr>,
    reserved: Vec<IpAddr>,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "VmMachineFormImage",
    rename_all = "camelCase"
)]
struct ImageView {
    id: Id,
    min_disk_mib: u64,
    login: String,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "VmMachineFormNode",
    rename_all = "camelCase"
)]
struct NodeView {
    id: Id,
    name: String,
    reason: Option<String>,
    free_memory_mib: Option<i64>,
    storages: Vec<RoomView>,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "VmMachineFormRoom",
    rename_all = "camelCase"
)]
struct RoomView {
    id: Id,
    free_mib: i64,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "VmMachineFormPlace")]
struct PlaceView {
    node: Id,
    storage: Id,
}

impl Filled {
    fn read<T: DeserializeOwned>(&self, field: &str) -> Option<T> {
        serde_json::from_value(self.values.get(field)?.clone()).ok()
    }

    fn account(&self) -> Result<Option<Id>> {
        match self.values.get(ACCOUNT) {
            None | Some(Value::Null) => Ok(None),
            Some(_) => match self.read(ACCOUNT) {
                Some(account) => Ok(Some(account)),
                None => Err(not_found().field(ACCOUNT)),
            },
        }
    }
}

impl Told {
    fn keep(&mut self, field: &str, given: Option<Id>, kept: Option<Id>) -> bool {
        let is_changed = given != kept;
        if is_changed {
            self.values.insert(field.to_owned(), json!(kept));
        }
        is_changed
    }

    fn offer(&mut self, field: &str, choices: Vec<Choice>) {
        self.options.insert(field.to_owned(), choices);
    }

    fn offer_pools(&mut self, filled: &Filled, offers: Vec<PoolOffer>, words: &Words<'_>) {
        let is_offered = |given: Id| offers.iter().any(|offer| offer.pool == given);
        let is_afresh = filled.changed == NETWORK
            && !FAMILIES
                .iter()
                .any(|(_, field, _)| filled.read(field).is_some_and(is_offered));
        let is_spent = self
            .limits
            .get(IPV4_WORD)
            .is_some_and(|left| left.free == 0);
        for (is_v4, field, ip) in FAMILIES {
            let family: Vec<&PoolOffer> = offers
                .iter()
                .filter(|offer| offer.subnet.contains(':') != is_v4)
                .collect();
            let given: Option<Id> = filled.read(field);
            let is_filled_in = is_afresh && !(is_v4 && is_spent);
            let first = family.iter().find(|offer| offer.next.is_some());
            let kept = given
                .filter(|given| family.iter().any(|offer| offer.pool == *given))
                .or_else(|| first.filter(|_| is_filled_in).map(|offer| offer.pool));
            if self.keep(field, given, kept) {
                self.values.insert(ip.to_owned(), Value::Null);
            }
            let choices = family.into_iter().map(|offer| pool_choice(offer, words));
            self.offer(field, choices.collect());
        }
        self.pools = offers
            .into_iter()
            .map(|offer| PoolView {
                id: offer.pool,
                subnet: offer.subnet,
                next: offer.next,
                reserved: offer.reserved,
            })
            .collect();
    }

    async fn place(
        &mut self,
        call: &Call<Filled>,
        words: &Words<'_>,
        network: &NetworkRef,
        image: Option<&ImageRef>,
    ) -> Result<()> {
        let filled = call.params();
        let directory = call.require::<dyn NodeDirectory>()?;
        let candidates =
            placement::survey(call.db(), directory.as_ref(), &network.cluster, None).await?;
        let given: Option<Id> = filled.read(NODE);
        let node = given.filter(|node| candidates.iter().any(|one| one.card.id == *node));
        self.keep(NODE, given, node);
        let storages: BTreeMap<&str, Id> = candidates
            .iter()
            .filter(|one| node.is_none_or(|node| node == one.card.id))
            .flat_map(|one| &one.rooms)
            .map(|room| (room.name.as_str(), room.storage))
            .collect();
        let given: Option<Id> = filled.read(STORAGE);
        let storage = given.filter(|storage| storages.values().any(|id| id == storage));
        self.keep(STORAGE, given, storage);
        let choices = storages
            .into_iter()
            .map(|(name, id)| Choice::new(id.to_string(), name));
        self.offer(STORAGE, choices.collect());

        let sizes = (
            filled.read::<u16>(VCPU),
            filled.read::<u32>(MEMORY),
            filled.read::<u32>(DISK),
        );
        let demand = match (image, sizes) {
            (Some(image), (Some(vcpus), Some(memory_mib), Some(disk_mib))) => Some(Demand {
                cluster: network.cluster,
                vcpus: vcpus.into(),
                memory_mib: memory_mib.into(),
                disk_mib: disk_mib.into(),
                guest: Guest::New {
                    bridge: &network.bridge,
                    vlan: network.vlan,
                    image,
                },
                node,
                storage,
            }),
            _ => None,
        };
        let nodes: Vec<NodeView> = candidates
            .iter()
            .map(|one| {
                let free_memory_mib = one.spare_mib();
                NodeView {
                    id: one.card.id,
                    name: one.card.name.clone(),
                    reason: one
                        .unfit(demand.as_ref())
                        .map(|reason| words.say(&reason.key(), &json!({}))),
                    free_memory_mib,
                    storages: one
                        .rooms
                        .iter()
                        .filter(|room| free_memory_mib.is_some() && !room.is_away())
                        .map(|room| RoomView {
                            id: room.storage,
                            free_mib: room.free_mib.max(0),
                        })
                        .collect(),
                }
            })
            .collect();
        let choices = nodes.iter().map(|node| {
            let choice = Choice::new(node.id.to_string(), node.name.as_str());
            match &node.reason {
                Some(reason) => choice.hint(reason.as_str()),
                None => choice,
            }
        });
        self.offer(NODE, choices.collect());
        self.nodes = Some(nodes);
        if let Some(demand) = &demand
            && let placement::Choice::Found(Place { node, storage, .. }) =
                placement::settle(candidates, demand)?
        {
            self.place = Some(PlaceView { node, storage });
        }
        Ok(())
    }
}

async fn told(call: &Call<Filled>) -> Result<Told> {
    let db = call.db();
    let filled = call.params();
    let account = call.resolve_account(filled.account()?).await?;
    let quota = Quota::new(
        call.require::<dyn LimitSource>()?,
        call.require::<dyn Clock>()?,
    );
    let mut told = Told {
        limits: quota.left(db, &account).await?,
        ..Told::default()
    };
    let given: Option<Id> = filled.read(NETWORK);
    let network = match &given {
        Some(id) => {
            let networks = call.require::<dyn Networks>()?;
            networks.one_usable_by(db, id, &account).await?
        }
        None => None,
    };
    let image = match filled.read(SOURCE) {
        Some(Source::Image { image }) => {
            let images = call.require::<dyn Images>()?;
            let image = images.one_usable_by(db, &image, &account).await?;
            image.filter(is_ready)
        }
        None => None,
    };
    told.keep(NETWORK, given, network.as_ref().map(|network| network.id));
    told.offer(NETWORK, network_choices(call, &account).await?);
    let offers = match &network {
        Some(network) => {
            let addresses = call.require::<dyn Addresses>()?;
            addresses.offer(db, &network.id, &account).await?
        }
        None => Vec::new(),
    };
    let words = Words::of(call)?;
    told.offer_pools(filled, offers, &words);
    if is_admin(call)
        && let Some(network) = &network
    {
        told.place(call, &words, network, image.as_ref()).await?;
    }
    told.image = image.map(|image| ImageView {
        id: image.id,
        min_disk_mib: image.min_disk_mib,
        login: image.login,
    });
    Ok(told)
}

pub(crate) fn form() -> FunctionDef {
    function::<Filled, Told>(FORM)
        .kind(Kind::Action)
        .mode(Mode::Read)
        .access(Level::User, crate::MANAGE)
        .unowned()
        .handler(|call: Call<Filled>| async move { told(&call).await })
}
