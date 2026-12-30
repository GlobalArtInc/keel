use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder};
use keel::sdk::system::Texts;
use keel_vm_agent::ops::host::{BridgeProbe, keeps_vlans_apart};

use crate::answer::{Facts, Measured, needed_libvirt};
use crate::api::{Checked, NodeCard, Nodes, used_percent};
use crate::directory::card;
use crate::{cluster, node, storage};

pub(crate) const GET: &str = "vm.node.get";
const CHECK: &str = "vm.node.check";
const TEXT: &str = "vm.node.text";
const UNIT: &str = "vm.node.unit";
const REFUSAL: &str = "vm.node.refusal";
const REASON: &str = "vm.node.storage.reason";
const CLONES: &str = "vm.disk.error.clones";
const EXISTS: &str = "host.error.exists";
const UNITS: [&str; 4] = ["mib", "gib", "tib", "pib"];
const STEP: f64 = 1024.0;

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Pick {
    id: Id,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "lowercase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "lowercase")]
enum State {
    Unknown,
    Online,
    Unreachable,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
struct NodeView {
    name: String,
    #[schemars(extend("x-ui" = json!({ "badge": "stateTone" })))]
    state: State,
    state_tone: &'static str,
    error: Option<String>,
    seen_at: Option<DateTime<Utc>>,
    takes_machines: bool,
    refusals: Vec<String>,
    maintenance: bool,
    cluster_name: String,
    cpu_level: String,
    threads: Option<u32>,
    #[schemars(extend("x-ui" = json!({ "meter": "memoryShare" })))]
    memory: Option<String>,
    memory_share: Option<f64>,
    storages: Vec<String>,
    kernel: Option<String>,
    qemu: Option<String>,
    libvirt: Option<String>,
    virtualization: Option<bool>,
    isolation: Option<bool>,
    bridges: Vec<String>,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Asked {
    answered: bool,
    error: Option<String>,
}

pub(crate) struct Words<'a> {
    texts: Arc<dyn Texts>,
    lang: &'a str,
}

impl<'a> Words<'a> {
    pub(crate) fn of<P: Send + Sync>(call: &'a Call<P>) -> Result<Self> {
        Ok(Self {
            texts: call.require::<dyn Texts>()?,
            lang: call.principal().lang.as_str(),
        })
    }

    fn say(&self, key: &str, params: &Value) -> String {
        self.texts
            .text(self.lang, key, params)
            .unwrap_or_else(|| key.to_owned())
    }

    fn text(&self, name: &str, params: &Value) -> String {
        self.say(&format!("{TEXT}.{name}"), params)
    }

    pub(crate) fn size(&self, mib: i64) -> String {
        let (number, unit) = self.measure(mib);
        self.say(&format!("{UNIT}.{unit}"), &json!({ "number": number }))
    }

    pub(crate) fn refusal(&self, node: &str, error: &str, detail: &str) -> String {
        let reason = match error {
            CLONES => "clones",
            EXISTS => "exists",
            _ => "refused",
        };
        let params = json!({ "name": node, "detail": detail });
        self.say(&format!("{REASON}.{reason}"), &params)
    }

    pub(crate) fn lost(&self, node: &str) -> String {
        self.say(&format!("{REASON}.lost"), &json!({ "name": node }))
    }

    fn measure(&self, mib: i64) -> (String, &'static str) {
        let mut value = mib as f64;
        let mut unit = 0;
        while value >= STEP && unit < UNITS.len() - 1 {
            value /= STEP;
            unit += 1;
        }
        let whole = unit == 0 || (value * 10.0).round() / 10.0 >= 100.0 || value.fract() == 0.0;
        let number = if whole {
            format!("{value:.0}")
        } else {
            format!("{value:.1}").replace('.', &self.text("decimal", &json!({})))
        };
        (number, UNITS[unit])
    }

    pub(crate) fn used(&self, total_mib: i64, free_mib: i64) -> String {
        let used = total_mib.saturating_sub(free_mib);
        let (used_number, used_unit) = self.measure(used);
        let (_, total_unit) = self.measure(total_mib);
        let used = if used_unit == total_unit {
            used_number
        } else {
            self.size(used)
        };
        self.text(
            "used",
            &json!({ "used": used, "total": self.size(total_mib) }),
        )
    }

    pub(crate) fn room(&self, total_mib: i64, free_mib: i64) -> String {
        self.text(
            "room",
            &json!({
                "used": self.size(total_mib.saturating_sub(free_mib)),
                "total": self.size(total_mib),
                "percent": used_percent(total_mib, free_mib),
            }),
        )
    }

    fn memory(&self, card: &NodeCard, cluster: &cluster::Model) -> String {
        let memory = card.memory;
        self.text(
            "memory",
            &json!({
                "used": self.size(memory.total_mib.saturating_sub(memory.free_mib)),
                "total": self.size(memory.total_mib),
                "kept": self.size(cluster.reserve_memory_mib),
            }),
        )
    }

    fn bridge(&self, bridge: &BridgeProbe) -> String {
        if !bridge.present {
            return format!("{}: {}", bridge.name, self.text("missing", &json!({})));
        }
        let mut said = vec![self.text("present", &json!({}))];
        if !bridge.vlan_filtering && !bridge.vlans.is_empty() {
            said.push(self.text("unfiltered", &json!({})));
        }
        if let Some(vlan) = bridge.default_vlan
            && !keeps_vlans_apart(vlan)
            && !bridge.vlans.is_empty()
        {
            let params = json!({ "bridge": bridge.name, "vlan": vlan });
            said.push(self.text("default_vlan", &params));
        }
        if bridge.untagged {
            said.push(self.text("untagged", &json!({})));
        }
        if !bridge.vlans.is_empty() {
            let vlans = bridge.vlans.join(", ");
            said.push(self.text("vlans", &json!({ "vlans": vlans })));
        }
        format!("{}: {}", bridge.name, said.join(", "))
    }

    fn storages(&self, facts: &Facts, measured: &Measured, known: &[String]) -> Vec<String> {
        let mut names: Vec<&String> = known.iter().collect();
        let offered = facts.storages.iter().map(|storage| &storage.name);
        names.extend(offered.filter(|name| !known.contains(name)));
        names
            .into_iter()
            .map(|name| {
                let mut said = Vec::new();
                match measured.storages.get(name) {
                    Some(room) => {
                        said.push(self.room(room.total_mib, room.free_mib));
                        let copies = if room.clones { "clones" } else { "no_clones" };
                        said.push(self.text(copies, &json!({})));
                        if !room.prepared {
                            said.push(self.text("unprepared", &json!({})));
                        }
                    }
                    None => said.push(self.text("unusable", &json!({}))),
                }
                if !known.contains(name) {
                    said.push(self.text("unknown", &json!({})));
                }
                format!("{name}: {}", said.join(", "))
            })
            .collect()
    }
}

fn view(
    node: &node::Model,
    cluster: &cluster::Model,
    storages: &[String],
    words: &Words<'_>,
) -> Result<NodeView> {
    let card = card(node, cluster)?;
    let facts = node.facts()?;
    let measured = node.measured()?;
    let (state, state_tone) = match node.state.as_str() {
        node::STATE_ONLINE => (State::Online, "success"),
        node::STATE_UNREACHABLE => (State::Unreachable, "danger"),
        _ => (State::Unknown, "neutral"),
    };
    let known = facts.as_ref();
    let version = known.and_then(|facts| facts.hypervisor.as_ref());
    let total = card.memory.total_mib;
    let used = total.saturating_sub(card.memory.free_mib);
    Ok(NodeView {
        name: node.name.clone(),
        state,
        state_tone,
        error: node
            .error
            .as_deref()
            .map(|key| words.say(key, &json!({ "detail": node.detail() }))),
        seen_at: node.seen_at,
        takes_machines: card.takes_machines(),
        refusals: card
            .refusals
            .iter()
            .map(|refusal| {
                let key = format!("{REFUSAL}.{}", refusal.as_str());
                let params = json!({
                    "error": known.and_then(Facts::hypervisor_fault),
                    "libvirt": known.and_then(Facts::libvirt),
                    "needed": needed_libvirt(),
                });
                words.say(&key, &params)
            })
            .collect(),
        maintenance: node.maintenance,
        cluster_name: cluster.name.clone(),
        cpu_level: cluster.cpu_level.clone(),
        threads: known.map(|facts| facts.threads),
        memory: known.map(|_| words.memory(&card, cluster)),
        memory_share: (total > 0).then(|| used as f64 / total as f64),
        storages: known.map_or_else(Vec::new, |facts| words.storages(facts, &measured, storages)),
        kernel: known.map(|facts| {
            let kernel = facts.kernel.as_deref().unwrap_or_default();
            format!("{kernel} {}", facts.arch).trim().to_owned()
        }),
        qemu: version.map(|version| version.qemu.clone()),
        libvirt: known.and_then(Facts::libvirt).map(str::to_owned),
        virtualization: known.map(|facts| facts.kvm),
        isolation: known.map(|facts| facts.isolated),
        bridges: known.map_or_else(Vec::new, |facts| {
            facts
                .bridges
                .iter()
                .map(|bridge| words.bridge(bridge))
                .collect()
        }),
    })
}

pub(crate) fn get() -> FunctionDef {
    function::<Pick, NodeView>(GET)
        .kind(Kind::Get)
        .level(Level::Admin)
        .unowned()
        .ui(ObjectScreen::new("vm.node.get.title").action(
            Action::new("check", ActionRole::Button)
                .function(CHECK)
                .params([("id", "$screen.params.id")])
                .icon("refresh-cw"),
        ))
        .handler(|call: Call<Pick>| async move {
            let db = call.db();
            let node = node::Entity::find_by_id(call.params().id.to_string())
                .one(db)
                .await?
                .ok_or_else(not_found)?;
            let cluster = cluster::Entity::find_by_id(node.cluster_id.as_str())
                .one(db)
                .await?
                .ok_or_else(not_found)?;
            let storages: Vec<String> = storage::Entity::find()
                .filter(storage::Column::ClusterId.eq(cluster.id.as_str()))
                .order_by_asc(storage::Column::Name)
                .all(db)
                .await?
                .into_iter()
                .map(|storage| storage.name)
                .collect();
            view(&node, &cluster, &storages, &Words::of(&call)?)
        })
}

pub(crate) fn check() -> FunctionDef {
    function::<Pick, Asked>(CHECK)
        .kind(Kind::Action)
        .mode(Mode::Read)
        .level(Level::Admin)
        .unowned()
        .handler(|call: Call<Pick>| async move {
            let asked = call
                .require::<dyn Nodes>()?
                .check(&call.params().id)
                .await?;
            let error = match asked {
                Checked::Answered => None,
                Checked::Silent(error) => Some(error.key().to_owned()),
            };
            Ok(Asked {
                answered: error.is_none(),
                error,
            })
        })
}

fn not_found() -> KeelError {
    KeelError::not_found("keel.error.not_found")
}
