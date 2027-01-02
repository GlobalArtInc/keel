use std::net::IpAddr;

use serde::Deserialize;
use serde_json::Value;

use crate::table::{OPENED, OPENED_V6, TABLE, TRIAL, VERSION_CHAIN, VersionId};

pub(crate) const INPUT: &str = "input";
const SCHEMA: u64 = 1;

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("the answer of nft is not understood: {0}")]
pub struct Unreadable(pub(crate) String);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Confirmed,
    Trial { left: u32 },
    Expired,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Opened {
    pub address: IpAddr,
    pub from: u16,
    pub to: u16,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Table {
    Absent,
    Torn,
    Loaded {
        id: VersionId,
        phase: Phase,
        opened: Vec<Opened>,
    },
}

#[derive(Deserialize)]
struct Listing {
    nftables: Vec<Value>,
}

pub(crate) fn objects(listing: &str) -> Result<Vec<(String, Value)>, Unreadable> {
    let listing: Listing =
        serde_json::from_str(listing).map_err(|error| Unreadable(error.to_string()))?;
    let mut objects = Vec::with_capacity(listing.nftables.len());
    for object in listing.nftables {
        let object = match object {
            Value::Object(object) if object.len() == 1 => object,
            _ => return Err(Unreadable("an object does not have one name".to_owned())),
        };
        objects.extend(object);
    }
    let schema = objects
        .iter()
        .find(|(kind, _)| kind == "metainfo")
        .and_then(|(_, about)| about["json_schema_version"].as_u64());
    if schema == Some(SCHEMA) {
        Ok(objects)
    } else {
        Err(Unreadable("the schema is not the known one".to_owned()))
    }
}

pub fn read(listing: &str) -> Result<Table, Unreadable> {
    let objects = objects(listing)?;
    let ours = |kind: &'static str| {
        objects
            .iter()
            .filter(move |(found, about)| found == kind && about["table"] == TABLE)
            .map(|(_, about)| about)
    };
    let version = ours("chain")
        .filter_map(|chain| chain["name"].as_str()?.strip_prefix(VERSION_CHAIN))
        .collect::<Vec<_>>();
    let [version] = version[..] else {
        return Ok(Table::Torn);
    };
    let Ok(id) = VersionId::new(version) else {
        return Ok(Table::Torn);
    };
    let is_hooked = ours("chain").any(|chain| chain["name"] == INPUT && chain["hook"] == INPUT);
    if !is_hooked || !ours("rule").any(|rule| rule["chain"] == INPUT) {
        return Ok(Table::Torn);
    }
    let set = |name: &str| ours("set").find(|set| set["name"] == name);
    let mut opened = Vec::new();
    for connections in [OPENED, OPENED_V6].into_iter().filter_map(set) {
        for element in elements(connections) {
            opened.push(connection(element)?);
        }
    }
    let phase = match set(TRIAL) {
        None => Phase::Confirmed,
        Some(trial) => match left(trial)? {
            Some(left) => Phase::Trial { left },
            None => Phase::Expired,
        },
    };
    Ok(Table::Loaded { id, phase, opened })
}

pub(crate) fn elements(set: &Value) -> &[Value] {
    set["elem"].as_array().map_or(&[], Vec::as_slice)
}

fn left(trial: &Value) -> Result<Option<u32>, Unreadable> {
    let mut left = Vec::new();
    for family in ["ipv4", "ipv6"] {
        let alive = elements(trial)
            .iter()
            .map(|element| &element["elem"])
            .find(|element| element["val"] == family);
        let Some(alive) = alive else {
            return Ok(None);
        };
        let seconds = alive["expires"]
            .as_u64()
            .and_then(|seconds| u32::try_from(seconds).ok())
            .ok_or_else(|| Unreadable("the trial does not say when it ends".to_owned()))?;
        left.push(seconds);
    }
    Ok(left.into_iter().min())
}

fn connection(element: &Value) -> Result<Opened, Unreadable> {
    let parts = &element["elem"]["val"]["concat"];
    let (address, from, to) = serde_json::from_value(parts.clone())
        .map_err(|_| Unreadable("a recorded connection is not understood".to_owned()))?;
    Ok(Opened { address, from, to })
}
