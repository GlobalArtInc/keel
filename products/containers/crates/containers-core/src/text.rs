use keel::prelude::*;
use keel::sdk::system::Texts;

pub(crate) fn say(texts: &dyn Texts, lang: &str, key: &str, params: Value) -> String {
    texts
        .text(lang, key, &params)
        .unwrap_or_else(|| key.to_owned())
}

pub(crate) fn some_names(names: Vec<String>) -> Option<Vec<String>> {
    (!names.is_empty()).then_some(names)
}
