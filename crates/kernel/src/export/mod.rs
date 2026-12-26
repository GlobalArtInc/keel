mod csv;
mod function;
mod json;

use std::collections::BTreeSet;

use keel_sdk::KeelError;
use keel_types::{Column, Descriptor, ErrorCode, ExportFormat};
use serde_json::{Map, Value};

use crate::loader::i18n::find;
use crate::loader::keys::{SHARED_PREFIX, entity_prefix};
use crate::texts::{self, placeholders};

pub use csv::Csv;
pub use function::{CLASS, EXPORT_TASK_ROWS, FUNCTION, function};

pub const COLUMNS_KEY: &str = "keel.error.export_columns";
const BAND_KEY: &str = "keel.error.export_band";
pub const CSV_TYPE: &str = "text/csv; charset=utf-8";
pub const JSON_TYPE: &str = "application/json";

const SHARED_DEPTHS: [usize; 2] = [2, 1];
const REASON: &str = ": ";
const CUTS: [&str; 2] = [REASON, " ("];
const FIELD: &str = "at ";
const WORDS_KEPT: usize = 2;

fn extension(format: ExportFormat) -> &'static str {
    match format {
        ExportFormat::Csv => "csv",
        ExportFormat::Json => "json",
    }
}

fn content_type(format: ExportFormat) -> &'static str {
    match format {
        ExportFormat::Csv => CSV_TYPE,
        ExportFormat::Json => JSON_TYPE,
    }
}

fn list_columns(descriptor: &Descriptor) -> &[Column] {
    descriptor
        .ui
        .as_ref()
        .map_or(&[], |ui| ui.columns.as_slice())
}

fn columns_of(
    function: &str,
    columns: &[Column],
    requested: Option<&[String]>,
) -> Result<Vec<String>, KeelError> {
    let visible: Vec<String> = columns.iter().map(|column| column.key.clone()).collect();
    let Some(requested) = requested else {
        return Ok(visible);
    };
    let mut columns = Vec::with_capacity(requested.len());
    for key in requested {
        if !visible.contains(key) {
            return Err(KeelError::validation(COLUMNS_KEY)
                .field("columns")
                .param("column", key.as_str())
                .param("function", function));
        }
        if !columns.contains(key) {
            columns.push(key.clone());
        }
    }
    Ok(columns)
}

fn labels(messages: &Map<String, Value>, function: &str, keys: &[String]) -> Vec<String> {
    keys.iter()
        .map(|key| column_label(messages, function, key))
        .collect()
}

fn message_columns(columns: &[Column]) -> BTreeSet<String> {
    columns
        .iter()
        .filter(|column| column.message)
        .map(|column| column.key.clone())
        .collect()
}

fn worded(messages: &Map<String, Value>, value: &str) -> Option<String> {
    if let Some(template) = template_of(messages, value).or_else(|| title_of(messages, value)) {
        return filled(template, &Map::new(), None);
    }
    let (head, rest) = value.split_once(REASON)?;
    if ErrorCode::ALL.iter().any(|code| code.as_str() == head) {
        let (key, params) = error_parts(rest)?;
        return filled(template_of(messages, key)?, &params, None);
    }
    let reason = Some(rest).filter(|reason| !reason.is_empty());
    filled(template_of(messages, head)?, &Map::new(), reason)
}

fn is_key(value: &str) -> bool {
    value.contains('.')
        && !value.contains(char::is_whitespace)
        && value.split('.').all(|segment| !segment.is_empty())
}

fn template_of<'a>(messages: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    is_key(key).then(|| known(messages, key)).flatten()
}

fn title_of<'a>(messages: &'a Map<String, Value>, name: &str) -> Option<&'a str> {
    is_key(name)
        .then(|| text_of(messages, &format!("{name}.title")))
        .flatten()
}

fn error_parts(rest: &str) -> Option<(&str, Map<String, Value>)> {
    let (key, tail) = rest.split_once(' ').unwrap_or((rest, ""));
    let json = match tail.strip_prefix(FIELD) {
        Some(after) => {
            let (field, json) = after.split_once(' ').unwrap_or((after, ""));
            if field.is_empty() {
                return None;
            }
            json
        }
        None => tail,
    };
    let params = match json {
        "" => Map::new(),
        object if object.starts_with('{') => serde_json::from_str(object).ok()?,
        _ => return None,
    };
    Some((key, params))
}

fn filled(template: &str, params: &Map<String, Value>, reason: Option<&str>) -> Option<String> {
    let places: Vec<(usize, &str)> = placeholders(template).collect();
    if let (Some(reason), [(open, name)]) = (reason, places.as_slice()) {
        let tail = &template[open + name.len() + 2..];
        return Some(format!("{}{reason}{tail}", &template[..*open]));
    }
    let text = match places.iter().find(|(_, name)| !params.contains_key(*name)) {
        None => texts::format(template, params),
        Some((open, _)) => {
            let before = &template[..*open];
            let cut = CUTS.iter().filter_map(|mark| before.rfind(mark)).max()?;
            let head = texts::format(&before[..cut], params);
            if head.split_whitespace().count() < WORDS_KEPT {
                return None;
            }
            head
        }
    };
    Some(match reason {
        Some(reason) => format!("{text}{REASON}{reason}"),
        None => text,
    })
}

fn column_label(messages: &Map<String, Value>, function: &str, key: &str) -> String {
    let own = format!("{}.column.{key}", entity_prefix(function));
    known(messages, &own).map(str::to_owned).unwrap_or(own)
}

