use std::collections::BTreeSet;

use keel_types::{ColumnFilter, Control, Descriptor, KeelAttrs, Kind, UiAttrs, X_KEEL, X_UI};
use schemars::Schema;
use serde_json::{Map, Value};

use super::shared_of;

const MAX_DEPTH: usize = 8;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DerivedKey {
    pub member: String,
    pub key: String,
    pub shared: Option<String>,
}

pub fn of(descriptor: &Descriptor) -> Vec<DerivedKey> {
    let Some(ui) = &descriptor.ui else {
        return Vec::new();
    };
    let mut keys = Keys {
        prefix: entity_prefix(&descriptor.name),
        seen: BTreeSet::new(),
        derived: Vec::new(),
    };
    let properties = properties(&descriptor.params);
    let defs = descriptor.params.get("$defs").and_then(Value::as_object);
    for field in fields(descriptor, properties) {
        let schema = properties.and_then(|properties| properties.get(&field));
        let attrs = schema
            .and_then(|schema| schema.get(X_UI))
            .and_then(|value| serde_json::from_value::<UiAttrs>(value.clone()).ok());
        match attrs.as_ref().filter(|attrs| attrs.beside.is_some()) {
            Some(beside) => {
                if let Some(caption) = &beside.caption {
                    keys.explicit(&format!("field {field} {X_UI}.caption"), caption);
                }
            }
            None => keys.push(&format!("field {field}"), &field),
        }
        let Some(schema) = schema else {
            continue;
        };
        for value in enum_values(schema, defs, 0) {
            keys.push(
                &format!("field {field} value {value}"),
                &format!("{field}.{value}"),
            );
        }
        if attrs.as_ref().and_then(|attrs| attrs.control) == Some(Control::List) {
            for column in item_properties(schema, defs) {
                keys.push(
                    &format!("field {field} column {column}"),
                    &format!("column.{column}"),
                );
            }
        }
        push_object(&mut keys, &field, schema, defs, 0);
        if let Some(attrs) = attrs {
            push_words(&mut keys, &field, attrs);
        }
    }
    for page in &ui.pages {
        keys.push(&format!("page {}", page.id), &format!("page.{}", page.id));
        if let Some(note) = &page.note {
            keys.explicit(&format!("page {} note", page.id), &note.text);
            if let Some(label) = &note.download_label {
                keys.explicit(&format!("page {} note download", page.id), label);
            }
        }
    }
    for action in &ui.actions {
        let member = format!("action {}", action.id);
        match &action.label {
            Some(label) => keys.explicit(&member, label),
            None => keys.push(&member, &format!("action.{}", action.id)),
        }
    }
    let band_columns = ui.bands.iter().flat_map(|band| &band.columns);
    for column in ui.columns.iter().chain(band_columns) {
        keys.push(
            &format!("column {}", column.key),
            &format!("column.{}", column.key),
        );
        let mut values: Vec<&str> = Vec::new();
        if let Some(ColumnFilter::Options { options, .. }) = &column.filter {
            values.extend(options.iter().map(String::as_str));
        }
        if let Some(map) = &column.map {
            values.extend(map.keys().map(String::as_str));
        }
        for value in values {
            keys.push(
                &format!("column {} value {value}", column.key),
                &format!("{}.{value}", column.key),
            );
        }
        if let Some(word) = &column.empty_text {
            keys.explicit(&format!("column {} empty_text", column.key), word);
        }
        if let Some(words) = &column.pinned {
            keys.explicit(&format!("column {} pinned", column.key), words);
        }
    }
    if descriptor.kind == Kind::Form {
        let result = &descriptor.result;
        let defs = result.get("$defs").and_then(Value::as_object);
        let mut once = Vec::new();
        once_paths(result.as_value(), defs, "", 0, &mut once);
        for path in once {
            keys.push(&format!("result {path}"), &path);
        }
    }
    keys.derived
}

fn push_words(keys: &mut Keys, field: &str, attrs: UiAttrs) {
    if let Some(placeholder) = attrs.placeholder {
        keys.explicit(&format!("field {field} {X_UI}.placeholder"), &placeholder);
    }
    if let Some(help) = attrs.help {
        keys.explicit(&format!("field {field} {X_UI}.help"), &help);
    }
}

