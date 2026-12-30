use std::collections::BTreeMap;
use std::sync::OnceLock;

use keel::prelude::*;
use keel::sdk::futures::{StreamExt, stream};
use keel::sdk::sea_orm::{EntityTrait, QueryOrder};
use keel::sdk::system::Texts;
use keel::types::ErrorCode;
use keel_system::notify::api::{ProblemSource, Raise, Severity};
use keel_vm_nodes::api::{
    BridgeCard, BridgeFault, Checked, NodeCard, NodeDirectory, Nodes, Refusal,
};

use crate::access::reference;
use crate::api::NetworkRef;
use crate::network;

pub(crate) const CHECK: &str = "vm.network.check";
const MISSING: &str = "vm.network.missing";
const DETACHED: &str = "vm.network.error.detached";
const ADVICE: &str = "vm.network.advice";
const AT_ONCE: usize = 8;

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Pick {
    id: Id,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "lowercase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "lowercase")]
pub(crate) enum NetworkStanding {
    Ready,
    Partial,
    Absent,
    Silent,
    #[default]
    Nodeless,
}

impl NetworkStanding {
    pub(crate) const ALL: [NetworkStanding; 5] = [
        NetworkStanding::Ready,
        NetworkStanding::Partial,
        NetworkStanding::Absent,
        NetworkStanding::Silent,
        NetworkStanding::Nodeless,
    ];

    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            NetworkStanding::Ready => "ready",
            NetworkStanding::Partial => "partial",
            NetworkStanding::Absent => "absent",
            NetworkStanding::Silent => "silent",
            NetworkStanding::Nodeless => "nodeless",
        }
    }

    pub(crate) const fn tone(self) -> Tone {
        match self {
            NetworkStanding::Ready => Tone::Success,
            NetworkStanding::Partial => Tone::Warning,
            NetworkStanding::Absent => Tone::Danger,
            NetworkStanding::Silent | NetworkStanding::Nodeless => Tone::Neutral,
        }
    }

    const fn badge(self) -> &'static str {
        match self {
            NetworkStanding::Ready => "success",
            NetworkStanding::Partial => "warning",
            NetworkStanding::Absent => "danger",
            NetworkStanding::Silent | NetworkStanding::Nodeless => "neutral",
        }
    }
}

pub(crate) struct Heard {
    node: String,
    bridges: Option<Vec<BridgeCard>>,
}

#[derive(Debug, Default, PartialEq, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
pub(crate) struct Report {
    #[schemars(extend("x-ui" = json!({ "badge": "stateTone" })))]
    state: NetworkStanding,
    state_tone: &'static str,
    advice: Option<String>,
    name: String,
    bridge: String,
    vlan: Option<u16>,
    ready: Vec<String>,
    silent: Vec<String>,
    missing: Vec<String>,
    unfiltered: Vec<String>,
    default_vlan: Vec<String>,
    refused: Vec<String>,
}

impl Report {
    pub(crate) fn of(network: &NetworkRef, heard: &[Heard]) -> Self {
        let mut report = Self {
            name: network.name.clone(),
            bridge: network.bridge.clone(),
            vlan: network.vlan,
            ..Self::default()
        };
        for Heard { node, bridges } in heard {
            match bridges {
                Some(bridges) => report.add(node, &faults(bridges, network)),
                None => report.silent.push(node.clone()),
            }
        }
        report.state = report.standing();
        report.state_tone = report.state.badge();
        report
    }

    pub(crate) fn state(&self) -> NetworkStanding {
        self.state
    }

    fn add(&mut self, node: &str, faults: &[BridgeFault]) {
        if faults.is_empty() {
            self.ready.push(node.to_owned());
        }
        for fault in faults {
            let named = match fault {
                BridgeFault::Missing => &mut self.missing,
                BridgeFault::Filtering => &mut self.unfiltered,
                BridgeFault::Default => &mut self.default_vlan,
                BridgeFault::Vlan | BridgeFault::Untagged => &mut self.refused,
            };
            named.push(node.to_owned());
        }
    }

