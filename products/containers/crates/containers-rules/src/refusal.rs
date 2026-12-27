use std::collections::BTreeMap;

use serde::Serialize;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Refusal {
    pub key: &'static str,
    pub field: String,
    pub params: BTreeMap<&'static str, String>,
}

impl Refusal {
    pub fn new(key: &'static str, field: impl Into<String>) -> Self {
        Self {
            key,
            field: field.into(),
            params: BTreeMap::new(),
        }
    }

    pub fn with(mut self, name: &'static str, value: impl ToString) -> Self {
        self.params.insert(name, value.to_string());
        self
    }
}