fn push_object(
    keys: &mut Keys,
    field: &str,
    schema: &Value,
    defs: Option<&Map<String, Value>>,
    depth: usize,
) {
    let secret = schema
        .get(X_KEEL)
        .and_then(|value| serde_json::from_value::<KeelAttrs>(value.clone()).ok())
        .is_some_and(|attrs| attrs.secret);
    let asked = schema
        .get(X_UI)
        .and_then(|value| serde_json::from_value::<UiAttrs>(value.clone()).ok())
        .is_some_and(|attrs| attrs.control.is_some());
    if secret || asked {
        return;
    }
    let Some(properties) = object_properties(schema, defs, depth) else {
        return;
    };
    for (name, property) in properties {
        let nested = format!("{field}.{name}");
        keys.push(&format!("field {nested}"), &nested);
        for value in enum_values(property, defs, depth + 1) {
            keys.push(
                &format!("field {nested} value {value}"),
                &format!("{nested}.{value}"),
            );
        }
        push_object(keys, &nested, property, defs, depth + 1);
        if let Some(attrs) = property
            .get(X_UI)
            .and_then(|value| serde_json::from_value::<UiAttrs>(value.clone()).ok())
        {
            push_words(keys, &nested, attrs);
        }
    }
}

fn object_properties<'a>(
    schema: &'a Value,
    defs: Option<&'a Map<String, Value>>,
    depth: usize,
) -> Option<&'a Map<String, Value>> {
    if depth > MAX_DEPTH {
        return None;
    }
    if let Some(properties) = schema.get("properties").and_then(Value::as_object) {
        return Some(properties);
    }
    if let Some(reference) = schema.get("$ref").and_then(Value::as_str) {
        let target = defs?.get(reference.strip_prefix("#/$defs/")?)?;
        return object_properties(target, defs, depth + 1);
    }
    let branches = schema
        .get("anyOf")
        .or_else(|| schema.get("oneOf"))?
        .as_array()?;
    let mut live = branches
        .iter()
        .filter(|branch| branch.get("type").and_then(Value::as_str) != Some("null"));
    match (live.next(), live.next()) {
        (Some(only), None) => object_properties(only, defs, depth + 1),
        _ => None,
    }
}

struct Keys {
    prefix: String,
    seen: BTreeSet<String>,
    derived: Vec<DerivedKey>,
}

impl Keys {
    fn push(&mut self, member: &str, tail: &str) {
        let key = format!("{}.{tail}", self.prefix);
        if !self.seen.insert(key.clone()) {
            return;
        }
        let shared = shared_of(&key, tail);
        self.derived.push(DerivedKey {
            member: member.to_owned(),
            key,
            shared,
        });
    }

    fn explicit(&mut self, member: &str, key: &str) {
        if !self.seen.insert(key.to_owned()) {
            return;
        }
        self.derived.push(DerivedKey {
            member: member.to_owned(),
            key: key.to_owned(),
            shared: None,
        });
    }
}

fn entity_prefix(function: &str) -> String {
    function
        .rsplit_once('.')
        .map_or(function, |(prefix, _)| prefix)
        .to_owned()
}

fn properties(schema: &Schema) -> Option<&Map<String, Value>> {
    schema.get("properties").and_then(Value::as_object)
}

fn fields(descriptor: &Descriptor, properties: Option<&Map<String, Value>>) -> Vec<String> {
    let paged: Vec<String> = descriptor
        .ui
        .as_ref()
        .map(|ui| {
            ui.pages
                .iter()
                .flat_map(|page| page.fields.iter().cloned())
                .collect()
        })
        .unwrap_or_default();
    let from_pages = !paged.is_empty();
    let candidates = if from_pages {
        paged
    } else {
        properties
            .map(|properties| properties.keys().cloned().collect())
            .unwrap_or_default()
    };
    let mut fields = Vec::new();
    for field in candidates {
        if !from_pages && descriptor.key.as_deref() == Some(field.as_str()) {
            continue;
        }
        if !fields.contains(&field) {
            fields.push(field);
        }
    }
    fields
}

fn once_paths(
    schema: &Value,
    defs: Option<&Map<String, Value>>,
    path: &str,
    depth: usize,
    found: &mut Vec<String>,
) {
    if depth > MAX_DEPTH {
        return;
    }
    let Some(properties) = resolved(schema, defs, depth)
        .and_then(|schema| schema.get("properties"))
        .and_then(Value::as_object)
    else {
        return;
    };
    for (name, property) in properties {
        let nested = if path.is_empty() {
            name.clone()
        } else {
            format!("{path}.{name}")
        };
        let once = property
            .get(X_KEEL)
            .or_else(|| resolved(property, defs, depth + 1)?.get(X_KEEL))
            .and_then(|value| serde_json::from_value::<KeelAttrs>(value.clone()).ok())
            .is_some_and(|attrs| attrs.once);
        if once {
            if !found.contains(&nested) {
                found.push(nested);
            }
        } else {
            once_paths(property, defs, &nested, depth + 1, found);
        }
    }
}

