use std::cell::Cell;
use std::collections::BTreeMap;
use std::fmt;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde::de::{DeserializeSeed, Error as _, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer};
use zeroize::Zeroizing;

const TEXT_CAP: usize = 256 << 10;
const FLOW_CAP: usize = 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Fault {
    TooLarge,
    Unfolds,
    Unreadable,
}

pub(crate) fn read(text: &str) -> Result<Fields, Fault> {
    if text.len() > TEXT_CAP {
        return Err(Fault::TooLarge);
    }
    let flows = text.bytes().filter(|byte| matches!(byte, b'{' | b'['));
    if flows.count() > FLOW_CAP {
        return Err(Fault::Unreadable);
    }
    let mut lines = text.trim_start_matches('\u{feff}').split(is_break);
    if lines.any(|line| line.starts_with('%')) {
        return Err(Fault::Unreadable);
    }
    let budget = Cell::new(Some(text.len() * 2 + 64));
    let root = Loader { budget: &budget }
        .deserialize(serde_yaml_ng::Deserializer::from_str(text))
        .map_err(|_| match budget.get() {
            None => Fault::Unfolds,
            Some(_) => Fault::Unreadable,
        })?;
    match root {
        Node::Map(root) => Ok(root),
        _ => Err(Fault::Unreadable),
    }
}

fn is_break(sign: char) -> bool {
    matches!(sign, '\n' | '\r' | '\u{85}' | '\u{2028}' | '\u{2029}')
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
    Number,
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

    pub(crate) fn is_unset(&self) -> bool {
        match self {
            Self::Null | Self::Flag(false) => true,
            Self::Text(text) => text.is_empty(),
            _ => false,
        }
    }
}

#[derive(Clone, Copy)]
struct Loader<'b> {
    budget: &'b Cell<Option<usize>>,
}

impl Loader<'_> {
    fn spend<E: serde::de::Error>(self, amount: usize) -> Result<(), E> {
        let left = self
            .budget
            .get()
            .and_then(|left| left.checked_sub(amount + 1));
        self.budget.set(left);
        left.map(drop)
            .ok_or_else(|| E::custom("the file unfolds into more than it holds"))
    }
}

impl<'de> DeserializeSeed<'de> for Loader<'_> {
    type Value = Node;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Node, D::Error> {
        deserializer.deserialize_any(self)
    }
}

struct Key<'b>(Loader<'b>);

impl<'de> DeserializeSeed<'de> for Key<'_> {
    type Value = String;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<String, D::Error> {
        let key = String::deserialize(deserializer)?;
        self.0.spend(key.len())?;
        Ok(key)
    }
}

impl<'de> Visitor<'de> for Loader<'_> {
    type Value = Node;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a plain value")
    }

    fn visit_unit<E: serde::de::Error>(self) -> Result<Node, E> {
        self.spend(0)?;
        Ok(Node::Null)
    }

    fn visit_none<E: serde::de::Error>(self) -> Result<Node, E> {
        self.visit_unit()
    }

    fn visit_bool<E: serde::de::Error>(self, value: bool) -> Result<Node, E> {
        self.spend(0)?;
        Ok(Node::Flag(value))
    }

    fn visit_i64<E: serde::de::Error>(self, _: i64) -> Result<Node, E> {
        self.spend(0)?;
        Ok(Node::Number)
    }

    fn visit_u64<E: serde::de::Error>(self, _: u64) -> Result<Node, E> {
        self.spend(0)?;
        Ok(Node::Number)
    }

    fn visit_i128<E: serde::de::Error>(self, _: i128) -> Result<Node, E> {
        self.spend(0)?;
        Ok(Node::Number)
    }

    fn visit_u128<E: serde::de::Error>(self, _: u128) -> Result<Node, E> {
        self.spend(0)?;
        Ok(Node::Number)
    }

    fn visit_f64<E: serde::de::Error>(self, _: f64) -> Result<Node, E> {
        self.spend(0)?;
        Ok(Node::Number)
    }

    fn visit_str<E: serde::de::Error>(self, value: &str) -> Result<Node, E> {
        self.spend(value.len())?;
        Ok(Node::Text(Zeroizing::new(value.to_owned())))
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut entries: A) -> Result<Node, A::Error> {
        self.spend(0)?;
        let mut list = Vec::new();
        while let Some(entry) = entries.next_element_seed(self)? {
            list.push(entry);
        }
        Ok(Node::List(list))
    }

    fn visit_map<A: MapAccess<'de>>(self, mut entries: A) -> Result<Node, A::Error> {
        self.spend(0)?;
        let mut fields = Fields::new();
        while let Some(key) = entries.next_key_seed(Key(self))? {
            let value = entries.next_value_seed(self)?;
            if fields.insert(key, value).is_some() {
                return Err(A::Error::custom("a field is written twice"));
            }
        }
        Ok(Node::Map(fields))
    }
}
