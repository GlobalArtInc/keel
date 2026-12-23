use keel::sdk::chrono::Utc;
use proptest::prelude::*;
use proptest::test_runner::Config;

use super::{Entry, RecordType, data};
use crate::record;

const CASES: u32 = 2048;
const CHARACTER_STRING: usize = 255;
const SENTINEL: &str = "next 3600 IN A 192.0.2.1";
const PIECES: [&str; 23] = [
    " ",
    "\t",
    "\"",
    "\\",
    "\\\"",
    "\\065",
    "\\034",
    "\\007",
    "\\300",
    ";",
    "(",
    ")",
    "$INCLUDE /etc/passwd",
    "$ORIGIN evil.",
    "\n",
    "\r",
    "\u{0}",
    "\u{7f}",
    "\u{e9}",
    "v=spf1 mx -all",
    "@ IN NS ns.evil.",
    "a",
    "\"quoted\"",
];

#[derive(Clone, Debug, PartialEq, Eq)]
enum Token {
    Bare(Vec<u8>),
    Quoted(Vec<u8>),
}

fn config() -> Config {
    let from_environment = Config::default();
    Config {
        cases: from_environment.cases.max(CASES),
        failure_persistence: None,
        ..from_environment
    }
}

fn value_text() -> impl Strategy<Value = String> {
    prop_oneof![
        prop::collection::vec(prop::sample::select(PIECES.to_vec()), 0..24)
            .prop_map(|pieces| pieces.concat()),
        "[ -~]{1,700}",
        quoted_strings(),
        any::<String>(),
    ]
}

fn quoted_strings() -> impl Strategy<Value = String> {
    (
        prop::collection::vec("[a-zA-Z0-9;=+/ ]{0,300}", 1..4),
        prop::sample::select(vec!["", " ", "  "]),
        prop::sample::select(vec!["", " "]),
    )
        .prop_map(|(parts, between, edge)| {
            let quoted: Vec<String> = parts.iter().map(|part| format!("\"{part}\"")).collect();
            format!("{edge}{}{edge}", quoted.join(between))
        })
}

fn input_strings(text: &str) -> Option<Vec<Vec<u8>>> {
    let bytes = text.as_bytes();
    let mut parts = Vec::new();
    let mut index = 0;
    while let Some(&byte) = bytes.get(index) {
        index += 1;
        if byte == b' ' {
            continue;
        }
        if byte != b'"' {
            return None;
        }
        let mut part = Vec::new();
        loop {
            let byte = *bytes.get(index)?;
            index += 1;
            match byte {
                b'"' => break,
                b'\\' => {
                    let next = *bytes.get(index)?;
                    if next == b'"' || next == b'\\' {
                        index += 1;
                        part.push(next);
                        continue;
                    }
                    let digits = std::str::from_utf8(bytes.get(index..index + 3)?).ok()?;
                    if !digits.bytes().all(|digit| digit.is_ascii_digit()) {
                        return None;
                    }
                    let code: u8 = digits.parse().ok()?;
                    if !(0x20..0x7f).contains(&code) {
                        return None;
                    }
                    index += 3;
                    part.push(code);
                }
                other => part.push(other),
            }
        }
        parts.push(part);
    }
    (!parts.is_empty()).then_some(parts)
}

fn expected_parts(value: &str) -> Vec<Vec<u8>> {
    let trimmed = value.trim_matches(' ');
    let parts = input_strings(trimmed).unwrap_or_else(|| vec![trimmed.as_bytes().to_vec()]);
    parts
        .iter()
        .flat_map(|part| {
            if part.is_empty() {
                vec![Vec::new()]
            } else {
                part.chunks(CHARACTER_STRING).map(<[u8]>::to_vec).collect()
            }
        })
        .collect()
}

fn escaped(bytes: &[u8], index: &mut usize) -> Result<u8, String> {
    let digits = bytes.get(*index..*index + 3).unwrap_or_default();
    if digits.len() == 3 && digits.iter().all(u8::is_ascii_digit) {
        *index += 3;
        let number = digits
            .iter()
            .fold(0u32, |sum, digit| sum * 10 + u32::from(digit - b'0'));
        return u8::try_from(number).map_err(|_| format!("\\{number} is not a byte"));
    }
    let byte = *bytes.get(*index).ok_or("a trailing backslash")?;
    *index += 1;
    Ok(byte)
}

