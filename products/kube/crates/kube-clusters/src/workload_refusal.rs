use keel::prelude::*;
use keel_kube_client::{Error, Field, Outcome};

use crate::access::is_withheld;
use crate::workload_actions::{REASON, STATUS};
use crate::workload_page::{clean, label};
use crate::workload_yaml::{ERROR_CHANGED, TEXT};

pub(crate) const REASONS: &str = "reasons";
pub(crate) const ERROR_REFUSED: &str = "kube.workload.error.yaml_refused";
const ERROR_RIGHT: &str = "kube.workload.error.yaml_right";
pub(crate) const ERROR_UNKNOWN: &str = "kube.workload.error.yaml_unknown";
pub(crate) const ERROR_TYPE: &str = "kube.workload.error.yaml_type";
pub(crate) const REASONS_CAP: usize = 10;
const REASON_CAP: usize = 200;
const CUT_AT: usize = 500;
const WORD: usize = 4;
const HIDDEN: &str = "\u{2026}";
const WITH_VALUE: [&str; 4] = [
    "Invalid value",
    "Unsupported value",
    "Duplicate value",
    "Not found",
];
const OPEN_KEYS: [&str; 8] = [
    "apiVersion",
    "kind",
    "name",
    "namespace",
    "type",
    "protocol",
    "image",
    "uid",
];
const AMOUNT_KEYS: [&str; 3] = ["limits", "requests", "sizeLimit"];
const UNITS: [&str; 15] = [
    "n", "u", "m", "k", "M", "G", "T", "P", "E", "Ki", "Mi", "Gi", "Ti", "Pi", "Ei",
];

pub(crate) fn refused(error: &Error, sent: &Value) -> Option<KeelError> {
    if error.outcome() != Outcome::Refused {
        return None;
    }
    let refusal = match error.cause() {
        Error::Conflict { .. } => Some(KeelError::conflict(ERROR_CHANGED)),
        Error::Forbidden {
            verb,
            resource,
            namespace,
            ..
        } if is_withheld(error) => Some(
            KeelError::forbidden(ERROR_RIGHT)
                .param("verb", *verb)
                .param("resource", resource.as_str())
                .param("namespace", namespace.as_deref().unwrap_or_default()),
        ),
        Error::Forbidden { text, .. } => Some(denied(text, sent)),
        Error::Invalid { fields, text, .. } => Some(invalid(fields, text, sent)),
        _ => None,
    }?;
    Some(match refusal.key() {
        ERROR_REFUSED => refusal.param(STATUS, json!(error.status())),
        _ => refusal,
    })
}

fn invalid(fields: &[Field], text: &str, sent: &Value) -> KeelError {
    if !fields.is_empty() {
        let reasons = fields
            .iter()
            .take(REASONS_CAP)
            .map(|field| {
                let text = without_value(&hushed(&field.text, sent, CUT_AT));
                (label(&field.path), short(&text))
            })
            .collect();
        return told(reasons);
    }
    let unknown = unknown_fields(text);
    if !unknown.is_empty() {
        return KeelError::validation(ERROR_UNKNOWN)
            .field(TEXT)
            .param("path", unknown.join(", "));
    }
    if let Some((path, kind)) = mistyped(text) {
        return KeelError::validation(ERROR_TYPE)
            .field(TEXT)
            .param("path", label(path))
            .param("type", label(kind));
    }
    denied(text, sent)
}

pub(crate) fn denied(text: &str, sent: &Value) -> KeelError {
    let text = hushed(text, sent, CUT_AT);
    let text = match text.split_once(" denied the request") {
        Some((rule, reason)) => format!("{rule} denied the request{}", unquoted(reason)),
        None => unquoted(&text),
    };
    told(vec![(String::new(), short(&text))])
}

fn told(reasons: Vec<(String, String)>) -> KeelError {
    let lines: Vec<String> = reasons
        .iter()
        .map(|(path, text)| match path.is_empty() {
            true => text.clone(),
            false => format!("{path}: {text}"),
        })
        .collect();
    let rows: Vec<Value> = reasons
        .iter()
        .map(|(path, text)| json!({ "path": path, "text": text }))
        .collect();
    KeelError::validation(ERROR_REFUSED)
        .param(REASON, lines.join("; "))
        .param(REASONS, rows)
}

