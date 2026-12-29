use keel_sdk::FunctionDef;
use keel_sdk::runtime::LIST_QUERY_REF;
use keel_types::{
    ActionRole, AssistantRight, AssistantScope, Confirm, Descriptor, Kind, ListQuery, Mode, X_KEEL,
};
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
const DESTROYING: [&str; 15] = [
    "clear",
    "close",
    "delete",
    "destroy",
    "disable",
    "drop",
    "forget",
    "prune",
    "purge",
    "rebuild",
    "remove",
    "reset",
    "restore",
    "revoke",
    "uninstall",
];
pub(crate) const MAX_DEPTH: usize = 32;
pub(crate) const ONCE: &str = "once";
pub(crate) const SECRET: &str = "secret";
pub(crate) const UNFOLLOWED: [&str; 2] = ["$dynamicRef", "$recursiveRef"];
const CHOICES: [&str; 2] = ["anyOf", "oneOf"];
const SHAPES: [&str; 4] = ["$ref", "allOf", "anyOf", "oneOf"];
const BRANCHES: [&str; 6] = ["allOf", "anyOf", "else", "if", "oneOf", "then"];
const LOOSE: [&str; 2] = ["additionalProperties", "unevaluatedProperties"];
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

pub(crate) fn destroyed_by(descriptor: &Descriptor) -> impl Iterator<Item = &str> {
    descriptor
        .ui
        .iter()
        .flat_map(|ui| &ui.actions)
        .filter(|action| {
            action.role == ActionRole::Delete
                || matches!(&action.confirm, Some(Confirm::Detailed(details)) if details.destructive)
        })
        .flat_map(|action| [&action.function, &action.screen])
        .flatten()
        .map(String::as_str)
}

pub(crate) fn faults(
    def: &FunctionDef,
    descriptor: &Descriptor,
    destroyed: bool,
) -> Vec<&'static str> {
    let Some(right) = def.assistant() else {
        return Vec::new();
    };
    let reads = right == AssistantRight::Read;
    let changes = right == AssistantRight::Change;
    [
        (never(def.name()), "it is closed to assistants for good"),
        (
            reads && descriptor.mode != Mode::Read,
            "it is not a read function",
        ),
        (
            !reads && descriptor.mode != Mode::Write,
            "it is not a write function",
        ),
        (
            reads
                && !matches!(
                    descriptor.kind,
                    Kind::List | Kind::Get | Kind::Report | Kind::Options
                ),
            "it is not a list, a get, a report or an options function",
        ),
        (
            !reads && !matches!(descriptor.kind, Kind::Action | Kind::Form),
            "it is not an action or a form",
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
        (
            !reads && lists_beside(descriptor.params.as_value(), def.key()),
            "its parameters may hold a list beside its key",
        ),
        (
            changes && destroyed,
            "an action of the interface deletes or destroys with it, so it takes the right to remove",
        ),
        (
            changes && destroys(def.name()),
            "its name says that it destroys, so it takes the right to remove",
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
    if reference == LIST_QUERY_REF {
        let query = schema_for!(ListQuery).to_value();
        return found(&query, &query, attr, depth);
    }
    target(reference, root).is_none_or(|target| found(target, root, attr, depth))
}

fn target<'a>(reference: &Value, root: &'a Value) -> Option<&'a Value> {
    root.pointer(reference.as_str()?.strip_prefix('#')?)
}

fn destroys(name: &str) -> bool {
    let last = name.rsplit('.').next().unwrap_or(name);
    DESTROYING.contains(&last)
}

fn lists_beside(params: &Value, key: Option<&str>) -> bool {
    beside(params, params, key, false, 0)
}

fn beside(schema: &Value, root: &Value, key: Option<&str>, shaped: bool, depth: usize) -> bool {
    if depth > MAX_DEPTH {
        return true;
    }
    let schema = match schema {
        Value::Object(schema) => schema,
        Value::Bool(open) => return *open,
        _ => return true,
    };
    let shaped = shaped
        || schema.contains_key("properties")
        || schema.get("type").is_some_and(|kind| kind == "object");
    let within = |schema: &Value| beside(schema, root, key, shaped, depth + 1);
    let listed = |schema: &Value| may_list(schema, root, depth + 1);
    (!shaped && !SHAPES.iter().any(|name| schema.contains_key(*name)))
        || UNFOLLOWED.iter().any(|name| schema.contains_key(*name))
        || schema
            .get("$ref")
            .is_some_and(|reference| target(reference, root).is_none_or(within))
        || BRANCHES
            .iter()
            .filter_map(|name| schema.get(*name))
            .any(|branches| match branches {
                Value::Array(branches) => branches.iter().any(within),
                branch => within(branch),
            })
        || schema.get("dependentSchemas").is_some_and(|dependent| {
            dependent
                .as_object()
                .is_none_or(|dependent| dependent.values().any(within))
        })
        || LOOSE
            .iter()
            .filter_map(|name| schema.get(*name))
            .any(listed)
        || schema.get("patternProperties").is_some_and(|named| {
            named
                .as_object()
                .is_none_or(|named| named.values().any(listed))
        })
        || schema.get("properties").is_some_and(|named| {
            named.as_object().is_none_or(|named| {
                named
                    .iter()
                    .any(|(name, member)| Some(name.as_str()) != key && listed(member))
            })
        })
}

