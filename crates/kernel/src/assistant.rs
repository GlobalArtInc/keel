use keel_sdk::FunctionDef;
use keel_sdk::runtime::LIST_QUERY_REF;
use keel_types::{AssistantRight, AssistantScope, Descriptor, Kind, ListQuery, Mode, X_KEEL};
use schemars::schema_for;
use serde_json::{Map, Value};

const NEVER: [&str; 11] = [
    "auth.",
    "peer.",
    "plugin.",
    "update.",
    "cluster.",
    "settings.",
    "webhook.",
    "cron.",
    "import.",
    "keel.setup.",
    "keel.restart",
];
pub(crate) const MAX_DEPTH: usize = 32;
pub(crate) const ONCE: &str = "once";
pub(crate) const SECRET: &str = "secret";
pub(crate) const UNFOLLOWED: [&str; 2] = ["$dynamicRef", "$recursiveRef"];
const NAMED: [&str; 5] = [
    "$defs",
    "definitions",
    "dependentSchemas",
    "patternProperties",
    "properties",
];
const NESTED: [&str; 16] = [
    "additionalItems",
    "additionalProperties",
    "allOf",
    "anyOf",
    "contains",
    "contentSchema",
    "else",
    "if",
    "items",
    "not",
    "oneOf",
    "prefixItems",
    "propertyNames",
    "then",
    "unevaluatedItems",
    "unevaluatedProperties",
];

pub(crate) fn never(name: &str) -> bool {
    NEVER.iter().any(|prefix| name.starts_with(prefix))
}

pub(crate) fn admits(
    name: &str,
    mode: Mode,
    right: Option<AssistantRight>,
    token: &AssistantScope,
) -> bool {
    !never(name) && right.is_some_and(|right| token.holds(right) && right.mode() == mode)
}

pub(crate) fn admits_step(name: &str, mode: Mode, token: &AssistantScope) -> bool {
    !never(name) && (mode == Mode::Read || token.change || token.remove)
}

pub(crate) fn step_faults(def: &FunctionDef) -> Vec<&'static str> {
    if !def.is_assistant_step() {
        return Vec::new();
    }
    [
        (never(def.name()), "it is closed to assistants for good"),
        (!def.is_internal(), "a step is an internal function"),
        (def.is_pipe(), "a step opens no byte stream"),
        (def.assistant().is_some(), "a step has no right of its own"),
    ]
    .into_iter()
    .filter_map(|(broken, reason)| broken.then_some(reason))
    .collect()
}

pub(crate) fn faults(def: &FunctionDef, descriptor: &Descriptor) -> Vec<&'static str> {
    let Some(right) = def.assistant() else {
        return Vec::new();
    };
    [
        (never(def.name()), "it is closed to assistants for good"),
        (
            right != AssistantRight::Read,
            "only the right to read can be given",
        ),
        (descriptor.mode != Mode::Read, "it is not a read function"),
        (
            !matches!(
                descriptor.kind,
                Kind::List | Kind::Get | Kind::Report | Kind::Options
            ),
            "it is not a list, a get, a report or an options function",
        ),
        (def.is_internal(), "it is internal"),
        (def.is_pipe(), "it opens a byte stream"),
        (
            bears(descriptor.result.as_value(), ONCE),
            "its result may hold a value shown once",
        ),
        (
            bears(descriptor.params.as_value(), SECRET),
            "its parameters may hold a secret",
        ),
    ]
    .into_iter()
    .filter_map(|(broken, reason)| broken.then_some(reason))
    .collect()
}

fn bears(schema: &Value, attr: &str) -> bool {
    found(schema, schema, attr, 0)
}