fn short(text: &str) -> String {
    clean(text).chars().take(REASON_CAP).collect()
}

fn unknown_fields(text: &str) -> Vec<String> {
    text.split("unknown field \"")
        .skip(1)
        .filter_map(|rest| rest.split_once('"'))
        .map(|(path, _)| label(path))
        .take(REASONS_CAP)
        .collect()
}

fn mistyped(text: &str) -> Option<(&str, &str)> {
    let (_, rest) = text.split_once("Go struct field ")?;
    let (field, kind) = rest.split_once(" of type ")?;
    let (_, path) = field.split_once('.')?;
    let kind = kind.split_whitespace().next()?;
    Some((path, kind))
}

fn without_value(text: &str) -> String {
    for head in WITH_VALUE {
        if let Some(rest) = text
            .strip_prefix(head)
            .and_then(|rest| rest.strip_prefix(':'))
        {
            return match after_value(rest) {
                Some(detail) => format!("{head}: {detail}"),
                None => head.to_owned(),
            };
        }
    }
    unquoted(text)
}

fn after_value(text: &str) -> Option<&str> {
    let mut quote = None;
    let mut escaped = false;
    let mut depth = 0_i32;
    for (place, sign) in text.char_indices() {
        match (quote, sign) {
            (Some(_), _) if escaped => escaped = false,
            (Some('"'), '\\') => escaped = true,
            (Some(open), _) if open == sign => quote = None,
            (Some(_), _) => {}
            (None, '"' | '`') => quote = Some(sign),
            (None, '{' | '[' | '(') => depth += 1,
            (None, '}' | ']' | ')') => depth -= 1,
            (None, ':') if depth <= 0 => {
                if let Some(detail) = text[place + 1..].strip_prefix(' ') {
                    return Some(detail);
                }
            }
            (None, _) => {}
        }
    }
    None
}

fn unquoted(text: &str) -> String {
    let mut shown = String::new();
    let mut quoted = false;
    let mut escaped = false;
    for sign in text.chars() {
        if escaped {
            escaped = false;
        } else if quoted && sign == '\\' {
            escaped = true;
        } else if sign == '"' {
            quoted = !quoted;
            if quoted {
                shown.push_str(HIDDEN);
            }
        } else if !quoted {
            shown.push(sign);
        }
    }
    shown
}

pub(crate) fn hushed(text: &str, sent: &Value, cut_at: usize) -> String {
    let mut values = Vec::new();
    collect(sent, false, &mut values);
    let escaped: Vec<String> = values
        .iter()
        .filter(|value| value.contains(['"', '\\']))
        .map(|value| value.replace('\\', "\\\\").replace('"', "\\\""))
        .collect();
    values.extend(escaped.iter().map(String::as_str));
    values.sort_by_key(|value| std::cmp::Reverse(value.len()));
    values.dedup();
    let mut text = text.to_owned();
    if text.chars().count() >= cut_at {
        let start = values
            .iter()
            .filter_map(|value| begun(&text, value))
            .min()
            .unwrap_or(text.len());
        text.truncate(start);
    }
    for value in values {
        if text.contains(value) {
            text = text.replace(value, HIDDEN);
        }
    }
    text
}

fn begun(text: &str, value: &str) -> Option<usize> {
    let mut ends: Vec<usize> = value
        .char_indices()
        .map(|(place, _)| place)
        .skip(WORD)
        .take_while(|end| *end <= text.len())
        .collect();
    ends.reverse();
    ends.into_iter()
        .find(|end| text.ends_with(&value[..*end]))
        .map(|end| text.len() - end)
}

fn collect<'v>(value: &'v Value, amounts: bool, values: &mut Vec<&'v str>) {
    match value {
        Value::String(text) => values.extend(
            text.split(|sign: char| sign.is_control())
                .map(str::trim)
                .filter(|part| part.chars().count() >= WORD && !is_amount(part, amounts)),
        ),
        Value::Array(list) => list
            .iter()
            .for_each(|value| collect(value, amounts, values)),
        Value::Object(fields) => fields
            .iter()
            .filter(|(key, value)| !(value.is_string() && is_open(key)))
            .for_each(|(key, value)| {
                let amounts = amounts || AMOUNT_KEYS.contains(&key.as_str());
                collect(value, amounts, values);
            }),
        _ => {}
    }
}