pub(crate) fn may_list(schema: &Value, root: &Value, depth: usize) -> bool {
    if depth > MAX_DEPTH {
        return true;
    }
    let schema = match schema {
        Value::Object(schema) => schema,
        Value::Bool(open) => return *open,
        _ => return true,
    };
    let within = |schema: &Value| may_list(schema, root, depth + 1);
    let typed = schema.get("type").is_none_or(|kind| match kind {
        Value::String(kind) => kind == "array",
        Value::Array(kinds) => kinds
            .iter()
            .any(|kind| kind.as_str().is_none_or(|kind| kind == "array")),
        _ => true,
    });
    let valued = schema
        .get("enum")
        .and_then(Value::as_array)
        .is_none_or(|values| values.iter().any(Value::is_array));
    let fixed = schema.get("const").is_none_or(Value::is_array);
    let referred = schema
        .get("$ref")
        .is_none_or(|reference| target(reference, root).is_none_or(within));
    let every = schema
        .get("allOf")
        .and_then(Value::as_array)
        .is_none_or(|branches| branches.iter().all(within));
    let any = CHOICES.iter().all(|name| {
        schema
            .get(*name)
            .and_then(Value::as_array)
            .is_none_or(|branches| branches.iter().any(within))
    });
    typed && valued && fixed && referred && every && any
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

    #[test]
    fn a_list_beside_the_key_is_found_at_the_top_and_what_cannot_be_told_counts_as_one() {
        let ids = json!({ "type": "array", "items": { "type": "string" } });
        let plain = json!({ "type": ["string", "null"] });
        let with =
            |member: Value| json!({ "type": "object", "properties": { "ids": ids, "a": member } });
        for schema in [
            with(ids.clone()),
            with(json!({ "type": ["array", "null"] })),
            with(json!({ "type": ["string", 7] })),
            with(json!({ "anyOf": [ids, { "type": "null" }] })),
            with(json!({ "oneOf": [plain, { "enum": [["x"]] }] })),
            with(json!({ "description": "anything" })),
            with(json!(true)),
            with(json!({ "$ref": "#/$defs/Gone" })),
            json!({ "properties": { "a": { "$ref": "#/$defs/Names" } }, "$defs": { "Names": ids } }),
            json!({ "$ref": "#/$defs/Loop", "$defs": { "Loop": { "$ref": "#/$defs/Loop" } } }),
            json!({ "type": "object", "allOf": [{ "properties": { "a": ids } }] }),
            json!({ "oneOf": [with(plain.clone()), with(ids.clone())] }),
            json!({ "anyOf": [with(plain.clone()), { "title": "Anything" }] }),
            json!({ "type": "object", "additionalProperties": true }),
            json!({ "type": "object", "additionalProperties": ids }),
            json!({ "type": "object", "patternProperties": { "^a": ids } }),
            json!({ "type": "object", "properties": 7 }),
            json!({ "$dynamicRef": "#params" }),
            json!({ "$ref": LIST_QUERY_REF }),
            json!({ "title": "AnyValue" }),
            json!(true),
        ] {
            assert!(lists_beside(&schema, Some("ids")), "{schema}");
        }
        for mut schema in [
            with(plain.clone()),
            with(json!({ "type": "object", "properties": { "deep": ids } })),
            with(json!({ "enum": ["x", "y"] })),
            with(json!({ "const": "x" })),
            with(json!({ "anyOf": [{ "$ref": "#/$defs/Id" }, { "type": "null" }] })),
            json!({ "type": "object" }),
            json!({ "type": "object", "additionalProperties": false }),
            json!({ "type": "object", "properties": {}, "anyOf": [{ "required": ["a"] }] }),
        ] {
            schema["$defs"] = json!({ "Id": { "type": "string" } });
            assert!(!lists_beside(&schema, Some("ids")), "{schema}");
            let named = schema["properties"].get("ids").is_some();
            assert_eq!(lists_beside(&schema, None), named, "{schema}");
        }
    }

    #[test]
    fn a_name_destroys_by_its_last_part_alone() {
        for name in ["dns.record.delete", "dns.zone.restore", "a.b.c.prune"] {
            assert!(destroys(name), "{name}");
        }
        for name in [
            "dns.record.edit",
            "dns.reset.get",
            "containers.container.stop",
        ] {
            assert!(!destroys(name), "{name}");
        }
    }
}