fn resolved<'a>(
    schema: &'a Value,
    defs: Option<&'a Map<String, Value>>,
    depth: usize,
) -> Option<&'a Value> {
    let object = schema.as_object()?;
    if depth > MAX_DEPTH {
        return None;
    }
    match object.get("$ref").and_then(Value::as_str) {
        Some(reference) => {
            let target = defs?.get(reference.strip_prefix("#/$defs/")?)?;
            resolved(target, defs, depth + 1)
        }
        None => Some(schema),
    }
}

fn item_properties<'a>(
    schema: &'a Value,
    defs: Option<&'a Map<String, Value>>,
) -> impl Iterator<Item = &'a String> {
    resolved(schema, defs, 0)
        .and_then(|schema| resolved(schema.get("items")?, defs, 1))
        .and_then(|items| items.get("properties"))
        .and_then(Value::as_object)
        .into_iter()
        .flat_map(Map::keys)
}

fn enum_values(schema: &Value, defs: Option<&Map<String, Value>>, depth: usize) -> Vec<String> {
    let mut values = Vec::new();
    if depth > MAX_DEPTH {
        return values;
    }
    let Some(object) = schema.as_object() else {
        return values;
    };
    if let Some(Value::Array(listed)) = object.get("enum") {
        values.extend(listed.iter().filter_map(Value::as_str).map(str::to_owned));
    }
    if let Some(reference) = object.get("$ref").and_then(Value::as_str)
        && let Some(name) = reference.strip_prefix("#/$defs/")
        && let Some(target) = defs.and_then(|defs| defs.get(name))
    {
        values.extend(enum_values(target, defs, depth + 1));
    }
    for key in ["anyOf", "oneOf"] {
        if let Some(Value::Array(branches)) = object.get(key) {
            for branch in branches {
                values.extend(enum_values(branch, defs, depth + 1));
            }
        }
    }
    if let Some(items) = object.get("items") {
        values.extend(enum_values(items, defs, depth + 1));
    }
    let mut unique = Vec::with_capacity(values.len());
    for value in values {
        if !unique.contains(&value) {
            unique.push(value);
        }
    }
    unique
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;

    use serde_json::json;

    use super::*;

    #[test]
    fn a_form_asks_for_a_label_of_each_one_time_value_of_its_result_nested_and_referenced_ones_too()
    {
        let descriptor: Descriptor = serde_json::from_value(json!({
            "keel": 1,
            "name": "dns.secondary.pair_code",
            "module": "dns",
            "kind": "form",
            "mode": "write",
            "access": { "level": "admin" },
            "params": { "type": "object" },
            "result": {
                "type": "object",
                "properties": {
                    "code": { "type": "string", "x-keel": { "once": true } },
                    "expiresAt": { "type": "string" },
                    "peer": { "$ref": "#/$defs/Peer" },
                    "plain": { "type": "string", "x-keel": { "secret": true } }
                },
                "$defs": {
                    "Peer": {
                        "type": "object",
                        "properties": {
                            "key": { "type": "string", "x-keel": { "once": true } }
                        }
                    }
                }
            },
            "ui": { "title": "dns.secondary.pair_code.title", "pages": [] }
        }))
        .unwrap();
        let derived: Vec<(String, String)> = of(&descriptor)
            .into_iter()
            .map(|derived| (derived.member, derived.key))
            .collect();
        assert_eq!(
            derived,
            [
                ("result code".to_owned(), "dns.secondary.code".to_owned()),
                (
                    "result peer.key".to_owned(),
                    "dns.secondary.peer.key".to_owned()
                ),
            ]
        );
    }

    #[test]
    fn an_object_field_asks_for_a_word_of_each_property_and_of_its_enum_values() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../contracts/dump/admin/functions/notify.channel.set.json");
        let descriptor: Descriptor =
            serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap();
        let derived: Vec<String> = of(&descriptor)
            .into_iter()
            .map(|derived| derived.key)
            .collect();
        for key in [
            "notify.channel.email.host",
            "notify.channel.email.security.tls",
        ] {
            assert!(derived.iter().any(|derived| derived == key), "{key}");
        }
    }

    #[test]
    fn a_field_beside_another_asks_for_its_caption_and_no_label() {
        let box_of = |caption: &str, beside: Option<&str>| {
            let mut ui = json!({ "control": "checkbox", "caption": caption });
            if let Some(beside) = beside {
                ui["beside"] = json!(beside);
            }
            json!({ "type": "boolean", "x-ui": ui })
        };
        let descriptor: Descriptor = serde_json::from_value(json!({
            "keel": 1,
            "name": "cook.recipe.share",
            "module": "cook",
            "kind": "form",
            "mode": "write",
            "access": { "level": "admin" },
            "params": {
                "type": "object",
                "properties": {
                    "read": box_of("cook.right.read", None),
                    "write": box_of("cook.right.write", Some("read"))
                }
            },
            "result": { "type": "object" },
            "ui": { "title": "cook.recipe.share.title" }
        }))
        .unwrap();
        let derived: Vec<String> = of(&descriptor)
            .into_iter()
            .map(|derived| derived.key)
            .collect();
        assert_eq!(derived, ["cook.recipe.read", "cook.right.write"]);
    }

    #[test]
    fn a_column_asks_for_its_word_for_an_empty_value_without_a_shared_fallback() {
        let descriptor: Descriptor = serde_json::from_value(json!({
            "keel": 1,
            "name": "cook.recipe.list",
            "module": "cook",
            "kind": "list",
            "mode": "read",
            "access": { "level": "admin" },
            "params": { "type": "object" },
            "result": { "type": "object" },
            "ui": {
                "title": "cook.recipe.list.title",
                "columns": [{ "key": "cooked", "type": "date", "empty_text": "cook.recipe.never", "pinned": "cook.recipe.whenever" }],
                "bands": [{
                    "id": "totals",
                    "columns": [{ "key": "sold", "type": "date", "empty_text": "cook.recipe.unsold" }]
                }]
            }
        }))
        .unwrap();
        let derived: Vec<(String, Option<String>)> = of(&descriptor)
            .into_iter()
            .map(|derived| (derived.key, derived.shared))
            .collect();
        assert_eq!(
            derived,
            [
                (
                    "cook.recipe.column.cooked".to_owned(),
                    Some("keel.column.cooked".to_owned())
                ),
                ("cook.recipe.never".to_owned(), None),
                ("cook.recipe.whenever".to_owned(), None),
                (
                    "cook.recipe.column.sold".to_owned(),
                    Some("keel.column.sold".to_owned())
                ),
                ("cook.recipe.unsold".to_owned(), None),
            ]
        );
    }

    #[test]
    fn a_list_field_asks_for_a_column_label_of_each_property_of_its_items() {
        let descriptor: Descriptor = serde_json::from_value(json!({
            "keel": 1,
            "name": "cook.recipe.edit",
            "module": "cook",
            "kind": "form",
            "mode": "write",
            "access": { "level": "admin" },
            "params": {
                "type": "object",
                "properties": {
                    "steps": {
                        "type": "array",
                        "items": { "$ref": "#/$defs/Step" },
                        "x-ui": { "control": "list" }
                    }
                },
                "$defs": {
                    "Step": {
                        "type": "object",
                        "properties": { "minutes": { "type": "integer" } }
                    }
                }
            },
            "result": { "type": "object" },
            "ui": { "title": "cook.recipe.edit.title" }
        }))
        .unwrap();
        let derived: Vec<(String, String, Option<String>)> = of(&descriptor)
            .into_iter()
            .map(|derived| (derived.member, derived.key, derived.shared))
            .collect();
        assert_eq!(
            derived,
            [
                (
                    "field steps".to_owned(),
                    "cook.recipe.steps".to_owned(),
                    Some("keel.steps".to_owned())
                ),
                (
                    "field steps column minutes".to_owned(),
                    "cook.recipe.column.minutes".to_owned(),
                    Some("keel.column.minutes".to_owned())
                ),
            ]
        );
    }

    #[test]
    fn a_page_note_asks_for_its_text_and_its_download_label_without_a_shared_fallback() {
        let descriptor: Descriptor = serde_json::from_value(json!({
            "keel": 1,
            "name": "cook.recipe.add",
            "module": "cook",
            "kind": "wizard",
            "mode": "write",
            "access": { "level": "admin" },
            "params": { "type": "object", "properties": { "name": { "type": "string" } } },
            "result": { "type": "object" },
            "ui": {
                "title": "cook.recipe.add.title",
                "pages": [{
                    "id": "file",
                    "fields": ["name"],
                    "note": {
                        "text": "cook.recipe.add.note",
                        "command": "cook --all",
                        "download": "cook.recipe.reader",
                        "download_label": "cook.recipe.add.note_download"
                    }
                }]
            }
        }))
        .unwrap();
        let notes: Vec<(String, String, Option<String>)> = of(&descriptor)
            .into_iter()
            .filter(|derived| derived.member.contains(" note"))
            .map(|derived| (derived.member, derived.key, derived.shared))
            .collect();
        assert_eq!(
            notes,
            [
                (
                    "page file note".to_owned(),
                    "cook.recipe.add.note".to_owned(),
                    None
                ),
                (
                    "page file note download".to_owned(),
                    "cook.recipe.add.note_download".to_owned(),
                    None
                ),
            ]
        );
    }
}
