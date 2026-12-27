use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::ui::Tone;

pub const DEFAULT_OPTIONS_LIMIT: u32 = 20;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", default)]
pub struct OptionsQuery {
    #[serde(skip_serializing_if = "String::is_empty")]
    pub search: String,
    #[serde(skip_serializing_if = "Map::is_empty")]
    pub scope: Map<String, Value>,
    pub limit: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    #[schemars(length(max = 100))]
    pub values: Vec<String>,
}

impl Default for OptionsQuery {
    fn default() -> Self {
        Self {
            search: String::new(),
            scope: Map::new(),
            limit: DEFAULT_OPTIONS_LIMIT,
            cursor: None,
            values: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Choices {
    pub data: Vec<Choice>,
    pub more: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Choice {
    pub value: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub locked: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tone: Option<Tone>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub absent: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tag: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<String>,
}

impl Choice {
    pub fn new(value: impl Into<String>, label: impl Into<String>) -> Self {
        Self {
            value: value.into(),
            label: label.into(),
            hint: None,
            icon: None,
            group: None,
            locked: Vec::new(),
            tone: None,
            absent: Vec::new(),
            tag: None,
            to: None,
        }
    }

    pub fn hint(mut self, hint: impl Into<String>) -> Self {
        self.hint = Some(hint.into());
        self
    }

    pub fn locked<I, S>(mut self, properties: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.locked = properties.into_iter().map(Into::into).collect();
        self
    }

    pub fn tone(mut self, tone: Tone) -> Self {
        self.tone = Some(tone);
        self
    }

    pub fn absent<I, S>(mut self, paths: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.absent = paths.into_iter().map(Into::into).collect();
        self
    }

    pub fn tag(mut self, key: impl Into<String>) -> Self {
        self.tag = Some(key.into());
        self
    }

    pub fn to(mut self, func: impl Into<String>) -> Self {
        self.to = Some(func.into());
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_choice_names_the_function_it_opens_only_when_it_has_its_own() {
        let plain = Choice::new("crates", "Crates");
        assert_eq!(
            serde_json::to_value(&plain).unwrap(),
            json!({ "value": "crates", "label": "Crates" })
        );
        let own = plain.to("dock.crate.list");
        let wire = json!({ "value": "crates", "label": "Crates", "to": "dock.crate.list" });
        assert_eq!(serde_json::to_value(&own).unwrap(), wire);
        assert_eq!(serde_json::from_value::<Choice>(wire).unwrap(), own);
    }

    #[test]
    fn an_empty_options_query_takes_the_defaults() {
        let query: OptionsQuery = serde_json::from_value(json!({})).unwrap();
        assert_eq!(query, OptionsQuery::default());
        assert_eq!(query.limit, DEFAULT_OPTIONS_LIMIT);
        assert_eq!(
            serde_json::to_value(&query).unwrap(),
            json!({ "limit": 20 })
        );
        let query: OptionsQuery = serde_json::from_value(
            json!({ "search": "acme", "scope": { "zone_id": "z" }, "limit": 5, "cursor": "c" }),
        )
        .unwrap();
        assert_eq!(query.search, "acme");
        assert_eq!(query.scope["zone_id"], json!("z"));
        assert_eq!(query.limit, 5);
        assert_eq!(query.cursor.as_deref(), Some("c"));
        assert!(query.values.is_empty());
        let query: OptionsQuery = serde_json::from_value(json!({ "values": ["a", "b"] })).unwrap();
        assert_eq!(query.values, ["a", "b"]);
        assert_eq!(
            serde_json::to_value(&query).unwrap(),
            json!({ "limit": 20, "values": ["a", "b"] })
        );
    }

    #[test]
    fn choices_carry_value_label_and_the_optional_members_only_when_set() {
        let choices = Choices {
            data: vec![
                Choice::new("01J8A0000000000000000000A1", "acme").hint("reseller"),
                Choice::new("01J8A0000000000000000000A2", "bob").locked(["change"]),
                Choice::new("01J8A0000000000000000000A3", "carol")
                    .tone(Tone::Success)
                    .absent(["demo/notes/drafts"]),
            ],
            more: true,
            total: None,
        };
        assert_eq!(
            serde_json::to_value(&choices).unwrap(),
            json!({
                "data": [
                    { "value": "01J8A0000000000000000000A1", "label": "acme", "hint": "reseller" },
                    { "value": "01J8A0000000000000000000A2", "label": "bob", "locked": ["change"] },
                    { "value": "01J8A0000000000000000000A3", "label": "carol", "tone": "success",
                      "absent": ["demo/notes/drafts"] }
                ],
                "more": true
            })
        );
        let back: Choices =
            serde_json::from_value(serde_json::to_value(&choices).unwrap()).unwrap();
        assert_eq!(back, choices);
        assert!(serde_json::from_value::<Choice>(json!({ "value": "x" })).is_err());
    }

    #[test]
    fn choices_name_their_total_and_the_tag_of_a_choice_and_an_answer_without_them_reads_back() {
        let choices = Choices {
            data: vec![Choice::new("a", "a").tag("m.tag.system")],
            more: false,
            total: Some(24),
        };
        let wire = json!({
            "data": [{ "value": "a", "label": "a", "tag": "m.tag.system" }],
            "more": false,
            "total": 24
        });
        assert_eq!(serde_json::to_value(&choices).unwrap(), wire);
        assert_eq!(serde_json::from_value::<Choices>(wire).unwrap(), choices);
        let old: Choices = serde_json::from_value(json!({
            "data": [{ "value": "a", "label": "a" }], "more": false
        }))
        .unwrap();
        assert_eq!(old.total, None);
        assert_eq!(old.data[0].tag, None);
    }
}
