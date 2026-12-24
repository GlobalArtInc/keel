use std::time::Duration;

use keel::prelude::*;

pub(crate) const SECTION: &str = "hosting_database";
const DUMPS_DIR: &str = "/var/lib/keel-panel-dumps";
const LOCK_PAUSES: [u64; 5] = [10, 30, 90, 270, 810];

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", default, deny_unknown_fields)]
#[schemars(crate = "keel::sdk::schemars")]
pub(crate) struct DatabaseConfig {
    #[schemars(length(min = 2, max = 200), pattern(r"^(/[A-Za-z0-9._-]+)+$"))]
    pub(crate) dumps_dir: String,
    #[schemars(length(max = 20), inner(range(min = 1, max = 86400)))]
    pub(crate) lock_pauses: Vec<u64>,
}

impl Default for DatabaseConfig {
    fn default() -> Self {
        Self {
            dumps_dir: DUMPS_DIR.to_owned(),
            lock_pauses: LOCK_PAUSES.to_vec(),
        }
    }
}

impl DatabaseConfig {
    pub(crate) fn lock_pauses(&self) -> Vec<Duration> {
        self.lock_pauses
            .iter()
            .map(|seconds| Duration::from_secs(*seconds))
            .collect()
    }

    pub(crate) fn dump_path(&self, file: &str) -> String {
        format!("{}/{file}", self.dumps_dir.trim_end_matches('/'))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_section_defaults_to_the_dump_root_of_the_agent_policy() {
        assert_eq!(
            DatabaseConfig::default().dump_path("keel-panel-01J9.sql"),
            "/var/lib/keel-panel-dumps/keel-panel-01J9.sql"
        );
    }
}
