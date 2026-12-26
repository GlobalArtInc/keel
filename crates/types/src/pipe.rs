use std::fmt;

use chrono::{DateTime, Utc};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

const HIDDEN: &str = "***";

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PipeTicket {
    pub ticket: String,
    pub path: String,
    pub expires_at: DateTime<Utc>,
}

impl fmt::Debug for PipeTicket {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PipeTicket")
            .field("ticket", &HIDDEN)
            .field("path", &self.path)
            .field("expires_at", &self.expires_at)
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_pipe_ticket_travels_in_camel_case_and_never_shows_its_secret_in_debug() {
        let ticket = PipeTicket {
            ticket: "5ec4e7".into(),
            path: "/api/v1/pipe".into(),
            expires_at: "2026-12-25T10:00:30Z".parse().unwrap(),
        };
        let shown = format!("{ticket:?}");
        assert!(!shown.contains("5ec4e7"), "{shown}");
        assert!(shown.contains("***"), "{shown}");
        let wire = json!({
            "ticket": "5ec4e7",
            "path": "/api/v1/pipe",
            "expiresAt": "2026-12-25T10:00:30Z"
        });
        assert_eq!(serde_json::to_value(&ticket).unwrap(), wire);
        assert_eq!(serde_json::from_value::<PipeTicket>(wire).unwrap(), ticket);
    }
}