fn is_amount(text: &str, bare: bool) -> bool {
    let number = text.trim_end_matches(|sign: char| sign.is_ascii_alphabetic());
    let unit = &text[number.len()..];
    let counted = number.starts_with(|sign: char| sign.is_ascii_digit())
        && number
            .chars()
            .all(|sign| sign.is_ascii_digit() || sign == '.');
    counted && (UNITS.contains(&unit) || (bare && unit.is_empty()))
}

fn is_open(key: &str) -> bool {
    OPEN_KEYS.contains(&key) || key.ends_with("Policy")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reason_of_the_cluster_comes_without_the_value_it_repeats() {
        for (text, expected) in [
            (
                r#"Invalid value: "pass: \"word": must be no more than 63 characters"#,
                "Invalid value: must be no more than 63 characters",
            ),
            (
                r#"Invalid value: core.EnvVar{Name:"A", Value:"b: c"}: may not be set"#,
                "Invalid value: may not be set",
            ),
            (
                r#"Unsupported value: "Sometimes": supported values: "Always", "Never""#,
                r#"Unsupported value: supported values: "Always", "Never""#,
            ),
            (r#"Duplicate value: "words""#, "Duplicate value"),
            (r#"Invalid value: "cut in the mid"#, "Invalid value"),
            (
                r#"Forbidden: the words "a: b" may not be here"#,
                "Forbidden: the words \u{2026} may not be here",
            ),
        ] {
            assert_eq!(without_value(text), expected);
        }
    }

    #[test]
    fn the_words_of_the_person_are_hidden_wherever_the_cluster_repeats_them() {
        let sent = json!({ "spec": {
            "name": "checkout",
            "env": [{ "name": "PASSWORD", "value": "one two\nthree" }, { "name": "B", "value": "one two" }],
        } });
        assert_eq!(
            hushed("checkout PASSWORD one two three", &sent, CUT_AT),
            "checkout PASSWORD \u{2026} \u{2026}"
        );
        let cut = format!("{}one tw", "x".repeat(CUT_AT));
        assert_eq!(hushed(&cut, &sent, CUT_AT), "x".repeat(CUT_AT));
        let quoted = json!({ "spec": { "value": "a\"b\\c" } });
        assert_eq!(
            hushed(r#"set "a\"b\\c""#, &quoted, CUT_AT),
            "set \"\u{2026}\""
        );
        let error = denied(
            r#"admission webhook "rules.example.com" denied the request: the value "a\"b" is bad"#,
            &sent,
        );
        assert_eq!(
            error.params()["reason"],
            json!(
                "admission webhook \"rules.example.com\" denied the request: the value \u{2026} is bad"
            )
        );
    }

    #[test]
    fn a_refused_amount_stays_readable_and_a_value_of_the_environment_does_not() {
        let sent = json!({ "spec": {
            "env": [{ "name": "PIN", "value": "48151623" }, { "name": "WORD", "value": "one two" }],
            "resources": { "limits": { "memory": "512Mi", "cpu": "1500m", "pods": "134217728" } },
        } });
        let error = denied(
            "exceeded quota: small, requested: memory=512Mi,cpu=1500m,pods=134217728, used: memory=2Gi, 48151623, one two",
            &sent,
        );
        assert_eq!(
            error.params()["reason"],
            json!(
                "exceeded quota: small, requested: memory=512Mi,cpu=1500m,pods=134217728, used: memory=2Gi, \u{2026}, \u{2026}"
            )
        );
    }

    #[test]
    fn a_field_the_cluster_does_not_know_or_read_is_named() {
        let text =
            r#"strict decoding error: unknown field "spec.replicaz", unknown field "spec.b""#;
        assert_eq!(unknown_fields(text), ["spec.replicaz", "spec.b"]);
        let text = "json: cannot unmarshal string into Go struct field DeploymentSpec.spec.replicas of type int32";
        assert_eq!(mistyped(text), Some(("spec.replicas", "int32")));
    }
}