    fn standing(&self) -> NetworkStanding {
        let faulty = [
            &self.missing,
            &self.unfiltered,
            &self.default_vlan,
            &self.refused,
        ]
        .iter()
        .any(|nodes| !nodes.is_empty());
        match (self.ready.is_empty(), faulty, self.silent.is_empty()) {
            (true, false, true) => NetworkStanding::Nodeless,
            (_, false, false) => NetworkStanding::Silent,
            (_, false, true) => NetworkStanding::Ready,
            (true, true, true) => NetworkStanding::Absent,
            (_, true, _) => NetworkStanding::Partial,
        }
    }

    fn advise(&mut self, say: impl Fn(&str, &Value) -> String) {
        let allowed = if self.vlan.is_some() {
            "vlan"
        } else {
            "untagged"
        };
        let steps: Vec<String> = [
            ("missing", &self.missing),
            ("unfiltered", &self.unfiltered),
            ("default_vlan", &self.default_vlan),
            (allowed, &self.refused),
            ("silent", &self.silent),
        ]
        .into_iter()
        .filter(|(_, nodes)| !nodes.is_empty())
        .map(|(step, nodes)| {
            let params = json!({
                "bridge": self.bridge,
                "vlan": self.vlan,
                "nodes": nodes.join(", "),
            });
            say(&format!("{ADVICE}.{step}"), &params)
        })
        .collect();
        self.advice = (!steps.is_empty()).then(|| steps.join(". "));
    }
}

pub(crate) async fn last_answers(
    db: &Db,
    directory: &dyn NodeDirectory,
    cluster: &Id,
) -> Result<Vec<Heard>> {
    let mut heard = Vec::new();
    for node in directory.nodes(db, cluster).await? {
        let silent = node
            .refusals
            .iter()
            .any(|refusal| matches!(refusal, Refusal::Unknown | Refusal::Unreachable));
        let bridges = if silent {
            None
        } else {
            Some(directory.bridges(db, &node.id).await?)
        };
        heard.push(Heard {
            node: node.name,
            bridges,
        });
    }
    Ok(heard)
}

#[derive(Default)]
pub(crate) struct Watch {
    directory: OnceLock<Arc<dyn NodeDirectory>>,
}

impl Watch {
    pub(crate) fn attach(&self, ctx: &Context) -> Result<()> {
        self.directory
            .set(ctx.require::<dyn NodeDirectory>()?)
            .map_err(|_| KeelError::internal(DETACHED))
    }

    async fn missing(&self, db: &Db) -> Result<Vec<Raise>> {
        let directory = self
            .directory
            .get()
            .ok_or_else(|| KeelError::unavailable(DETACHED))?;
        let mut clusters: BTreeMap<Id, Vec<NetworkRef>> = BTreeMap::new();
        for row in network::Entity::find()
            .order_by_asc(network::Column::Id)
            .all(db)
            .await?
        {
            let network = reference(row)?;
            clusters.entry(network.cluster).or_default().push(network);
        }
        let mut raises = Vec::new();
        for (cluster, networks) in clusters {
            for node in directory.nodes(db, &cluster).await? {
                if node.seen_at.is_some() {
                    let bridges = directory.bridges(db, &node.id).await?;
                    raises.extend(absent(&node, &bridges, &networks)?);
                }
            }
        }
        Ok(raises)
    }
}

fn absent(node: &NodeCard, bridges: &[BridgeCard], networks: &[NetworkRef]) -> Result<Vec<Raise>> {
    networks
        .iter()
        .filter(|network| faults(bridges, network).contains(&BridgeFault::Missing))
        .map(|network| {
            let subject = format!("{}/{}", network.id, node.id);
            Raise::new(MISSING, &subject, Severity::Critical).params(json!({
                "name": network.name,
                "bridge": network.bridge,
                "node": node.name,
            }))
        })
        .collect()
}

fn faults(bridges: &[BridgeCard], network: &NetworkRef) -> Vec<BridgeFault> {
    bridges
        .iter()
        .find(|bridge| bridge.name == network.bridge)
        .map_or_else(
            || vec![BridgeFault::Missing],
            |bridge| bridge.faults(network.vlan),
        )
}

