use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::boot::StatValue;
use crate::descriptor::Descriptor;
use crate::envelope::CallError;
use crate::list::Page;
use crate::options::Choice;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, default)]
pub struct HomeQuery {
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(length(max = 100))]
    pub only: Option<Vec<String>>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    #[schemars(extend("maxProperties" = 100))]
    pub ranges: BTreeMap<String, HomeRange>,
    pub descriptors: bool,
    pub wait: bool,
}

impl Default for HomeQuery {
    fn default() -> Self {
        Self {
            only: None,
            ranges: BTreeMap::new(),
            descriptors: true,
            wait: false,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum HomeRange {
    #[default]
    Today,
    Week,
    Month,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct HomePayload {
    pub cards: Vec<HomeCard>,
    pub badges: BTreeMap<String, String>,
    pub descriptors: Vec<Descriptor>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct HomeCard {
    pub func: String,
    pub title: String,
    pub target: String,
    pub state: HomeState,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "phase", rename_all = "lowercase")]
pub enum HomeState {
    Hidden,
    Late,
    Failed { error: CallError },
    Ready { body: HomeBody },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum HomeBody {
    Stat {
        stat: StatValue,
        points: Vec<f64>,
    },
    Props {
        data: Value,
    },
    List {
        page: Page<Value>,
        labels: BTreeMap<String, Vec<Choice>>,
    },
    Chart {
        range: HomeRange,
        lines: Vec<HomeLine>,
    },
    Offer {
        offer: HomeOffer,
    },
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct HomeOffer {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    pub items: Vec<HomeOfferItem>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub more: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct HomeOfferItem {
    pub id: String,
    pub name: String,
    pub note: String,
    pub icon: String,
    pub hue: u16,
    pub action: String,
    pub screen: String,
    pub params: Map<String, Value>,
    pub main: bool,
    pub disabled: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct HomeLine {
    pub key: String,
    pub label: String,
    pub unit: String,
    pub points: Vec<HomePoint>,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct HomePoint {
    pub at: DateTime<Utc>,
    pub value: f64,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn an_empty_query_asks_for_everything_with_descriptors_and_an_unknown_member_is_refused() {
        let query: HomeQuery = serde_json::from_value(json!({})).unwrap();
        assert_eq!(query, HomeQuery::default());
        assert!(query.only.is_none() && query.descriptors && !query.wait);
        let query: HomeQuery = serde_json::from_value(json!({
            "only": ["stats.series"], "ranges": { "stats.series": "week" },
            "descriptors": false, "wait": true
        }))
        .unwrap();
        assert_eq!(query.ranges["stats.series"], HomeRange::Week);
        for refused in [
            json!({ "card": "stats.series" }),
            json!({ "ranges": { "stats.series": "year" } }),
        ] {
            assert!(serde_json::from_value::<HomeQuery>(refused).is_err());
        }
    }

    #[test]
    fn a_card_is_tagged_by_its_phase_and_its_body_by_the_kind() {
        let wire = json!({
            "cards": [
                { "func": "a.hidden", "title": "a", "target": "a", "state": { "phase": "hidden" } },
                { "func": "a.late", "title": "a", "target": "a", "state": { "phase": "late" } },
                { "func": "a.failed", "title": "a", "target": "a", "state": { "phase": "failed",
                  "error": { "code": "unavailable", "key": "keel.error.timeout", "requestId": "req-1" } } },
                { "func": "a.stat", "title": "a", "target": "a", "state": { "phase": "ready", "body": {
                  "kind": "stat", "stat": { "value": 3.0, "unit": "count" }, "points": [1.0, 3.0] } } },
                { "func": "a.props", "title": "a", "target": "a", "state": { "phase": "ready", "body": {
                  "kind": "props", "data": { "version": "1" } } } },
                { "func": "a.list", "title": "a", "target": "b", "state": { "phase": "ready", "body": {
                  "kind": "list", "page": { "data": [{ "id": "1" }], "total": 1, "totals": null },
                  "labels": { "a.options": [{ "value": "1", "label": "One" }] } } } },
                { "func": "a.chart", "title": "a", "target": "a", "state": { "phase": "ready", "body": {
                  "kind": "chart", "range": "today", "lines": [{ "key": "a.load", "label": "a.load",
                  "unit": "percent", "points": [{ "at": "2026-12-24T10:00:00Z", "value": 7.5 }] }] } } },
                { "func": "a.offer", "title": "a", "target": "b", "state": { "phase": "ready", "body": {
                  "kind": "offer", "offer": { "text": "Pick one", "more": "All", "items": [{ "id": "one",
                  "name": "One", "note": "Files", "icon": "cloud", "hue": 200, "action": "Install",
                  "screen": "a.install", "params": { "app": "one" }, "main": true, "disabled": false }] } } } },
                { "func": "a.empty", "title": "a", "target": "a", "state": { "phase": "ready", "body": {
                  "kind": "offer", "offer": { "items": [] } } } }
            ],
            "badges": { "a.open": "2" },
            "descriptors": []
        });
        let payload: HomePayload = serde_json::from_value(wire.clone()).unwrap();
        assert_eq!(serde_json::to_value(&payload).unwrap(), wire);
    }
}
