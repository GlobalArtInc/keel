use std::cell::Cell;
use std::collections::BTreeSet;
use std::fmt;
use std::mem;

use serde_json::Value;
use zeroize::Zeroizing;

use crate::document::{self, CLOSES, Node, OPENS, Rules, is_break, marked, may_start};

pub use crate::document::{Defect, Flaw};

pub const TEXT_CAP: usize = 512 << 10;
pub const DEPTH_CAP: usize = 64;
pub const VALUES_CAP: usize = 50_000;
pub const BRACKETS_CAP: usize = 2000;

const QUOTED: &str = "- \u{e000}";
const SWITCHES: [&str; 6] = ["y", "n", "yes", "no", "on", "off"];

const OBJECT: Rules = Rules {
    text: TEXT_CAP,
    flows: BRACKETS_CAP,
    depth: DEPTH_CAP,
    values: VALUES_CAP,
    named: true,
    octals: true,
};

pub struct Document {
    pub line: usize,
    pub end_line: usize,
    pub(crate) root: Node,
}

impl Document {
    pub fn text(&self, path: &[&str]) -> Option<&str> {
        self.root.at(path)?.text()
    }

    pub fn holds(&self, path: &[&str]) -> bool {
        self.root
            .at(path)
            .is_some_and(|node| !matches!(node, Node::Null))
    }

    pub fn is_list(&self, path: &[&str]) -> bool {
        matches!(self.root.at(path), Some(Node::List(_)))
    }

    pub fn remove(&mut self, path: &[&str]) -> bool {
        self.root.remove(path)
    }

    pub fn into_value(self) -> Value {
        self.root.into_value()
    }
}

impl fmt::Debug for Document {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Document(lines {}-{})", self.line, self.end_line)
    }
}

pub fn read(text: &str) -> Result<Value, Flaw> {
    single(plain(text)?, &Cell::new(VALUES_CAP)).map(Node::into_value)
}

pub fn read_many(text: &str) -> Result<Vec<Document>, Flaw> {
    let values = Cell::new(VALUES_CAP);
    parts(plain(text)?)?
        .into_iter()
        .map(|part| {
            let root = single(part.text, &values).map_err(|flaw| Flaw {
                line: (part.line + flaw.line - 1).min(part.end_line),
                ..flaw
            })?;
            Ok(Document {
                line: part.line,
                end_line: part.end_line,
                root,
            })
        })
        .collect()
}

struct Part<'t> {
    line: usize,
    end_line: usize,
    text: &'t str,
}

#[derive(Default)]
struct Begun {
    start: Option<(usize, usize)>,
    filled: bool,
}

impl Begun {
    fn take(&mut self, line: usize, place: usize, text: &str) {
        if self.start.is_none() && !is_blank(text) {
            self.start = Some((line, place));
        }
        self.filled |= !is_idle(text);
    }

    fn end(self, line: usize, place: usize, text: &str) -> Option<Part<'_>> {
        self.start
            .filter(|_| self.filled)
            .map(|(first, start)| Part {
                line: first,
                end_line: line,
                text: &text[start..place],
            })
    }
}

fn parts(text: &str) -> Result<Vec<Part<'_>>, Flaw> {
    let mut parts = Vec::new();
    let mut begun = Begun::default();
    let (mut before, mut place) = (0, 0);
    for whole in text.split_inclusive('\n') {
        let line = whole.trim_end_matches(['\r', '\n']);
        if let Some(rest) = marked(line, OPENS) {
            parts.extend(mem::take(&mut begun).end(before, place, text));
            if !is_idle(rest) {
                begun.take(before + 1, place, rest);
            }
        } else if let Some(rest) = marked(line, CLOSES) {
            if !is_idle(rest) {
                return Err(Flaw::at(Defect::Unreadable, text, place));
            }
            parts.extend(mem::take(&mut begun).end(before, place, text));
        } else {
            begun.take(before + 1, place, line);
        }
        before += 1;
        place += whole.len();
    }
    parts.extend(begun.end(before, place, text));
    Ok(parts)
}

fn lines(text: &str) -> impl Iterator<Item = &str> {
    text.split(is_break)
        .map(|line| line.trim_matches([' ', '\t']))
}

fn is_blank(text: &str) -> bool {
    lines(text).all(str::is_empty)
}

fn is_idle(text: &str) -> bool {
    lines(text).all(|line| line.is_empty() || line.starts_with('#'))
}

fn plain(text: &str) -> Result<&str, Flaw> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    if text.len() > TEXT_CAP {
        return Err(Flaw::at(Defect::TooLarge, text, 0));
    }
    match text.char_indices().find(|(_, sign)| !is_plain(*sign)) {
        Some((place, _)) => Err(Flaw::at(Defect::Unreadable, text, place)),
        None => Ok(text),
    }
}

fn single(text: &str, values: &Cell<usize>) -> Result<Node, Flaw> {
    let root = parsed(text, values)?;
    match anchored_twice(text) {
        Some(place) if is_linked(text) => Err(Flaw::at(Defect::Unfolds, text, place)),
        _ => Ok(root),
    }
}

pub fn write(value: &Value) -> Result<String, Defect> {
    if weight(value) > TEXT_CAP {
        return Err(Defect::TooLarge);
    }
    let mut sorted = value.clone();
    sorted.sort_all_objects();
    mark(&mut sorted);
    let text = serde_yaml_ng::to_string(&sorted)
        .map_err(|_| Defect::Unreadable)?
        .replace(&format!("'{QUOTED}"), "'");
    match read(&text) {
        Ok(read) if read == *value => Ok(text),
        Ok(_) => Err(Defect::Unreadable),
        Err(flaw) => Err(flaw.defect),
    }
}

fn weight(value: &Value) -> usize {
    match value {
        Value::String(text) => text.len(),
        Value::Array(list) => list.iter().map(weight).sum(),
        Value::Object(fields) => fields
            .iter()
            .map(|(key, value)| key.len() + weight(value))
            .sum(),
        _ => 0,
    }
}

fn parsed(text: &str, values: &Cell<usize>) -> Result<Node, Flaw> {
    match document::load_within(text, &OBJECT, values)? {
        root @ Node::Map(_) => Ok(root),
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
    let mut before = ' ';
    for (place, sign) in text.char_indices() {
        if sign == '&' && may_start(before) {
            let rest = &text[place + 1..];
            let end = rest
                .find(|sign: char| !sign.is_ascii_alphanumeric() && !matches!(sign, '_' | '-'))
                .unwrap_or(rest.len());
            if end > 0 && !names.insert(&rest[..end]) {
                return Some(place);
            }
        }
        before = sign;
    }
    None
}

fn is_linked(text: &str) -> bool {
    let mut before = ' ';
    let mut unlinked = Zeroizing::new(String::with_capacity(text.len()));
    unlinked.extend(text.chars().map(|sign| {
        let starts = may_start(mem::replace(&mut before, sign));
        if sign == '*' && starts { '@' } else { sign }
    }));
    unlinked.as_str() != text && parsed(&unlinked, &Cell::new(VALUES_CAP)).is_err()
}
