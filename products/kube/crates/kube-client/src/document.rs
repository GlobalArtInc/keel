use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::fmt;
use std::mem;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde::de::{self, DeserializeSeed, MapAccess, SeqAccess, Visitor};
use serde::{Deserializer, Serialize, Serializer};
use serde_json::{Number, Value};
use zeroize::Zeroizing;

pub(crate) const OPENS: &str = "---";
pub(crate) const CLOSES: &str = "...";

const FILE: Rules = Rules {
    text: 256 << 10,
    flows: 1024,
    depth: 128,
    values: usize::MAX,
    named: false,
    octals: false,
};

pub(crate) struct Rules {
    pub text: usize,
    pub flows: usize,
    pub depth: usize,
    pub values: usize,
    pub named: bool,
    pub octals: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Fault {
    TooLarge,
    Unfolds,
    Unreadable,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Defect {
    TooLarge,
    Unfolds,
    Unreadable,
    Twice,
    Key,
    Number,
    Documents,
    Deep,
    Many,
    Brackets,
    Shape,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Flaw {
    pub defect: Defect,
    pub line: usize,
}

impl Flaw {
    pub(crate) fn at(defect: Defect, text: &str, place: usize) -> Self {
        let before = text.as_bytes().iter().take(place);
        Self {
            defect,
            line: before.filter(|byte| **byte == b'\n').count() + 1,
        }
    }
}

pub(crate) fn read(text: &str) -> Result<Fields, Fault> {
    match load(text, &FILE) {
        Ok(Node::Map(root)) => Ok(root),
        Ok(_) => Err(Fault::Unreadable),
        Err(flaw) => Err(match flaw.defect {
            Defect::TooLarge => Fault::TooLarge,
            Defect::Unfolds => Fault::Unfolds,
            _ => Fault::Unreadable,
        }),
    }
}

pub(crate) fn load(text: &str, rules: &Rules) -> Result<Node, Flaw> {
    load_within(text, rules, &Cell::new(rules.values))
}

pub(crate) fn load_within(text: &str, rules: &Rules, values: &Cell<usize>) -> Result<Node, Flaw> {
    if text.len() > rules.text {
        return Err(Flaw::at(Defect::TooLarge, text, 0));
    }
    let mut flows = text
        .bytes()
        .enumerate()
        .filter(|(_, byte)| matches!(byte, b'{' | b'['));
    if let Some((place, _)) = flows.nth(rules.flows) {
        return Err(Flaw::at(Defect::Brackets, text, place));
    }
    if let Some(place) = directive(text) {
        return Err(Flaw::at(Defect::Unreadable, text, place));
    }
    let ledger = Ledger {
        rules,
        text,
        tagged: RefCell::default(),
        bytes: Cell::new(text.len() * 2 + 64),
        values,
        found: Cell::new(None),
    };
    let loader = Loader {
        ledger: &ledger,
        depth: 0,
    };
    loader
        .deserialize(serde_yaml_ng::Deserializer::from_str(text))
        .map_err(|error| {
            let line = error.location().map(|place| place.line());
            match (ledger.found.get(), line) {
                (Some(defect), line) => Flaw {
                    defect,
                    line: line.unwrap_or(1),
                },
                (None, Some(line)) => Flaw {
                    defect: Defect::Unreadable,
                    line,
                },
                (None, None) => unplaced(text),
            }
        })
}

fn directive(text: &str) -> Option<usize> {
    let body = text.trim_start_matches('\u{feff}');
    let skipped = text.len() - body.len();
    let mut starts = true;
    for (place, sign) in body.char_indices() {
        if starts && sign == '%' {
            return Some(skipped + place);
        }
        starts = is_break(sign);
    }
    None
}

fn unplaced(text: &str) -> Flaw {
    let documents = serde_yaml_ng::Deserializer::from_str(text).take(2).count();
    if documents > 1 {
        Flaw {
            defect: Defect::Documents,
            line: second_document(text),
        }
    } else {
        Flaw {
            defect: Defect::Unfolds,
            line: 1,
        }
    }
}

fn second_document(text: &str) -> usize {
    let (mut opened, mut closed) = (false, false);
    for (index, line) in text.lines().enumerate() {
        let plain = line.trim();
        if plain.is_empty() || plain.starts_with('#') {
            continue;
        }
        if marked(line, CLOSES).is_some() {
            closed = opened;
        } else if closed || (opened && marked(line, OPENS).is_some()) {
            return index + 1;
        } else {
            opened = true;
        }
    }
    1
}

pub(crate) fn marked<'t>(line: &'t str, mark: &str) -> Option<&'t str> {
    line.strip_prefix(mark)
        .filter(|rest| rest.is_empty() || rest.starts_with([' ', '\t']))
}

pub(crate) fn is_break(sign: char) -> bool {
    matches!(sign, '\n' | '\r' | '\u{85}' | '\u{2028}' | '\u{2029}')
}

pub(crate) fn may_start(before: char) -> bool {
    before.is_whitespace() || matches!(before, '[' | '{' | ',' | ':' | '?')
}

fn is_octal(value: &str) -> bool {
    value
        .strip_prefix(['+', '-'])
        .unwrap_or(value)
        .strip_prefix('0')
        .is_some_and(|rest| {
            !rest.is_empty() && rest.bytes().all(|sign| matches!(sign, b'0'..=b'7'))
        })
}

fn is_tagged(before: &str) -> bool {
    before
        .rsplit(is_break)
        .enumerate()
        .map(|(above, line)| if above == 0 { line } else { uncommented(line) })
        .flat_map(|line| line.rsplit([' ', '\t']))
        .find(|word| !word.is_empty() && !word.starts_with('&'))
        .is_some_and(ends_in_tag)
}

fn uncommented(line: &str) -> &str {
    let mut before = ' ';
    let comment = line.find(|sign: char| {
        let is_apart = matches!(mem::replace(&mut before, sign), ' ' | '\t');
        is_apart && sign == '#'
    });
    &line[..comment.unwrap_or(line.len())]
}

fn ends_in_tag(word: &str) -> bool {
    let mut before = ' ';
    !word.ends_with([':', ',', '[', '{'])
        && word
            .chars()
            .any(|sign| may_start(mem::replace(&mut before, sign)) && sign == '!')
}

pub(crate) fn decoded(text: &str) -> Option<Zeroizing<String>> {
    let packed: Zeroizing<String> = Zeroizing::new(text.split_ascii_whitespace().collect());
    let raw = STANDARD.decode(packed.as_bytes()).ok()?;
    match String::from_utf8(raw) {
        Ok(text) => Some(Zeroizing::new(text)),
        Err(error) => {
            drop(Zeroizing::new(error.into_bytes()));
            None
        }
    }
}

pub(crate) type Fields = BTreeMap<String, Node>;

pub(crate) enum Node {
    Null,
    Flag(bool),
    Text(Zeroizing<String>),
    Number(Number),
    List(Vec<Node>),
    Map(Fields),
}

impl Node {
    pub(crate) fn text(&self) -> Option<&str> {
        match self {
            Self::Text(text) => Some(text),
            _ => None,
        }
    }