fn known<'a>(messages: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    text_of(messages, key).or_else(|| {
        shared_keys(key)
            .iter()
            .find_map(|shared| text_of(messages, shared))
    })
}

pub(crate) fn shared_keys(key: &str) -> Vec<String> {
    let segments: Vec<&str> = key.split('.').collect();
    SHARED_DEPTHS
        .iter()
        .filter(|depth| segments.len() > **depth)
        .map(|depth| format!("{SHARED_PREFIX}.{}", segments[*depth..].join(".")))
        .filter(|shared| shared != key)
        .collect()
}

fn text_of<'a>(messages: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    find(messages, key).and_then(Value::as_str)
}

#[cfg(test)]
mod tests {
    use keel_types::descriptor::MemberAccess;
    use keel_types::{
        Access, Column, ColumnType, DESCRIPTOR_VERSION, Idempotency, Kind, Level, Mode, ScreenUi,
    };
    use schemars::json_schema;
    use serde_json::json;

    use super::*;

    fn descriptor(columns: &[(&str, Option<Level>)]) -> Descriptor {
        Descriptor {
            keel: DESCRIPTOR_VERSION,
            name: "note.list".into(),
            module: "note".into(),
            kind: Kind::List,
            mode: Mode::Read,
            access: Access {
                level: Level::User,
                permission: None,
            },
            key: None,
            idempotency: Idempotency::Optional,
            params: json_schema!({}),
            result: json_schema!({}),
            ui: Some(ScreenUi {
                title: "note.list.title".into(),
                columns: columns
                    .iter()
                    .map(|(key, level)| Column {
                        key: (*key).to_owned(),
                        kind: ColumnType::Text,
                        to: None,
                        sortable: false,
                        primary: false,
                        total: None,
                        map: None,
                        filter: None,
                        edit: None,
                        access: level.map(|level| MemberAccess {
                            level: Some(level),
                            permission: None,
                        }),
                        hues: None,
                        links: Vec::new(),
                        relative: false,
                        message: false,
                        icon_from: None,
                        empty_text: None,
                        component: None,
                        beside: false,
                        text_from: None,
                        nested_from: None,
                        pinned: None,
                    })
                    .collect(),
                ..ScreenUi::default()
            }),
        }
    }

    #[test]
    fn the_columns_default_to_the_projected_list_and_a_named_subset_must_be_part_of_it() {
        let descriptor = descriptor(&[("title", None), ("accountId", Some(Level::Reseller))]);
        let columns = list_columns(&descriptor);
        assert_eq!(
            columns_of("note.list", columns, None).unwrap(),
            ["title", "accountId"]
        );
        let picked = vec![
            "accountId".to_owned(),
            "title".to_owned(),
            "title".to_owned(),
        ];
        assert_eq!(
            columns_of("note.list", columns, Some(&picked)).unwrap(),
            ["accountId", "title"]
        );
        let unknown = vec!["body".to_owned()];
        let error = columns_of("note.list", columns, Some(&unknown)).unwrap_err();
        assert_eq!(error.key(), COLUMNS_KEY);
        assert_eq!(error.field_path(), Some("columns"));
        assert_eq!(error.params()["column"], json!("body"));
        assert_eq!(error.params()["function"], json!("note.list"));
        assert_eq!(error.status(), 422);
        let bare = Descriptor {
            ui: None,
            ..descriptor
        };
        assert!(list_columns(&bare).is_empty());
        assert!(
            columns_of("note.list", list_columns(&bare), None)
                .unwrap()
                .is_empty()
        );
        assert!(columns_of("note.list", list_columns(&bare), Some(&unknown)).is_err());
    }

    #[test]
    fn a_message_is_worded_as_the_shared_cases_say() {
        let table: Value = serde_json::from_str(include_str!("message-cases.json")).unwrap();
        let messages = table["messages"].as_object().unwrap();
        let cases = table["cases"].as_array().unwrap();
        assert!(!cases.is_empty());
        for case in cases {
            let value = case["value"].as_str().unwrap();
            let shown = worded(messages, value).unwrap_or_else(|| value.to_owned());
            assert_eq!(shown, case["shown"].as_str().unwrap(), "{value}");
        }
    }

    #[test]
    fn a_column_key_falls_back_to_the_shared_keys_as_the_shell_does() {
        assert_eq!(
            shared_keys("note.column.title"),
            ["keel.title", "keel.column.title"]
        );
        assert_eq!(
            shared_keys("dns.zone.column.name"),
            ["keel.column.name", "keel.zone.column.name"]
        );
        assert_eq!(shared_keys("keel.column.id"), ["keel.id"]);
        assert!(shared_keys("bare").is_empty());
        let messages = json!({
            "keel": { "name": "Name", "column": { "name": "Full name", "qty": "Quantity" } },
            "note": { "column": { "title": "Title" } }
        });
        let messages = messages.as_object().unwrap();
        assert_eq!(column_label(messages, "note.list", "title"), "Title");
        assert_eq!(column_label(messages, "note.list", "name"), "Name");
        assert_eq!(column_label(messages, "note.list", "qty"), "Quantity");
        assert_eq!(
            column_label(messages, "note.list", "body"),
            "note.column.body"
        );
        assert_eq!(extension(ExportFormat::Csv), "csv");
        assert_eq!(extension(ExportFormat::Json), "json");
        assert_eq!(content_type(ExportFormat::Csv), CSV_TYPE);
        assert_eq!(content_type(ExportFormat::Json), JSON_TYPE);
    }
}
