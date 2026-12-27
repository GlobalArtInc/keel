use chrono::{DateTime, Utc};
use serde::Deserialize;

use crate::address::{ObjectName, Path, Scope};
use crate::client::Client;
use crate::error::Error;
use crate::model::{Condition, ROLE_LABEL, Texts};
use crate::objects::Object;
use crate::pages::{Objects, Placed};
use crate::quantity;
use crate::table::{Head, Pick, RawHead, Table, TableQuery};
use crate::workloads::{NODES, POD, quoted};

const READY: &str = "Ready";
const INSIDE: &str = "InternalIP";
const OUTSIDE: &str = "ExternalIP";
const ROLES_CAP: usize = 16;
const WORD_CAP: usize = 64;
const ADDRESS_CAP: usize = 253;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NodeStatus {
    Ready,
    Cordoned,
    NotReady,
    Unknown,
}

#[derive(Clone, Debug, PartialEq)]
pub struct NodeList {
    pub nodes: Vec<NodeEntry>,
    pub cut: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct NodeEntry {
    pub uid: String,
    pub name: String,
    pub object: Option<ObjectName>,
    pub created_at: Option<DateTime<Utc>>,
    pub status: NodeStatus,
    pub roles: Vec<String>,
    pub version: String,
    pub address: Option<String>,
    pub cpu: Option<f64>,
    pub memory: Option<i64>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Capacity {
    pub cpu: Option<f64>,
    pub memory: Option<i64>,
    pub pods: Option<i64>,
}

#[derive(Deserialize)]
struct RawNode {
    metadata: Option<RawHead>,
    spec: Option<RawSpec>,
    status: Option<RawStatus>,
}

#[derive(Deserialize)]
struct RawSpec {
    unschedulable: Option<bool>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawStatus {
    allocatable: Option<Texts>,
    addresses: Option<Vec<RawAddress>>,
    conditions: Option<Vec<Condition>>,
    node_info: Option<RawInfo>,
}

#[derive(Deserialize)]
struct RawAddress {
    r#type: Option<String>,
    address: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawInfo {
    kubelet_version: Option<String>,
}

impl NodeStatus {
    pub const ALL: [Self; 4] = [Self::Ready, Self::Cordoned, Self::NotReady, Self::Unknown];

    pub fn key(self) -> &'static str {
        match self {
            Self::Ready => "ready",
            Self::Cordoned => "cordoned",
            Self::NotReady => "not_ready",
            Self::Unknown => "unknown",
        }
    }

    pub fn is_unready(self) -> bool {
        matches!(self, Self::NotReady | Self::Unknown)
    }

    pub fn of(node: &Object) -> Self {
        let ready = node
            .status()
            .and_then(|status| status["conditions"].as_array())
            .into_iter()
            .flatten()
            .find(|condition| condition["type"] == READY)
            .and_then(|condition| condition["status"].as_str());
        Self::judged(ready, node.value()["spec"]["unschedulable"] == true)
    }

    fn judged(ready: Option<&str>, is_cordoned: bool) -> Self {
        match ready {
            Some("True") if is_cordoned => Self::Cordoned,
            Some("True") => Self::Ready,
            Some("False") => Self::NotReady,
            _ => Self::Unknown,
        }
    }
}

impl Capacity {
    pub fn of(node: &Object) -> Self {
        let amount =
            |part: &str, key: &str| node.status().and_then(|status| status[part][key].as_str());
        Self {
            cpu: amount("allocatable", "cpu").and_then(quantity::parse),
            memory: amount("allocatable", "memory").and_then(quantity::whole),
            pods: amount("capacity", "pods").and_then(quantity::whole),
        }
    }
}

impl RawNode {
    fn read(self) -> NodeEntry {
        let head = self.metadata.unwrap_or_default();
        let roles: Vec<String> = head
            .labels
            .iter()
            .flatten()
            .filter_map(|(label, _)| label.strip_prefix(ROLE_LABEL))
            .filter(|role| !role.is_empty())
            .take(ROLES_CAP)
            .map(str::to_owned)
            .collect();
        let Head {
            uid,
            name,
            object,
            created_at,
            mut room,
            ..
        } = head.read(false);
        let status = self.status.unwrap_or_default();
        let ready = status
            .conditions
            .iter()
            .flatten()
            .find(|condition| condition.r#type == READY)
            .map(|condition| condition.status.as_str());
        let is_cordoned = self.spec.and_then(|spec| spec.unschedulable) == Some(true);
        let addresses = status.addresses.unwrap_or_default();
        let place = |kind: &str| {
            addresses
                .iter()
                .filter(|own| own.r#type.as_deref() == Some(kind))
                .find_map(|own| own.address.as_deref().filter(|address| !address.is_empty()))
        };
        let room_for = |key: &str| status.allocatable.as_ref()?.get(key).map(String::as_str);
        let version = status.node_info.and_then(|info| info.kubelet_version);
        NodeEntry {
            status: NodeStatus::judged(ready, is_cordoned),
            roles: roles.iter().map(|role| room.text(role, WORD_CAP)).collect(),
            version: room.text(&version.unwrap_or_default(), WORD_CAP),
            address: place(INSIDE)
                .or_else(|| place(OUTSIDE))
                .map(|address| room.text(address, ADDRESS_CAP)),
            cpu: room_for("cpu").and_then(quantity::parse),
            memory: room_for("memory").and_then(quantity::whole),
            uid,
            name,
            object,
            created_at,
        }
    }
}

impl Placed for RawNode {
    fn home(&self) -> Option<&str> {
        self.metadata.home()
    }
}

impl Client {
    pub async fn node_list(&self, most: usize) -> Result<NodeList, Error> {
        let found = self
            .wire
            .capped(
                &Scope::All,
                |_| Path::of(NODES, None),
                &mut Objects(RawNode::read),
                most,
            )
            .await?;
        Ok(NodeList {
            nodes: found.items,
            cut: found.cut,
        })
    }

    pub async fn node_pods(&self, node: &ObjectName) -> Result<Table, Error> {
        let query = TableQuery {
            rows: self.wire.limits.list_items,
            labels: &[],
        };
        let fields = format!("spec.nodeName={}", quoted(node.as_str()));
        let table = self
            .chosen(&POD, &Scope::All, query, Pick::Fields(&fields))
            .await?;
        if table.cut {
            return Err(Error::TooLarge);
        }
        Ok(table)
    }
}