    pub(crate) fn entry(&self, key: &str) -> Option<&Node> {
        match self {
            Self::Map(fields) => fields.get(key),
            _ => None,
        }
    }

    pub(crate) fn entry_mut(&mut self, key: &str) -> Option<&mut Node> {
        match self {
            Self::Map(fields) => fields.get_mut(key),
            _ => None,
        }
    }

    pub(crate) fn set(&mut self, key: &str, text: &str) {
        if let Self::Map(fields) = self {
            let text = Zeroizing::new(text.to_owned());
            fields.insert(key.to_owned(), Self::Text(text));
        }
    }

    pub(crate) fn at(&self, path: &[&str]) -> Option<&Node> {
        path.iter().try_fold(self, |node, key| node.entry(key))
    }

    pub(crate) fn remove(&mut self, path: &[&str]) -> bool {
        match (self, path) {
            (Self::Map(fields), [key]) => fields.remove(*key).is_some(),
            (node, [key, rest @ ..]) => node.entry_mut(key).is_some_and(|node| node.remove(rest)),
            (_, []) => false,
        }
    }

    pub(crate) fn is_unset(&self) -> bool {
        match self {
            Self::Null | Self::Flag(false) => true,
            Self::Text(text) => text.is_empty(),
            _ => false,
        }
    }

    pub(crate) fn into_value(self) -> Value {
        match self {
            Self::Null => Value::Null,
            Self::Flag(flag) => Value::Bool(flag),
            Self::Text(mut text) => Value::String(mem::take(&mut *text)),
            Self::Number(number) => Value::Number(number),
            Self::List(list) => Value::Array(list.into_iter().map(Self::into_value).collect()),
            Self::Map(fields) => Value::Object(
                fields
                    .into_iter()
                    .map(|(key, value)| (key, value.into_value()))
                    .collect(),
            ),
        }
    }
}

impl Serialize for Node {
    fn serialize<S: Serializer>(&self, to: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Null => to.serialize_unit(),
            Self::Flag(flag) => to.serialize_bool(*flag),
            Self::Text(text) => to.serialize_str(text),
            Self::Number(number) => number.serialize(to),
            Self::List(list) => to.collect_seq(list),
            Self::Map(fields) => to.collect_map(fields),
        }
    }
}

struct Ledger<'r> {
    rules: &'r Rules,
    text: &'r str,
    tagged: RefCell<BTreeMap<usize, bool>>,
    bytes: Cell<usize>,
    values: &'r Cell<usize>,
    found: Cell<Option<Defect>>,
}

impl Ledger<'_> {
    fn is_bare_octal(&self, value: &str) -> bool {
        if !self.rules.octals || !is_octal(value) {
            return false;
        }
        let place = value.as_ptr().addr().checked_sub(self.text.as_ptr().addr());
        let Some((place, before)) = place.and_then(|place| Some((place, self.text.get(..place)?)))
        else {
            return false;
        };
        let next = self.text.as_bytes().get(place + value.len());
        let is_quoted = matches!(next, Some(b'"' | b'\''));
        let mut tagged = self.tagged.borrow_mut();
        !is_quoted && !*tagged.entry(place).or_insert_with(|| is_tagged(before))
    }
}

