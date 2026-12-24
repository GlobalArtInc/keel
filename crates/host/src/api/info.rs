use keel_sdk::prelude::*;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde", default)]
#[schemars(crate = "keel_sdk::schemars")]
pub struct Cpu {
    pub model: Option<String>,
    pub cores: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde")]
#[schemars(crate = "keel_sdk::schemars")]
pub struct Capacity {
    pub total: u64,
    pub used: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde")]
#[schemars(crate = "keel_sdk::schemars")]
pub struct Disk {
    pub mount: String,
    pub total: u64,
    pub used: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde")]
#[schemars(crate = "keel_sdk::schemars")]
pub struct Load {
    pub one: f64,
    pub five: f64,
    pub fifteen: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde")]
#[schemars(crate = "keel_sdk::schemars")]
pub struct Ticks {
    pub busy: u64,
    pub total: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde", default)]
#[schemars(crate = "keel_sdk::schemars")]
pub struct SystemInfo {
    pub cpu: Cpu,
    pub memory: Option<Capacity>,
    pub swap: Option<Capacity>,
    pub disks: Vec<Disk>,
    pub load: Option<Load>,
    pub uptime: Option<u64>,
    pub processes: Option<u64>,
    pub node: Option<String>,
    pub os: Option<String>,
    pub kernel: Option<String>,
    pub arch: Option<String>,
    pub ticks: Option<Ticks>,
}
