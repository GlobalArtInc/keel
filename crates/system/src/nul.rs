#[cfg(any(feature = "audit", feature = "peers", feature = "tasks"))]
use keel_sdk::serde_json::Value;

const NUL: char = '\0';
const REPLACEMENT: &str = "\u{fffd}";

pub(crate) fn text(text: impl Into<String>) -> String {
    let text = text.into();
    if text.contains(NUL) {
        text.replace(NUL, REPLACEMENT)
    } else {
        text
    }
}

#[cfg(any(feature = "audit", feature = "peers", feature = "tasks"))]
pub(crate) fn json(value: Value) -> Value {
    match value {
        Value::String(found) => Value::String(text(found)),
        Value::Array(items) => Value::Array(items.into_iter().map(json).collect()),
        Value::Object(object) => Value::Object(
            object
                .into_iter()
                .map(|(name, nested)| (text(name), json(nested)))
                .collect(),
        ),
        other => other,
    }
}