#[derive(Clone, Copy)]
struct Loader<'l> {
    ledger: &'l Ledger<'l>,
    depth: usize,
}

impl Loader<'_> {
    fn refuse<E: de::Error>(self, defect: Defect) -> E {
        self.ledger.found.set(Some(defect));
        E::custom("the text is refused")
    }

    fn spend<E: de::Error>(self, bytes: usize) -> Result<(), E> {
        let left = self.ledger.bytes.get().checked_sub(bytes + 1);
        self.ledger
            .bytes
            .set(left.ok_or_else(|| self.refuse::<E>(Defect::Unfolds))?);
        Ok(())
    }

    fn take<E: de::Error>(self, bytes: usize) -> Result<(), E> {
        self.spend(bytes)?;
        let left = self.ledger.values.get().checked_sub(1);
        self.ledger
            .values
            .set(left.ok_or_else(|| self.refuse::<E>(Defect::Many))?);
        Ok(())
    }

    fn number<E: de::Error>(self, number: Option<Number>) -> Result<Node, E> {
        self.take(0)?;
        number
            .map(Node::Number)
            .ok_or_else(|| self.refuse(Defect::Number))
    }

    fn deeper<E: de::Error>(self) -> Result<Self, E> {
        self.take(0)?;
        if self.depth == self.ledger.rules.depth {
            return Err(self.refuse(Defect::Deep));
        }
        Ok(Self {
            depth: self.depth + 1,
            ..self
        })
    }
}

impl<'de> DeserializeSeed<'de> for Loader<'_> {
    type Value = Node;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Node, D::Error> {
        deserializer.deserialize_any(self)
    }
}

struct Key<'l, 'f> {
    loader: Loader<'l>,
    fields: &'f Fields,
}

impl<'de> DeserializeSeed<'de> for Key<'_, '_> {
    type Value = String;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<String, D::Error> {
        let ledger = self.loader.ledger;
        ledger.found.set(Some(Defect::Key));
        let key = if ledger.rules.named {
            deserializer.deserialize_any(self)
        } else {
            deserializer.deserialize_str(self)
        }?;
        ledger.found.set(None);
        Ok(key)
    }
}

impl<'de> Visitor<'de> for Key<'_, '_> {
    type Value = String;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the name of a field")
    }

    fn visit_str<E: de::Error>(self, key: &str) -> Result<String, E> {
        self.loader.spend(key.len())?;
        if self.fields.contains_key(key) {
            return Err(self.loader.refuse(Defect::Twice));
        }
        Ok(key.to_owned())
    }
}

impl<'de> Visitor<'de> for Loader<'_> {
    type Value = Node;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a plain value")
    }

    fn visit_unit<E: de::Error>(self) -> Result<Node, E> {
        self.take(0)?;
        Ok(Node::Null)
    }

    fn visit_none<E: de::Error>(self) -> Result<Node, E> {
        self.visit_unit()
    }

    fn visit_bool<E: de::Error>(self, value: bool) -> Result<Node, E> {
        self.take(0)?;
        Ok(Node::Flag(value))
    }

    fn visit_i64<E: de::Error>(self, value: i64) -> Result<Node, E> {
        self.number(Some(value.into()))
    }

    fn visit_u64<E: de::Error>(self, value: u64) -> Result<Node, E> {
        self.number(Some(value.into()))
    }

    fn visit_i128<E: de::Error>(self, value: i128) -> Result<Node, E> {
        self.number(Number::from_i128(value))
    }

    fn visit_u128<E: de::Error>(self, value: u128) -> Result<Node, E> {
        self.number(Number::from_u128(value))
    }

    fn visit_f64<E: de::Error>(self, value: f64) -> Result<Node, E> {
        self.number(Number::from_f64(value))
    }

    fn visit_str<E: de::Error>(self, value: &str) -> Result<Node, E> {
        self.take(value.len())?;
        Ok(Node::Text(Zeroizing::new(value.to_owned())))
    }

    fn visit_borrowed_str<E: de::Error>(self, value: &'de str) -> Result<Node, E> {
        if self.ledger.is_bare_octal(value) {
            let number = i128::from_str_radix(value, 8).ok();
            return self.number(number.and_then(Number::from_i128));
        }
        self.visit_str(value)
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut entries: A) -> Result<Node, A::Error> {
        let inner = self.deeper()?;
        let mut list = Vec::new();
        while let Some(entry) = entries.next_element_seed(inner)? {
            list.push(entry);
        }
        Ok(Node::List(list))
    }

    fn visit_map<A: MapAccess<'de>>(self, mut entries: A) -> Result<Node, A::Error> {
        let inner = self.deeper()?;
        let mut fields = Fields::new();
        while let Some(key) = entries.next_key_seed(Key {
            loader: inner,
            fields: &fields,
        })? {
            let value = entries.next_value_seed(inner)?;
            fields.insert(key, value);
        }
        Ok(Node::Map(fields))
    }
}
