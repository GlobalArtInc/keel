use std::net::{Ipv6Addr, SocketAddr};

use keel_sdk::prelude::*;

pub const SECTION: &str = "cluster";
pub const PORT: u16 = 1501;

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde", default, deny_unknown_fields)]
#[schemars(crate = "keel_sdk::schemars")]
pub struct ClusterConfig {
    pub listen: SocketAddr,
    #[schemars(
        length(max = 260),
        pattern(
            r"^(([A-Za-z0-9]([A-Za-z0-9.-]*[A-Za-z0-9])?|\[[0-9A-Fa-f:.]+\]):[1-9][0-9]{0,4})?$"
        )
    )]
    pub address: String,
}

impl Default for ClusterConfig {
    fn default() -> Self {
        Self {
            listen: SocketAddr::from((Ipv6Addr::UNSPECIFIED, PORT)),
            address: String::new(),
        }
    }
}
