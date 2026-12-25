use std::net::{Ipv6Addr, SocketAddr};

use keel_sdk::prelude::*;

pub const SECTION: &str = "cluster";
pub const PORT: u16 = 1501;
pub const ERROR_ADDRESS: &str = "cluster.error.address";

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

impl ClusterConfig {
    pub fn host(&self) -> Result<&str> {
        self.address
            .rsplit_once(':')
            .filter(|(_, port)| port.parse::<u16>().is_ok())
            .map(|(host, _)| host)
            .ok_or_else(|| KeelError::conflict(ERROR_ADDRESS))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_has_a_host_only_with_a_port_that_exists() {
        for (address, host) in [
            ("panel.example.com:1501", Some("panel.example.com")),
            ("[2001:db8::1]:65535", Some("[2001:db8::1]")),
            ("panel.example.com:65536", None),
            ("panel.example.com:99999", None),
            ("", None),
        ] {
            let config = ClusterConfig {
                address: address.to_owned(),
                ..ClusterConfig::default()
            };
            match (config.host(), host) {
                (Ok(found), Some(host)) => assert_eq!(found, host),
                (Err(refused), None) => assert_eq!(refused.key(), ERROR_ADDRESS, "{address}"),
                (found, _) => panic!("{address}: {found:?}"),
            }
        }
    }
}
