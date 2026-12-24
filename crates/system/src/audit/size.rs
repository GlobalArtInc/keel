use std::cmp::Reverse;
use std::io::{self, Write};

use keel_sdk::prelude::*;
use keel_sdk::serde_json::{self, Map};

pub const WEIGHT_PER_BYTE: usize = 4;
pub const CUT_CHARS: usize = 256;
const MEMBER: usize = size_of::<String>() + size_of::<Value>() + 2 * size_of::<usize>();

#[derive(Clone, Copy)]
struct Cost {
    bytes: usize,
    weight: usize,
}

impl Cost {
    fn of(value: &Value) -> Self {
        Self {
            bytes: size(value),
            weight: weight(value),
        }
    }

    fn within(self, limit: usize, room: usize) -> bool {
        self.bytes <= limit && self.weight <= room
    }

    fn heaviness(self) -> usize {
        self.bytes.saturating_mul(WEIGHT_PER_BYTE).max(self.weight)
    }

    fn with(self, replaced: Self, by: Self) -> Self {
        Self {
            bytes: self.bytes.saturating_sub(replaced.bytes) + by.bytes,
            weight: self.weight.saturating_sub(replaced.weight) + by.weight,
        }
    }
}

struct Count(usize);

impl Write for Count {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0 = self.0.saturating_add(bytes.len());
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

pub fn size(value: &Value) -> usize {
    let mut count = Count(0);
    match serde_json::to_writer(&mut count, value) {
        Ok(()) => count.0,
        Err(_) => usize::MAX,
    }
}

pub fn weight(value: &Value) -> usize {
    match value {
        Value::String(text) => text.len(),
        Value::Array(items) => items
            .iter()
            .map(|item| size_of::<Value>() + weight(item))
            .sum(),
        Value::Object(object) => object
            .iter()
            .map(|(name, nested)| MEMBER + name.len() + weight(nested))
            .sum(),
        Value::Null | Value::Bool(_) | Value::Number(_) => 0,
    }
}

pub fn truncated(bytes: usize) -> Value {
    json!({ "truncated": bytes })
}

pub fn fit(value: Value, bytes: usize, limit: usize, room: usize) -> Value {
    if bytes <= limit && weight(&value) <= room {
        return value;
    }
    let cut = match value {
        Value::Object(object) => fit_members(object, limit, room),
        other => Some(shortened(other)).filter(|cut| Cost::of(cut).within(limit, room)),
    };
    cut.unwrap_or_else(|| truncated(bytes))
}

fn fit_members(object: Map<String, Value>, limit: usize, room: usize) -> Option<Value> {
    let had: Vec<usize> = object.values().map(size).collect();
    let mut cut = shortened(Value::Object(object));
    let mut total = Cost::of(&cut);
    let members = cut.as_object_mut()?;
    let costs: Vec<Cost> = members.values().map(Cost::of).collect();
    let mut order: Vec<usize> = (0..costs.len()).collect();
    order.sort_by_key(|index| Reverse(costs[*index].heaviness()));
    let mut marks: Vec<Option<Value>> = vec![None; costs.len()];
    for index in order {
        let mark = truncated(had[index]);
        let cost = Cost::of(&mark);
        if total.within(limit, room) || cost.heaviness() >= costs[index].heaviness() {
            break;
        }
        total = total.with(costs[index], cost);
        marks[index] = Some(mark);
    }
    if !total.within(limit, room) {
        return None;
    }
    for (nested, mark) in members.values_mut().zip(marks) {
        if let Some(mark) = mark {
            *nested = mark;
        }
    }
    Some(cut)
}

pub fn fit_text(text: String, limit: usize) -> String {
    if text.len() <= limit {
        text
    } else {
        short(text)
    }
}

fn short(text: String) -> String {
    match text.char_indices().nth(CUT_CHARS) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text,
    }
}

fn shortened(value: Value) -> Value {
    match value {
        Value::String(text) => Value::String(short(text)),
        Value::Array(items) => Value::Array(items.into_iter().map(shortened).collect()),
        Value::Object(object) => Value::Object(
            object
                .into_iter()
                .map(|(name, nested)| (name, shortened(nested)))
                .collect(),
        ),
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fitted(value: Value, limit: usize) -> Value {
        let bytes = size(&value);
        fit(value, bytes, limit, limit * WEIGHT_PER_BYTE)
    }

    #[test]
    fn a_value_at_the_limit_stays_and_one_byte_more_cuts_its_long_strings() {
        let long = "é".repeat(CUT_CHARS + 2);
        let value = json!({ "password": "***", "note": long, "short": "x".repeat(CUT_CHARS) });
        let bytes = size(&value);
        assert_eq!(bytes, value.to_string().len());
        assert_eq!(fitted(value.clone(), bytes), value);
        assert_eq!(
            fitted(value, bytes - 1),
            json!({
                "password": "***",
                "note": format!("{}…", "é".repeat(CUT_CHARS)),
                "short": "x".repeat(CUT_CHARS)
            })
        );
    }

    #[test]
    fn the_heaviest_members_become_their_size_one_by_one_until_the_rest_fits() {
        let ids = json!(vec!["01J9Q3W6B1R8N5X2K4T7M0V9A1"; 4000]);
        let zeros = json!(vec![0; 1000]);
        let some = json!(vec![0; 100]);
        let value = json!({
            "some": some,
            "principal": "01J9Q3W6B1R8N5X2K4T7M0V9A1",
            "ids": ids,
            "password": "***",
            "zeros": zeros,
            "granted": true,
        });
        assert_eq!(
            fitted(value, 8 << 10),
            json!({
                "some": some,
                "principal": "01J9Q3W6B1R8N5X2K4T7M0V9A1",
                "ids": { "truncated": size(&ids) },
                "password": "***",
                "zeros": { "truncated": size(&zeros) },
                "granted": true,
            })
        );
    }

    #[test]
    fn a_value_no_member_can_make_fit_becomes_its_size_as_a_whole() {
        let many: Value = (0..2000).map(|n| (format!("k{n}"), json!(n))).collect();
        for value in [
            json!({ "k".repeat(9000): 1 }),
            json!(vec!["short"; 3000]),
            many,
        ] {
            let bytes = size(&value);
            assert_eq!(fitted(value, 8 << 10), json!({ "truncated": bytes }));
        }
    }

    #[test]
    fn a_cut_text_gives_its_memory_back() {
        let cut = short("x".repeat(1 << 20));
        assert_eq!(cut.chars().count(), CUT_CHARS + 1);
        assert!(cut.capacity() < 1 << 10, "{}", cut.capacity());
    }

    #[test]
    fn small_members_weigh_what_they_hold_in_memory_and_not_their_text() {
        let zeros = json!(vec![0; 1000]);
        assert!(weight(&zeros) >= 1000 * size_of::<Value>());
        assert!(weight(&json!([{ "": 0 }])) >= size_of::<Value>() + size_of::<String>());
        assert_eq!(weight(&json!("four")), 4);
        assert_eq!(weight(&json!(null)), 0);
    }
}
