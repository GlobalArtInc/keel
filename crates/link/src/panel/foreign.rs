use serde_json::{Map, Value};

use crate::message::{TEXT_LIMIT, tidy};

const NAME: usize = 128;
const ENTRIES: usize = 512;
const OPERATIONS: &str = "ops";

pub(super) fn is_plain(text: &str) -> bool {
    is_within(text, TEXT_LIMIT)
}

pub(super) fn facts(agent: Value) -> Option<Value> {
    let Value::Object(mut agent) = agent else {
        return None;
    };
    let operations = agent.remove(OPERATIONS);
    let mut agent = fields(agent);
    if let Some(Value::Array(mut operations)) = operations {
        operations.retain(|name| name.as_str().is_some_and(|name| is_within(name, NAME)));
        operations.truncate(ENTRIES);
        agent.insert(OPERATIONS.to_owned(), Value::Array(operations));
    }
    Some(Value::Object(agent))
}

fn fields(object: Map<String, Value>) -> Map<String, Value> {
    object
        .into_iter()
        .filter(|(name, _)| is_within(name, NAME))
        .take(ENTRIES)
        .map(|(name, value)| (name, trimmed(value)))
        .collect()
}

fn trimmed(value: Value) -> Value {
    match value {
        Value::String(text) => Value::String(tidy(&text)),
        Value::Array(entries) => entries.into_iter().take(ENTRIES).map(trimmed).collect(),
        Value::Object(object) => Value::Object(fields(object)),
        value => value,
    }
}

fn is_within(text: &str, length: usize) -> bool {
    text.chars().count() <= length && !text.chars().any(char::is_control)
}
