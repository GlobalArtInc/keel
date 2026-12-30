use std::time::Duration;

use ipnet::IpNet;
use keel::prelude::*;
use keel::sdk::serde::{Deserializer, de::Error};

pub(crate) const SECTION: &str = "vm_image";

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", default, deny_unknown_fields)]
#[schemars(crate = "keel::sdk::schemars")]
pub(crate) struct ImageConfig {
    #[serde(deserialize_with = "networks")]
    #[schemars(with = "Vec<String>")]
    pub(crate) networks: Vec<IpNet>,
    #[schemars(length(min = 1, max = 32), inner(range(min = 1, max = 600_000)))]
    retry_ms: Vec<u64>,
    #[schemars(range(min = 1, max = 60_000))]
    poll_ms: u64,
    #[schemars(range(min = 1, max = 86_400))]
    patience_seconds: u64,
}

impl Default for ImageConfig {
    fn default() -> Self {
        Self {
            networks: Vec::new(),
            retry_ms: vec![1000, 2000, 4000, 8000, 15_000],
            poll_ms: 2000,
            patience_seconds: 300,
        }
    }
}

impl ImageConfig {
    pub(crate) fn rung(&self, failures: usize) -> Duration {
        let rung = self.retry_ms.get(failures).or(self.retry_ms.last());
        rung.map_or_else(|| self.poll(), |ms| Duration::from_millis(*ms))
    }

    pub(crate) fn poll(&self) -> Duration {
        Duration::from_millis(self.poll_ms)
    }

    pub(crate) fn patience(&self) -> Duration {
        Duration::from_secs(self.patience_seconds)
    }
}

fn networks<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<IpNet>, D::Error> {
    Vec::<String>::deserialize(deserializer)?
        .iter()
        .map(|text| {
            text.parse()
                .ok()
                .filter(|network: &IpNet| network.trunc() == *network)
                .ok_or_else(|| {
                    D::Error::custom(format!(
                        "{text:?} is no network such as \"10.20.0.0/16\" without bits set behind the prefix"
                    ))
                })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use keel::sdk::serde_json;

    use super::*;

    fn read(section: Value) -> std::result::Result<ImageConfig, serde_json::Error> {
        serde_json::from_value(section)
    }

    #[test]
    fn the_section_defaults_to_no_network_and_a_ladder_whose_last_rung_repeats() {
        let config = read(json!({})).unwrap();
        assert_eq!(config, ImageConfig::default());
        assert!(config.networks.is_empty());
        let rungs = [0, 1, 4, 5, usize::MAX].map(|failures| config.rung(failures).as_secs());
        assert_eq!(rungs, [1, 2, 15, 15, 15]);
        assert_eq!(config.poll(), Duration::from_secs(2));
        assert_eq!(config.patience(), Duration::from_secs(300));
    }

    #[test]
    fn a_network_with_bits_behind_its_prefix_and_an_unknown_field_are_refused() {
        let config = read(json!({ "networks": ["10.20.0.0/16", "fd00::/8"] })).unwrap();
        assert_eq!(config.networks.len(), 2);
        for section in [
            json!({ "networks": ["10.20.0.1/16"] }),
            json!({ "networks": ["10.20.0.1"] }),
            json!({ "network": ["10.20.0.0/16"] }),
        ] {
            assert!(read(section.clone()).is_err(), "{section}");
        }
    }
}
