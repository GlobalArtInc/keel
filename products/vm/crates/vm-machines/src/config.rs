use std::time::Duration;

use keel::prelude::*;
use keel::sdk::chrono::TimeDelta;

pub(crate) const SECTION: &str = "vm";
const LAST_RUNG: Duration = Duration::from_secs(15);

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", default, deny_unknown_fields)]
#[schemars(crate = "keel::sdk::schemars")]
pub(crate) struct MachineConfig {
    #[schemars(length(min = 1, max = 32), inner(range(min = 1, max = 600_000)))]
    retry_ms: Vec<u64>,
    #[schemars(range(min = 1, max = 86_400))]
    seal_after_seconds: u32,
}

impl Default for MachineConfig {
    fn default() -> Self {
        Self {
            retry_ms: vec![1000, 2000, 4000, 8000, 15_000],
            seal_after_seconds: 900,
        }
    }
}

impl MachineConfig {
    pub(crate) fn rung(&self, failures: usize) -> Duration {
        let rung = self.retry_ms.get(failures).or(self.retry_ms.last());
        rung.map_or(LAST_RUNG, |ms| Duration::from_millis(*ms))
    }

    pub(crate) fn seal_after(&self) -> TimeDelta {
        TimeDelta::seconds(self.seal_after_seconds.into())
    }
}

#[cfg(test)]
mod tests {
    use keel::sdk::serde_json;

    use super::*;

    #[test]
    fn the_last_rung_of_the_ladder_repeats_and_an_unknown_field_is_refused() {
        let config: MachineConfig = serde_json::from_value(json!({})).unwrap();
        let rungs = [0, 1, 4, 5, usize::MAX].map(|failures| config.rung(failures).as_secs());
        assert_eq!(rungs, [1, 2, 15, 15, 15]);
        assert_eq!(config.seal_after(), TimeDelta::minutes(15));
        let unknown = json!({ "retry_seconds": [1] });
        assert!(serde_json::from_value::<MachineConfig>(unknown).is_err());
    }
}