fn master_entries(text: &str) -> Result<Vec<Vec<Token>>, String> {
    let bytes = text.as_bytes();
    let mut entries = Vec::new();
    let mut tokens = Vec::new();
    let mut depth = 0usize;
    let mut index = 0;
    while let Some(&byte) = bytes.get(index) {
        index += 1;
        match byte {
            b'\n' if depth == 0 => {
                if !tokens.is_empty() {
                    entries.push(std::mem::take(&mut tokens));
                }
            }
            b'\n' | b' ' | b'\t' => {}
            b';' => {
                while bytes.get(index).is_some_and(|&next| next != b'\n') {
                    index += 1;
                }
            }
            b'(' => depth += 1,
            b')' => depth = depth.checked_sub(1).ok_or("an unbalanced )")?,
            b'"' => {
                let mut word = Vec::new();
                loop {
                    match *bytes.get(index).ok_or("an open quote")? {
                        b'"' => break,
                        b'\n' => return Err("a line break inside quotes".to_owned()),
                        b'\\' => {
                            index += 1;
                            word.push(escaped(bytes, &mut index)?);
                            continue;
                        }
                        other => word.push(other),
                    }
                    index += 1;
                }
                index += 1;
                tokens.push(Token::Quoted(word));
            }
            other if !(0x20..0x7f).contains(&other) => {
                return Err(format!("the byte {other:#04x} outside quotes"));
            }
            _ => {
                let mut word = Vec::new();
                index -= 1;
                while let Some(&next) = bytes.get(index) {
                    if b" \t\n;()\"".contains(&next) {
                        break;
                    }
                    index += 1;
                    if next == b'\\' {
                        word.push(escaped(bytes, &mut index)?);
                    } else {
                        word.push(next);
                    }
                }
                if tokens.is_empty() && word.first() == Some(&b'$') {
                    return Err("a directive".to_owned());
                }
                tokens.push(Token::Bare(word));
            }
        }
    }
    if depth != 0 {
        return Err("an open (".to_owned());
    }
    if !tokens.is_empty() {
        entries.push(tokens);
    }
    Ok(entries)
}

fn bare(word: &str) -> Token {
    Token::Bare(word.as_bytes().to_vec())
}

fn row(value: String) -> record::Model {
    record::Model {
        id: "01J9R0000000000000000000R1".to_owned(),
        zone_id: "01J9Q3W6B1R8N5X2K4T7M0V9Z3".to_owned(),
        account_id: "01J8A0000000000000000000A1".to_owned(),
        kind: RecordType::Txt.as_str().to_owned(),
        name: "@".to_owned(),
        value,
        ttl: 3600,
        priority: None,
        weight: None,
        port: None,
        created_at: Utc::now(),
        updated_at: Utc::now(),
    }
}

proptest! {
    #![proptest_config(config())]

    #[test]
    fn an_accepted_txt_value_renders_exactly_one_txt_record_and_nothing_else(value in value_text()) {
        let printable = !value.trim_matches(' ').is_empty() && value.bytes().all(|byte| (0x20..0x7f).contains(&byte));
        match Entry::checked(RecordType::Txt, "@", &value, None, None, None) {
            Err(error) => {
                prop_assert!(!printable, "{:?}", value);
                let error = error.to_call_error();
                prop_assert_eq!(error.fields[0].path.as_str(), "value");
                prop_assert_eq!(error.fields[0].code.as_deref(), Some("check.quoted"));
            }
            Ok(entry) => {
                prop_assert!(printable, "{:?}", value);
                let rdata = data(&row(entry.value.clone()));
                let zone = format!("@ 3600 IN TXT {rdata}\n{SENTINEL}\n");
                let entries = master_entries(&zone).map_err(TestCaseError::fail)?;
                prop_assert_eq!(entries.len(), 2, "{:?}", zone);
                prop_assert_eq!(&entries[1], &master_entries(SENTINEL).map_err(TestCaseError::fail)?[0]);
                let record = &entries[0];
                prop_assert_eq!(&record[..4], &[bare("@"), bare("3600"), bare("IN"), bare("TXT")][..]);
                let mut decoded = Vec::new();
                for token in &record[4..] {
                    let Token::Quoted(part) = token else {
                        return Err(TestCaseError::fail(format!("a bare word in {zone:?}")));
                    };
                    prop_assert!(part.len() <= CHARACTER_STRING, "{:?}", zone);
                    decoded.push(part.clone());
                }
                prop_assert_eq!(decoded, expected_parts(&value), "{:?}", zone);
            }
        }
    }
}
