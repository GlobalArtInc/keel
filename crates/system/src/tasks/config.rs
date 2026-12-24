use keel_sdk::schemars::JsonSchema;
use keel_sdk::serde::Deserialize;

pub const SECTION: &str = "task";

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde", default, deny_unknown_fields)]
#[schemars(crate = "keel_sdk::schemars")]
pub(super) struct TaskConfig {
    #[schemars(range(min = 4, max = 1024))]
    pub(super) max_running: u16,
}

impl Default for TaskConfig {
    fn default() -> Self {
        Self { max_running: 32 }
    }
}

#[cfg(test)]
mod tests {
    use keel_sdk::serde_json::{self, json};

    use super::*;

    #[test]
    fn the_section_defaults_to_thirty_two_jobs_and_refuses_an_unknown_field() {
        let parsed = |section| serde_json::from_value::<TaskConfig>(section);
        assert_eq!(parsed(json!({})).unwrap(), TaskConfig { max_running: 32 });
        assert_eq!(parsed(json!({ "max_running": 4 })).unwrap().max_running, 4);
        assert!(parsed(json!({ "max_runing": 4 })).is_err());
    }
}