pub(crate) fn source(watch: Arc<Watch>) -> ProblemSource {
    ProblemSource::new(MISSING, move |db| {
        let watch = Arc::clone(&watch);
        async move { watch.missing(&db).await }
    })
}

pub(crate) fn check() -> FunctionDef {
    function::<Pick, Report>(CHECK)
        .kind(Kind::Get)
        .level(Level::Admin)
        .unowned()
        .ui(ObjectScreen::new("vm.network.check.title")
            .action(Action::new("refresh", ActionRole::Refresh)))
        .handler(|call: Call<Pick>| async move {
            let db = call.db();
            let network = network::Entity::find_by_id(call.params().id.to_string())
                .one(db)
                .await?
                .map(reference)
                .transpose()?
                .ok_or_else(|| KeelError::not_found("keel.error.not_found"))?;
            let nodes = call.require::<dyn Nodes>()?;
            let directory = call.require::<dyn NodeDirectory>()?;
            let known = directory.nodes(db, &network.cluster).await?;
            let asked: Vec<(NodeCard, Result<Checked>)> = stream::iter(known)
                .map(|node| async {
                    let checked = nodes.check(&node.id).await;
                    (node, checked)
                })
                .buffered(AT_ONCE)
                .collect()
                .await;
            let mut heard = Vec::new();
            for (node, checked) in asked {
                let bridges = match checked {
                    Ok(Checked::Answered) => Some(directory.bridges(db, &node.id).await?),
                    Ok(Checked::Silent(_)) => None,
                    Err(error) if error.code() == ErrorCode::NotFound => continue,
                    Err(error) => return Err(error),
                };
                heard.push(Heard {
                    node: node.name,
                    bridges,
                });
            }
            let mut report = Report::of(&network, &heard);
            let texts = call.require::<dyn Texts>()?;
            let lang = call.principal().lang.as_str();
            report.advise(|key, params| {
                texts
                    .text(lang, key, params)
                    .unwrap_or_else(|| key.to_owned())
            });
            Ok(report)
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn network() -> NetworkRef {
        NetworkRef {
            id: Id::generate(),
            cluster: Id::generate(),
            name: "public".to_owned(),
            bridge: "br0".to_owned(),
            vlan: Some(120),
        }
    }

    fn heard(said: &str) -> Heard {
        let bridge = |present, vlans: &[&str]| BridgeCard {
            name: "br0".to_owned(),
            present,
            vlan_filtering: true,
            default_vlan: Some(if said == "mixing" { 10 } else { 1 }),
            untagged: true,
            vlans: vlans.iter().map(|range| range.parse().unwrap()).collect(),
        };
        Heard {
            node: said.to_owned(),
            bridges: match said {
                "ready" | "mixing" => Some(vec![bridge(true, &["120"])]),
                "gone" => Some(vec![bridge(false, &["120"])]),
                "refusing" => Some(vec![bridge(true, &[])]),
                _ => None,
            },
        }
    }

    #[test]
    fn a_network_stands_as_the_answers_of_the_nodes_of_its_cluster_leave_it() {
        for (nodes, standing) in [
            (&[][..], NetworkStanding::Nodeless),
            (&["ready"][..], NetworkStanding::Ready),
            (&["ready", "ready"][..], NetworkStanding::Ready),
            (&["ready", "gone"][..], NetworkStanding::Partial),
            (&["ready", "refusing"][..], NetworkStanding::Partial),
            (&["ready", "mixing"][..], NetworkStanding::Partial),
            (&["mixing"][..], NetworkStanding::Absent),
            (&["gone", "silent"][..], NetworkStanding::Partial),
            (&["gone"][..], NetworkStanding::Absent),
            (&["gone", "refusing"][..], NetworkStanding::Absent),
            (&["silent"][..], NetworkStanding::Silent),
            (&["ready", "silent"][..], NetworkStanding::Silent),
        ] {
            let answers: Vec<Heard> = nodes.iter().copied().map(heard).collect();
            let report = Report::of(&network(), &answers);
            assert_eq!(report.state(), standing, "{nodes:?}");
        }
    }
}
