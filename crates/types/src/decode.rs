const NAME_LIMIT: usize = 64;
const EXPECTED: &str = ", expected ";
const NO_FIELDS: &str = "there are no fields";
const NO_VARIANTS: &str = "there are no variants";
const UNFIT: [&str; 4] = [
    "invalid type",
    "invalid value",
    "invalid length",
    "unknown variant",
];

pub fn without_value(error: &serde_json::Error) -> String {
    let shown = error.to_string();
    if error.is_syntax() || error.is_eof() {
        return shown;
    }
    let position = format!(" at line {} column {}", error.line(), error.column());
    let text = shown.strip_suffix(&position).unwrap_or(&shown);
    unknown_field(text)
        .or_else(|| known_field(text))
        .or_else(|| unfit(text))
        .unwrap_or_else(|| "a value does not fit its field".to_owned())
}

fn unknown_field(text: &str) -> Option<String> {
    let rest = text.strip_prefix("unknown field `")?;
    let (name, known) = match rest.strip_suffix(&format!("`, {NO_FIELDS}")) {
        Some(name) => (name, format!(", {NO_FIELDS}")),
        None => {
            let (name, fields) = rest.rsplit_once(&format!("`{EXPECTED}"))?;
            (name, format!("{EXPECTED}{fields}"))
        }
    };
    Some(format!("unknown field `{}`{known}", shortened(name)))
}

fn known_field(text: &str) -> Option<String> {
    ["missing field", "duplicate field"]
        .iter()
        .find_map(|kind| {
            let name = text.strip_prefix(kind)?.strip_prefix(" `")?;
            Some(format!("{kind} `{}`", shortened(name.strip_suffix('`')?)))
        })
}

fn unfit(text: &str) -> Option<String> {
    let kind = UNFIT.iter().find(|kind| text.starts_with(**kind))?;
    Some(match text.rsplit_once(EXPECTED) {
        Some((_, expected)) if !text.ends_with(NO_VARIANTS) => {
            format!("{kind}{EXPECTED}{expected}")
        }
        _ => (*kind).to_owned(),
    })
}

fn shortened(name: &str) -> String {
    match name.char_indices().nth(NAME_LIMIT) {
        Some((end, _)) => format!("{}...", &name[..end]),
        None => name.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use std::io::{self, Read};
    use std::net::IpAddr;

    use serde::Deserialize;
    use serde::de::DeserializeOwned;
    use serde_json::{Value, json};

    use super::*;
    use crate::Id;

    const SECRET: &str = "hunter2";

    #[derive(Debug, Deserialize)]
    #[serde(deny_unknown_fields)]
    #[allow(dead_code)]
    struct Args {
        count: u8,
        mode: Option<Mode>,
        address: Option<IpAddr>,
        id: Option<Id>,
        pair: Option<(u8, u8)>,
        never: Option<Never>,
    }

    #[derive(Debug, Deserialize)]
    #[serde(rename_all = "camelCase")]
    enum Mode {
        Fast,
        Slow,
    }

    #[derive(Debug, Deserialize)]
    enum Never {}

    #[derive(Debug, Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Empty {}

    struct Broken;

    impl Read for Broken {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            Err(io::Error::other(SECRET))
        }
    }

    fn detail<T: DeserializeOwned + std::fmt::Debug>(args: Value) -> String {
        let text = args.to_string();
        let parsed = without_value(&serde_json::from_str::<T>(&text).unwrap_err());
        let decoded = without_value(&serde_json::from_value::<T>(args).unwrap_err());
        assert_eq!(parsed, decoded, "{text}");
        decoded
    }

    #[test]
    fn an_error_of_decoding_names_the_field_and_what_was_expected_and_never_the_value() {
        let tricky = format!("{SECRET}, expected {SECRET}");
        let quoted = format!("{SECRET}`, expected {SECRET}");
        let closed = format!("{SECRET}, expected {SECRET}, there are no variants");
        let positioned = format!("{closed} at line 1 column 2");
        for value in [SECRET, &tricky, &quoted, &closed, &positioned] {
            for (field, expected) in [
                ("count", "invalid type, expected u8"),
                ("mode", "unknown variant, expected `fast` or `slow`"),
                ("address", "a value does not fit its field"),
                ("id", "a value does not fit its field"),
                ("pair", "invalid type, expected a tuple of size 2"),
                ("never", "unknown variant"),
            ] {
                let mut args = json!({ "count": 1 });
                args[field] = json!(value);
                assert_eq!(detail::<Args>(args), expected, "{field}: {value}");
            }
        }
        for (args, expected) in [
            (json!({ "count": 4242 }), "invalid value, expected u8"),
            (
                json!({ "count": { SECRET: 1 } }),
                "invalid type, expected u8",
            ),
            (
                json!({ "count": 1, "mode": { SECRET: 1 } }),
                "unknown variant, expected `fast` or `slow`",
            ),
            (
                json!({ "count": 1, "pair": [1] }),
                "invalid length, expected a tuple of size 2",
            ),
            (json!({ "mode": "fast" }), "missing field `count`"),
        ] {
            assert_eq!(detail::<Args>(args.clone()), expected, "{args}");
        }
    }

    #[test]
    fn a_text_that_is_not_json_is_told_with_its_position_and_a_failed_reader_is_not_quoted() {
        for (text, expected) in [
            (SECRET.to_owned(), "expected value at line 1 column 1"),
            (
                format!("{{\"count\":\"{SECRET}"),
                "EOF while parsing a string at line 1 column 17",
            ),
        ] {
            let error = serde_json::from_str::<Args>(&text).unwrap_err();
            assert_eq!(without_value(&error), expected, "{text}");
        }
        let error = serde_json::from_reader::<_, Args>(Broken).unwrap_err();
        assert_eq!(without_value(&error), "a value does not fit its field");
    }

    #[test]
    fn an_unknown_field_is_named_by_no_more_than_64_characters() {
        let known = "expected one of `count`, `mode`, `address`, `id`, `pair`, `never`";
        let long = "\u{e9}".repeat(65);
        let cut = format!("{}...", "\u{e9}".repeat(64));
        for (sent, named) in [
            ("extra", "extra"),
            ("a`, expected b", "a`, expected b"),
            (&long, &cut),
        ] {
            assert_eq!(
                detail::<Args>(json!({ "count": 1, sent: SECRET })),
                format!("unknown field `{named}`, {known}")
            );
            assert_eq!(
                detail::<Empty>(json!({ sent: SECRET })),
                format!("unknown field `{named}`, there are no fields")
            );
        }
    }
}