fn found(schema: &Value, root: &Value, attr: &str, depth: usize) -> bool {
    if depth > MAX_DEPTH {
        return true;
    }
    let schema = match schema {
        Value::Object(schema) => schema,
        Value::Bool(_) => return false,
        _ => return true,
    };
    marked(schema, attr)
        || UNFOLLOWED.iter().any(|name| schema.contains_key(*name))
        || schema
            .get("$ref")
            .is_some_and(|reference| behind(reference, root, attr, depth + 1))
        || NESTED
            .iter()
            .filter_map(|name| schema.get(*name))
            .any(|nested| match nested {
                Value::Array(branches) => branches
                    .iter()
                    .any(|branch| found(branch, root, attr, depth + 1)),
                nested => found(nested, root, attr, depth + 1),
            })
        || NAMED
            .iter()
            .filter_map(|name| schema.get(*name))
            .any(|named| match named {
                Value::Object(named) => named
                    .values()
                    .any(|nested| found(nested, root, attr, depth + 1)),
                _ => true,
            })
}

fn behind(reference: &Value, root: &Value, attr: &str, depth: usize) -> bool {
    let Some(reference) = reference.as_str() else {
        return true;
    };
    if reference == LIST_QUERY_REF {
        let query = schema_for!(ListQuery).to_value();
        return found(&query, &query, attr, depth);
    }
    reference
        .strip_prefix('#')
        .and_then(|pointer| root.pointer(pointer))
        .is_none_or(|target| found(target, root, attr, depth))
}

pub(crate) fn marked(schema: &Map<String, Value>, attr: &str) -> bool {
    match schema.get(X_KEEL) {
        None => false,
        Some(Value::Object(attrs)) => attrs
            .get(attr)
            .is_some_and(|value| *value != Value::Bool(false)),
        Some(_) => true,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn the_modules_that_rule_the_panel_are_closed_by_the_start_of_the_name() {
        for name in [
            "auth.token.list",
            "peer.list",
            "plugin.list",
            "update.status",
            "cluster.node.list",
            "settings.get",
            "webhook.list",
            "cron.list",
            "import.run",
            "keel.setup.get",
            "keel.restart",
            "keel.restart.status",
        ] {
            assert!(never(name), "{name}");
        }
        for name in ["keel.account.list", "authority.list", "dns.cron.list"] {
            assert!(!never(name), "{name}");
        }
    }

    #[test]
    fn a_mark_is_found_in_every_branch_and_what_cannot_be_followed_counts_as_marked() {
        let once = json!({ "type": "string", "x-keel": { "once": true } });
        let plain = json!({ "type": "string" });
        for schema in [
            json!({ "properties": { "a": plain, "b": once } }),
            json!({ "anyOf": [plain, once] }),
            json!({ "oneOf": [plain, { "properties": { "a": once } }] }),
            json!({ "allOf": [plain, once] }),
            json!({ "items": { "properties": { "a": once } } }),
            json!({ "prefixItems": [plain, once] }),
            json!({ "additionalProperties": once }),
            json!({ "patternProperties": { "^a": once } }),
            json!({ "properties": { "a": { "$ref": "#/$defs/Key" } }, "$defs": { "Key": once } }),
            json!({ "$ref": "#/$defs/Gone" }),
            json!({ "$ref": "https://example.com/schema" }),
            json!({ "$ref": 7 }),
            json!({ "$dynamicRef": "#key" }),
            json!({ "$ref": "#/$defs/Node", "$defs": { "Node": {
                "properties": { "left": { "$ref": "#/$defs/Node" }, "right": { "$ref": "#/$defs/Node" } }
            } } }),
        ] {
            assert!(bears(&schema, ONCE), "{schema}");
        }
        for schema in [
            json!(true),
            json!({ "properties": { "once": plain, "a": { "x-keel": { "once": false, "secret": true } } } }),
            json!({ "$ref": "#/$defs/Key", "$defs": { "Key": plain } }),
            json!({ "additionalProperties": false }),
            json!({ "$ref": LIST_QUERY_REF }),
        ] {
            assert!(!bears(&schema, ONCE), "{schema}");
        }
        assert!(!bears(&json!({ "$ref": LIST_QUERY_REF }), SECRET));
    }

    #[test]
    fn a_schema_is_followed_thirty_two_levels_down() {
        let nested = |levels: usize| {
            (0..levels).fold(
                json!({ "type": "string" }),
                |schema, _| json!({ "items": schema }),
            )
        };
        assert!(!bears(&nested(MAX_DEPTH), ONCE));
        assert!(bears(&nested(MAX_DEPTH + 1), ONCE));
    }
}
