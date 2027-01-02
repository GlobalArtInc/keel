use std::borrow::Cow;

use serde_json::Value;

const SEPARATOR: char = ',';
const RECORD_END: &str = "\r\n";
const FORMULA: [char; 6] = ['=', '+', '-', '@', '\t', '\r'];
const TEXT_MARK: char = '\'';

pub struct Csv;

impl Csv {
    pub fn field(text: &str) -> Cow<'_, str> {
        if text.contains([SEPARATOR, '"', '\n', '\r']) {
            Cow::Owned(format!("\"{}\"", text.replace('"', "\"\"")))
        } else {
            Cow::Borrowed(text)
        }
    }

    pub fn inert(text: &str) -> Cow<'_, str> {
        if text.starts_with(FORMULA) && !is_number(text) {
            Cow::Owned(format!("{TEXT_MARK}{text}"))
        } else {
            Cow::Borrowed(text)
        }
    }

    pub fn cell(value: &Value) -> String {
        match value {
            Value::Null => String::new(),
            Value::String(text) => Self::inert(text).into_owned(),
            Value::Bool(flag) => flag.to_string(),
            Value::Number(number) => number.to_string(),
            Value::Array(_) | Value::Object(_) => value.to_string(),
        }
    }

    pub fn record<'a>(fields: impl IntoIterator<Item = &'a str>) -> String {
        let mut record = String::new();
        for (index, field) in fields.into_iter().enumerate() {
            if index > 0 {
                record.push(SEPARATOR);
            }
            record.push_str(&Self::field(field));
        }
        record.push_str(RECORD_END);
        record
    }

    pub fn row(columns: &[String], row: &Value) -> Vec<String> {
        columns
            .iter()
            .map(|key| row.get(key).map(Self::cell).unwrap_or_default())
            .collect()
    }
}

fn is_number(text: &str) -> bool {
    let unsigned = text.strip_prefix(['+', '-']).unwrap_or(text);
    let (whole, fraction) = unsigned.split_once('.').unwrap_or((unsigned, "0"));
    [whole, fraction]
        .iter()
        .all(|digits| !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit()))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn fields_with_a_separator_a_quote_or_a_line_break_are_quoted_under_rfc_4180() {
        assert_eq!(Csv::field("plain"), "plain");
        assert_eq!(Csv::field(""), "");
        assert_eq!(Csv::field("milk, eggs"), "\"milk, eggs\"");
        assert_eq!(Csv::field("say \"hi\""), "\"say \"\"hi\"\"\"");
        assert_eq!(Csv::field("two\nlines"), "\"two\nlines\"");
        assert_eq!(Csv::field("old\r\nmac"), "\"old\r\nmac\"");
        assert_eq!(
            Csv::record(["id", "title, long", "x"]),
            "id,\"title, long\",x\r\n"
        );
        assert_eq!(Csv::record(Vec::<&str>::new()), "\r\n");
    }

    #[test]
    fn a_text_that_starts_like_a_formula_stays_a_text_and_a_number_stays_a_number() {
        for (text, cell) in [
            ("=SUM(1,1)", "\"'=SUM(1,1)\""),
            ("+cmd", "'+cmd"),
            ("-2+3", "'-2+3"),
            ("@SUM(1)", "'@SUM(1)"),
            ("\t=1", "'\t=1"),
            ("\r=1", "\"'\r=1\""),
            ("1=1", "1=1"),
            ("'=1", "'=1"),
            ("-12.50", "-12.50"),
            ("+79990000000", "+79990000000"),
            ("-1.2.3", "'-1.2.3"),
            ("-1.", "'-1."),
            ("+", "'+"),
        ] {
            assert_eq!(
                Csv::record([Csv::cell(&json!(text)).as_str()]),
                format!("{cell}\r\n")
            );
        }
        assert_eq!(Csv::cell(&json!(-42)), "-42");
        assert_eq!(Csv::cell(&json!(-1.5)), "-1.5");
    }

    #[test]
    fn cells_render_scalars_bare_null_as_empty_and_structures_as_json() {
        assert_eq!(Csv::cell(&json!(null)), "");
        assert_eq!(Csv::cell(&json!("text")), "text");
        assert_eq!(Csv::cell(&json!(42)), "42");
        assert_eq!(Csv::cell(&json!(1.5)), "1.5");
        assert_eq!(Csv::cell(&json!(true)), "true");
        assert_eq!(Csv::cell(&json!(["a", "b"])), "[\"a\",\"b\"]");
        assert_eq!(Csv::cell(&json!({ "k": 1 })), "{\"k\":1}");
        let columns = vec!["title".to_owned(), "due".to_owned(), "missing".to_owned()];
        let row = json!({ "title": "milk, eggs", "due": null, "extra": 1 });
        let cells = Csv::row(&columns, &row);
        assert_eq!(cells, ["milk, eggs", "", ""]);
        let fields: Vec<&str> = cells.iter().map(String::as_str).collect();
        assert_eq!(Csv::record(fields), "\"milk, eggs\",,\r\n");
    }
}
