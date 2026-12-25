use keel::prelude::*;
use keel::sdk::serde_json::Map;
use keel::sdk::system::Texts;
use keel::types::ErrorCode;

use crate::text::say;
use crate::wire::Told;

const SEVERAL: &str = "containers.failed.refused";
const NO_WORDS: &str = "containers.container.error.other";
const KEYS_INSIDE: [&str; 3] = ["why", "denied", "cause"];

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "ContainersReason")]
pub(crate) struct Reason {
    pub(crate) key: String,
    #[serde(default)]
    pub(crate) params: Map<String, Value>,
}

impl Reason {
    pub(crate) fn plain(key: &str) -> Self {
        Self {
            key: key.to_owned(),
            params: Map::new(),
        }
    }

    pub(crate) fn of(told: Told, texts: &dyn Texts, lang: &str) -> Self {
        let first = (told.key == SEVERAL)
            .then(|| told.refusals.into_iter().next())
            .flatten();
        let mut reason = match first {
            Some(refusal) => {
                let mut params = refusal.params;
                params.insert("field".to_owned(), json!(refusal.field));
                Self {
                    key: refusal.key,
                    params,
                }
            }
            None => Self {
                key: told.key,
                params: told.params,
            },
        };
        for name in KEYS_INSIDE {
            let known = Value::Object(reason.params.clone());
            let words = reason
                .params
                .get(name)
                .and_then(Value::as_str)
                .and_then(|key| texts.text(lang, key, &known));
            if let Some(words) = words {
                reason.params.insert(name.to_owned(), json!(words));
            }
        }
        let known = Value::Object(reason.params.clone());
        if texts.text(lang, &reason.key, &known).is_some() {
            return reason;
        }
        tracing::warn!(
            key = reason.key,
            "a refusal of the agent has no words in the dictionary"
        );
        Self {
            params: Map::from_iter([("key".to_owned(), json!(reason.key))]),
            key: NO_WORDS.to_owned(),
        }
    }

    pub(crate) fn spoken(&self, texts: &dyn Texts, lang: &str) -> String {
        let told = Told {
            key: self.key.clone(),
            params: self.params.clone(),
            refusals: Vec::new(),
        };
        let reason = Self::of(told, texts, lang);
        say(texts, lang, &reason.key, Value::Object(reason.params))
    }

    pub(crate) fn error(&self) -> KeelError {
        self.params.iter().fold(
            KeelError::with_key(code(&self.key), self.key.as_str()),
            |error, (name, value)| error.param(name.as_str(), value.clone()),
        )
    }
}

fn code(key: &str) -> ErrorCode {
    match key {
        "containers.container.error.lost"
        | "containers.failed.busy"
        | "containers.failed.engine_off"
        | "containers.failed.engine_silent"
        | "containers.failed.no_engine" => ErrorCode::Unavailable,
        "containers.failed.no_container"
        | "containers.failed.no_image"
        | "containers.failed.no_volume"
        | "containers.failed.not_found" => ErrorCode::NotFound,
        "host.error.policy" => ErrorCode::Forbidden,
        _ => ErrorCode::Conflict,
    }
}
