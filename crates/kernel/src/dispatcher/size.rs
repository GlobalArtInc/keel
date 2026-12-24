use std::cmp::Reverse;
use std::io::{self, Write};

use serde_json::{Map, Value, json};

pub const REFUSED_BYTES: usize = 8 << 10;
const WEIGHT_PER_BYTE: usize = 4;
const CUT_CHARS: usize = 256;
const MEMBER: usize = size_of::<String>() + size_of::<Value>() + 2 * size_of::<usize>();

pub fn refused(params: Value) -> Value {
    let bytes = size(&params);
    fit(
        params,
        bytes,
        REFUSED_BYTES,
        REFUSED_BYTES * WEIGHT_PER_BYTE,
    )
}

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

fn size(value: &Value) -> usize {
    let mut count = Count(0);
    match serde_json::to_writer(&mut count, value) {
        Ok(()) => count.0,
        Err(_) => usize::MAX,
    }
}

fn weight(value: &Value) -> usize {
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

fn truncated(bytes: usize) -> Value {
    json!({ "truncated": bytes })
}

fn fit(value: Value, bytes: usize, limit: usize, room: usize) -> Value {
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
