use std::collections::BTreeMap;
use std::sync::{Arc, OnceLock};

use keel_sdk::system::Texts;
use serde_json::{Map, Value};

use crate::export::shared_keys;
use crate::loader::REQUIRED_LANGUAGE;
use crate::loader::i18n::find;

pub(crate) type Languages = Arc<BTreeMap<String, Map<String, Value>>>;

const NESTED: [&str; 2] = ["error", "reason"];

#[derive(Default)]
pub(crate) struct Dictionaries {
    languages: OnceLock<Languages>,
}

impl Dictionaries {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn fill(&self, languages: Languages) {
        let _ = self.languages.set(languages);
    }
}

impl Texts for Dictionaries {
    fn text(&self, lang: &str, key: &str, params: &Value) -> Option<String> {
        let languages = self.languages.get()?;
        let lang = lang.trim().to_ascii_lowercase();
        let lookup = Lookup {
            order: [languages.get(&lang), languages.get(REQUIRED_LANGUAGE)],
        };
        let message = lookup.message(key)?;
        let none = Map::new();
        let own = params.as_object().unwrap_or(&none);
        let mut effective = own.clone();
        for name in NESTED {
            if let Some(Value::String(inner)) = own.get(name)
                && let Some(nested) = lookup.message(inner)
            {
                effective.insert(name.to_owned(), Value::String(format(nested, own)));
            }
        }
        Some(format(message, &effective))
    }
}

struct Lookup<'a> {
    order: [Option<&'a Map<String, Value>>; 2],
}

impl Lookup<'_> {
    fn message(&self, key: &str) -> Option<&str> {
        self.own(key)
            .or_else(|| shared_keys(key).iter().find_map(|shared| self.own(shared)))
    }

    fn own(&self, key: &str) -> Option<&str> {
        self.order
            .iter()
            .flatten()
            .find_map(|messages| find(messages, key).and_then(Value::as_str))
    }
}

pub(crate) fn format(message: &str, params: &Map<String, Value>) -> String {
    let mut out = String::with_capacity(message.len());
    let mut rest = message;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        match placeholder(after) {
            Some((name, tail)) => {
                match params.get(name) {
                    Some(value) => out.push_str(&render(value)),
                    None => {
                        out.push('{');
                        out.push_str(name);
                        out.push('}');
                    }
                }
                rest = tail;
            }
            None => {
                out.push('{');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

pub(crate) fn placeholders(message: &str) -> impl Iterator<Item = (usize, &str)> {
    message
        .match_indices('{')
        .filter_map(|(open, _)| placeholder(&message[open + 1..]).map(|(name, _)| (open, name)))
}

fn placeholder(after: &str) -> Option<(&str, &str)> {
    let close = after.find('}')?;
    let name = &after[..close];
    let mut chars = name.chars();
    let valid = chars
        .next()
        .is_some_and(|first| first.is_ascii_alphabetic() || first == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_');
    valid.then(|| (name, &after[close + 1..]))
}

fn render(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Number(number) if number.is_f64() => number
            .as_f64()
            .map_or_else(|| number.to_string(), |float| float.to_string()),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn dictionaries() -> Dictionaries {
        let mut languages = BTreeMap::new();
        for (lang, messages) in [
            (
                "en",
                json!({
                    "dns": { "zone": { "failed": "The zone {name} could not be published: {error}" } },
                    "dns.error.refused": "the server refused {name}",
                    "keel": { "error": { "shared": "Shared {count}" } },
                    "note": { "only_en": "Only English", "both": "Both {count}" }
                }),
            ),
            ("ru", json!({ "note": { "both": "Оба {count}" } })),
        ] {
            let Value::Object(messages) = messages else {
                unreachable!()
            };
            languages.insert(lang.to_owned(), messages);
        }
        let dictionaries = Dictionaries::new();
        dictionaries.fill(Arc::new(languages));
        dictionaries
    }

    #[test]
    fn a_text_is_the_requested_language_then_english_then_nothing() {
        let texts = dictionaries();
        let params = json!({ "count": 2 });
        assert_eq!(
            texts.text("ru", "note.both", &params).as_deref(),
            Some("Оба 2")
        );
        assert_eq!(
            texts.text("ru", "note.only_en", &params).as_deref(),
            Some("Only English")
        );
        assert_eq!(
            texts.text("de", "note.both", &params).as_deref(),
            Some("Both 2")
        );
        assert_eq!(texts.text("en", "note.nothing", &params), None);
        assert_eq!(
            texts.text("en", "note.both", &Value::Null).as_deref(),
            Some("Both {count}")
        );
        assert_eq!(
            texts.text("en", "other.error.shared", &params).as_deref(),
            Some("Shared 2")
        );
    }

    #[test]
    fn a_parameter_that_is_a_key_is_replaced_by_its_text_one_level_deep_only() {
        let texts = dictionaries();
        let params = json!({ "name": "a.org", "error": "dns.error.refused" });
        assert_eq!(
            texts.text("en", "dns.zone.failed", &params).as_deref(),
            Some("The zone a.org could not be published: the server refused a.org")
        );
        let plain = json!({ "name": "a.org", "error": "timeout {name}" });
        assert_eq!(
            texts.text("en", "dns.zone.failed", &plain).as_deref(),
            Some("The zone a.org could not be published: timeout {name}")
        );
        let object = json!({ "name": "<b>", "error": 1.0 });
        assert_eq!(
            texts.text("en", "dns.zone.failed", &object).as_deref(),
            Some("The zone <b> could not be published: 1")
        );
    }
}
