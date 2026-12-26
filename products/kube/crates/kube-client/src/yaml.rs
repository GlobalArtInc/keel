use std::collections::BTreeSet;
use std::mem;

use serde_json::Value;

use crate::document::{self, Node, Rules};

pub use crate::document::{Defect, Flaw};

pub const TEXT_CAP: usize = 512 << 10;
pub const DEPTH_CAP: usize = 64;
pub const VALUES_CAP: usize = 50_000;

const QUOTED: &str = "- \u{e000}";
const SWITCHES: [&str; 6] = ["y", "n", "yes", "no", "on", "off"];

const OBJECT: Rules = Rules {
    text: TEXT_CAP,
    flows: VALUES_CAP,
    depth: DEPTH_CAP,
    values: VALUES_CAP,
    named: true,
};

pub fn read(text: &str) -> Result<Value, Flaw> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    if text.len() <= TEXT_CAP {
        if let Some((place, _)) = text.char_indices().find(|(_, sign)| !is_plain(*sign)) {
            return Err(Flaw::at(Defect::Unreadable, text, place));
        }
        if let Some(place) = anchored_twice(text) {
            return Err(Flaw::at(Defect::Unfolds, text, place));
        }
    }
    parsed(text)
}

pub fn write(value: &Value) -> Result<String, Defect> {
    let mut sorted = value.clone();
    sorted.sort_all_objects();
    mark(&mut sorted);
    let text = serde_yaml_ng::to_string(&sorted)
        .map_err(|_| Defect::Unreadable)?
        .replace(&format!("'{QUOTED}"), "'");
    match parsed(&text) {
        Ok(read) if read == *value => Ok(text),
        Ok(_) => Err(Defect::Unreadable),
        Err(flaw) => Err(flaw.defect),
    }
}

fn parsed(text: &str) -> Result<Value, Flaw> {
    match document::load(text, &OBJECT)? {
        root @ Node::Map(_) => Ok(root.into_value()),
        _ => Err(Flaw::at(Defect::Shape, text, 0)),
    }
}

fn mark(value: &mut Value) {
    match value {
        Value::String(text) if is_older(text) => text.insert_str(0, QUOTED),
        Value::Array(list) => list.iter_mut().for_each(mark),
        Value::Object(fields) => {
            for (mut key, mut value) in mem::take(fields) {
                if is_older(&key) {
                    key.insert_str(0, QUOTED);
                }
                mark(&mut value);
                fields.insert(key, value);
            }
        }
        _ => {}
    }
}

fn is_older(text: &str) -> bool {
    if SWITCHES.iter().any(|word| text.eq_ignore_ascii_case(word)) {
        return true;
    }
    let bare = text
        .strip_prefix(['+', '-'])
        .unwrap_or(text)
        .replace('_', "")
        .to_ascii_lowercase();
    if !bare.starts_with(|sign: char| sign.is_ascii_digit() || sign == '.') {
        return false;
    }
    let coded = ["0x", "0o", "0b"].iter().any(|start| {
        bare.strip_prefix(start)
            .is_some_and(|rest| u128::from_str_radix(rest, 16).is_ok())
    });
    coded || bare.replace(':', "").parse::<f64>().is_ok()
}

fn is_plain(sign: char) -> bool {
    matches!(
        sign,
        '\t' | '\n'
            | '\r'
            | ' '..='~'
            | '\u{85}'
            | '\u{a0}'..='\u{fefe}'
            | '\u{ff00}'..='\u{fffd}'
            | '\u{10000}'..
    )
}

fn anchored_twice(text: &str) -> Option<usize> {
    let mut names = BTreeSet::new();
    let mut twice = None;
    let mut linked = false;
    let mut before = ' ';
    for (place, sign) in text.char_indices() {
        let starts = before.is_whitespace() || matches!(before, '[' | '{' | ',' | ':');
        if starts && matches!(sign, '&' | '*') {
            let rest = &text[place + 1..];
            let end = rest
                .find(|sign: char| !sign.is_ascii_alphanumeric() && !matches!(sign, '_' | '-'))
                .unwrap_or(rest.len());
            let name = &rest[..end];
            if sign == '*' {
                linked |= !name.is_empty();
            } else if !name.is_empty() && !names.insert(name) {
                twice.get_or_insert(place);
            }
        }
        before = sign;
    }
    twice.filter(|_| linked)
}
