use keel::prelude::*;
use keel::sdk::serde_json::Map;
use keel::sdk::system::Texts;
use keel::types::ErrorCode;

use crate::clean;
use crate::text::say;
use crate::wire::Told;

pub(crate) const SEVERAL: &str = "containers.failed.refused";
pub(crate) const NO_WORDS: &str = "containers.container.error.other";
const KEYS_INSIDE: [&str; 3] = ["why", "denied", "cause"];

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "ContainersReason")]
pub struct Reason {
    pub key: String,
    #[serde(default)]
    pub params: Map<String, Value>,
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
        clean::weighed(&mut reason.key, &mut reason.params, texts);
        reason.worded(texts, lang)
    }

    fn worded(self, texts: &dyn Texts, lang: &str) -> Self {
        let mut reason = self;
        for name in KEYS_INSIDE {
            let known = Value::Object(reason.params.clone());
            let words = reason
                .params
                .get(name)
                .and_then(Value::as_str)
                .filter(|key| clean::is_known(key))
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

    pub fn spoken(&self, texts: &dyn Texts, lang: &str) -> String {
        let reason = self.clone().worded(texts, lang);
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
        | "containers.container.error.stalled"
        | "containers.container.error.stuck"
        | "containers.container.error.unrecorded"
        | "containers.failed.busy"
        | "containers.failed.engine_off"
        | "containers.failed.engine_silent"
        | "containers.failed.engine_stopped"
        | "containers.failed.no_engine"
        | "containers.failed.shell_late"
        | "containers.terminal.off.server" => ErrorCode::Unavailable,
        "containers.failed.no_container"
        | "containers.failed.no_image"
        | "containers.failed.no_volume"
        | "containers.failed.not_found" => ErrorCode::NotFound,
        "host.error.policy" => ErrorCode::Forbidden,
        _ => ErrorCode::Conflict,
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::fs;

    use keel::sdk::serde_json;

    use super::*;
    use crate::operation::{TITLED, title_key};

    const GROUPS: [&str; 4] = ["failed", "refusal", "denied", "violation"];

    fn keys_in(source: &str) -> impl Iterator<Item = &str> {
        source.split('"').filter(|text| {
            let mut parts = text.split('.');
            parts.next() == Some("containers")
                && parts.next().is_some_and(|group| GROUPS.contains(&group))
                && parts.next().is_some_and(|name| !name.is_empty())
                && parts.next().is_none()
        })
    }

    #[test]
    fn every_reason_the_agent_can_give_has_words_in_both_languages() {
        let mut keys = BTreeSet::new();
        for folder in ["containers-agent", "containers-rules", "containers-core"] {
            let path = format!("{}/../{folder}/src", env!("CARGO_MANIFEST_DIR"));
            for file in fs::read_dir(path).expect("the sources") {
                let path = file.expect("a file").path();
                if path.extension().is_some_and(|end| end == "rs") {
                    let source = fs::read_to_string(path).expect("a source");
                    keys.extend(keys_in(&source).map(str::to_owned));
                }
            }
        }
        assert!(keys.len() > 100, "{keys:?}");
        assert!(keys.iter().all(|key| clean::is_known(key)), "{keys:?}");
        for text in [
            include_str!("../i18n/en.json"),
            include_str!("../i18n/ru.json"),
        ] {
            let words: Value = serde_json::from_str(text).expect("a dictionary");
            let silent: Vec<&String> = keys
                .iter()
                .filter(|key| {
                    let place = format!("/{}", key.replace('.', "/"));
                    !words.pointer(&place).is_some_and(Value::is_string)
                })
                .collect();
            assert!(silent.is_empty(), "{silent:?}");
            for function in TITLED {
                let place = format!("/{}", title_key(function).replace('.', "/"));
                let told = words.pointer(&place).and_then(Value::as_str);
                assert!(told.is_some_and(|told| told.contains("{name}")), "{place}");
            }
        }
    }
}
