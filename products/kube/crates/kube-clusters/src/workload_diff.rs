use std::collections::{BTreeMap, BTreeSet};

use keel::prelude::*;
use keel::sdk::serde_json::Map;
use keel_kube_client::{FIELD_MANAGER, Object, owners};

use crate::workload_page::{clean, label};

const OTHERS_CAP: usize = 10;
const KEY_CAP: usize = 253;
const WINDOW: usize = 1000;
const LEAD: usize = 100;
const CUT: &str = "\u{2026}";

type Told = (Option<String>, Option<String>);

#[derive(Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "WorkloadYamlChange",
    rename_all = "camelCase"
)]
pub(crate) struct Change {
    pub path: String,
    pub before: Option<String>,
    pub after: Option<String>,
    pub others: Vec<String>,
}

pub(crate) struct Changes<'o> {
    pub found: Vec<Change>,
    pub total: usize,
    cap: usize,
    live: Option<&'o Object>,
}

struct Spot {
    words: String,
    pointer: Option<String>,
}

impl Spot {
    fn field(&self, key: &str, known: bool) -> Self {
        let plain = !key.is_empty()
            && key
                .chars()
                .all(|sign| sign.is_ascii_alphanumeric() || matches!(sign, '_' | '-'));
        let shown = shown(key);
        let words = if !plain {
            format!("{}[{shown}]", self.words)
        } else if self.words.is_empty() {
            shown
        } else {
            format!("{}.{shown}", self.words)
        };
        let step = key.replace('~', "~0").replace('/', "~1");
        Self {
            words,
            pointer: self.step(known.then_some(step)),
        }
    }

    fn item(&self, name: &str, index: Option<usize>) -> Self {
        Self {
            words: format!("{}[{}]", self.words, shown(name)),
            pointer: self.step(index.map(|index| index.to_string())),
        }
    }

    fn step(&self, step: Option<String>) -> Option<String> {
        let pointer = self.pointer.as_deref()?;
        step.map(|step| format!("{pointer}/{step}"))
    }
}

pub(crate) fn between<'o>(
    before: &Value,
    after: &Value,
    live: Option<&'o Object>,
    cap: usize,
) -> Changes<'o> {
    let mut changes = Changes {
        found: Vec::new(),
        total: 0,
        cap,
        live,
    };
    let root = Spot {
        words: String::new(),
        pointer: Some(String::new()),
    };
    changes.walk(&root, Some(before), Some(after));
    changes
}

impl Changes<'_> {
    fn walk(&mut self, spot: &Spot, before: Option<&Value>, after: Option<&Value>) {
        if before == after {
            return;
        }
        if let Some((old, new)) = both(before, after, Value::as_object)
            && (old.is_some_and(|old| !old.is_empty()) || new.is_some_and(|new| !new.is_empty()))
        {
            self.fields(spot, old, new);
        } else if let Some((old, new)) = both(before, after, Value::as_array)
            && (old.is_some_and(|old| !old.is_empty()) || new.is_some_and(|new| !new.is_empty()))
        {
            let old = old.map(Vec::as_slice).unwrap_or_default();
            let new = new.map(Vec::as_slice).unwrap_or_default();
            self.items(spot, old, new);
        } else {
            self.add(spot, || told(before, after));
        }
    }

    fn fields(
        &mut self,
        spot: &Spot,
        old: Option<&Map<String, Value>>,
        new: Option<&Map<String, Value>>,
    ) {
        for (key, value) in old.into_iter().flatten() {
            let after = new.and_then(|new| new.get(key));
            self.walk(&spot.field(key, true), Some(value), after);
        }
        for (key, value) in new.into_iter().flatten() {
            if old.is_none_or(|old| !old.contains_key(key)) {
                self.walk(&spot.field(key, false), None, Some(value));
            }
        }
    }

    fn items(&mut self, spot: &Spot, old: &[Value], new: &[Value]) {
        let (Some(names), Some(others)) = (named(old), named(new)) else {
            for index in 0..old.len().max(new.len()) {
                let known = (index < old.len()).then_some(index);
                let spot = spot.item(&index.to_string(), known);
                self.walk(&spot, old.get(index), new.get(index));
            }
            return;
        };
        let was: BTreeMap<&str, &Value> = names.iter().copied().zip(old).collect();
        let is: BTreeMap<&str, &Value> = others.iter().copied().zip(new).collect();
        for (index, (name, value)) in names.iter().zip(old).enumerate() {
            let spot = spot.item(name, Some(index));
            self.walk(&spot, Some(value), is.get(name).copied());
        }
        for (name, value) in others.iter().zip(new) {
            if !was.contains_key(name) {
                self.walk(&spot.item(name, None), None, Some(value));
            }
        }
        let kept = |names: &[&str], there: &BTreeMap<&str, &Value>| {
            let kept: Vec<&str> = names
                .iter()
                .copied()
                .filter(|name| there.contains_key(name))
                .collect();
            Some(visible(&kept.join(", ")))
        };
        let same = names.iter().filter(|name| is.contains_key(*name));
        if !same.eq(others.iter().filter(|name| was.contains_key(*name))) {
            self.add(spot, || windowed(kept(&names, &is), kept(&others, &was)));
        }
    }

    fn add(&mut self, spot: &Spot, told: impl FnOnce() -> Told) {
        self.total += 1;
        if self.found.len() == self.cap {
            return;
        }
        let others = match (self.live, &spot.pointer) {
            (Some(live), Some(pointer)) => others(live, pointer),
            _ => Vec::new(),
        };
        let (before, after) = told();
        self.found.push(Change {
            path: clean(&spot.words),
            before,
            after,
            others,
        });
    }
}

fn both<'v, T>(
    before: Option<&'v Value>,
    after: Option<&'v Value>,
    part: fn(&'v Value) -> Option<&'v T>,
) -> Option<(Option<&'v T>, Option<&'v T>)> {
    let before = match before {
        Some(value) => Some(part(value)?),
        None => None,
    };
    let after = match after {
        Some(value) => Some(part(value)?),
        None => None,
    };
    Some((before, after))
}

fn named(list: &[Value]) -> Option<Vec<&str>> {
    let names: Vec<&str> = list
        .iter()
        .map(|item| item.get("name").and_then(Value::as_str))
        .collect::<Option<_>>()?;
    let alone: BTreeSet<&str> = names.iter().copied().collect();
    (alone.len() == names.len()).then_some(names)
}

fn told(before: Option<&Value>, after: Option<&Value>) -> Told {
    let exact = |value: &Value| visible(&value.to_string());
    let plain = |value: &Value| match value {
        Value::String(text) if !text.is_empty() && text.trim() == text => visible(text),
        value => exact(value),
    };
    let (was, is) = (before.map(plain), after.map(plain));
    if was == is {
        windowed(before.map(exact), after.map(exact))
    } else {
        windowed(was, is)
    }
}

fn windowed(before: Option<String>, after: Option<String>) -> Told {
    let same = match (&before, &after) {
        (Some(before), Some(after)) => before
            .chars()
            .zip(after.chars())
            .take_while(|(was, is)| was == is)
            .count(),
        _ => 0,
    };
    let start = if same + LEAD < WINDOW { 0 } else { same - LEAD };
    let cut = |text: String| {
        let mut signs = text.chars().skip(start);
        let mut part = if start > 0 {
            CUT.to_owned()
        } else {
            String::new()
        };
        part.extend(signs.by_ref().take(WINDOW));
        if signs.next().is_some() {
            part.push_str(CUT);
        }
        part
    };
    (before.map(cut), after.map(cut))
}

fn shown(key: &str) -> String {
    visible(key).chars().take(KEY_CAP).collect()
}

fn visible(text: &str) -> String {
    let mut shown = String::with_capacity(text.len());
    for sign in text.chars() {
        if is_unseen(sign) {
            shown.extend(sign.escape_unicode());
        } else {
            shown.push(sign);
        }
    }
    shown
}

fn is_unseen(sign: char) -> bool {
    sign.is_control()
        || (sign.is_whitespace() && sign != ' ')
        || matches!(
            sign,
            '\u{ad}'
                | '\u{34f}'
                | '\u{61c}'
                | '\u{115f}'..='\u{1160}'
                | '\u{17b4}'..='\u{17b5}'
                | '\u{180b}'..='\u{180f}'
                | '\u{200b}'..='\u{200f}'
                | '\u{202a}'..='\u{202e}'
                | '\u{2060}'..='\u{206f}'
                | '\u{3164}'
                | '\u{fe00}'..='\u{fe0f}'
                | '\u{feff}'
                | '\u{ffa0}'
                | '\u{fff0}'..='\u{fffb}'
                | '\u{e0000}'..='\u{e0fff}'
        )
}

fn others(live: &Object, pointer: &str) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for owner in owners(live, pointer) {
        let name = label(&owner.name);
        if owner.name != FIELD_MANAGER && !name.is_empty() && !names.contains(&name) {
            names.push(name);
        }
    }
    names.truncate(OTHERS_CAP);
    names
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paths(before: &Value, after: &Value) -> Vec<(String, Option<String>, Option<String>)> {
        between(before, after, None, 10)
            .found
            .into_iter()
            .map(|change| (change.path, change.before, change.after))
            .collect()
    }

    fn row(
        path: &str,
        before: Option<&str>,
        after: Option<&str>,
    ) -> (String, Option<String>, Option<String>) {
        (
            path.to_owned(),
            before.map(str::to_owned),
            after.map(str::to_owned),
        )
    }

    #[test]
    fn a_change_is_named_by_the_words_of_the_text() {
        let before = json!({
            "labels": { "app.kubernetes.io/name": "a" },
            "containers": [
                { "name": "app", "limits": { "memory": "256Mi" }, "ports": [{ "containerPort": 80 }] },
                { "name": "side", "image": "side:1" },
            ],
            "surge": 1,
        });
        let after = json!({
            "labels": { "app.kubernetes.io/name": "b" },
            "containers": [
                { "name": "new", "env": [] },
                { "name": "app", "limits": { "memory": "512Mi" }, "ports": [{ "containerPort": 81 }] },
            ],
            "surge": "1",
        });
        assert_eq!(
            paths(&before, &after),
            [
                row("labels[app.kubernetes.io/name]", Some("a"), Some("b")),
                row(
                    "containers[app].limits.memory",
                    Some("256Mi"),
                    Some("512Mi")
                ),
                row(
                    "containers[app].ports[0].containerPort",
                    Some("80"),
                    Some("81")
                ),
                row("containers[side].name", Some("side"), None),
                row("containers[side].image", Some("side:1"), None),
                row("containers[new].name", None, Some("new")),
                row("containers[new].env", None, Some("[]")),
                row("surge", Some("1"), Some("\"1\"")),
            ]
        );
    }

    #[test]
    fn another_order_of_named_items_is_a_change_and_the_rest_is_counted() {
        let before = json!({ "env": [{ "name": "a" }, { "name": "b" }] });
        let after = json!({ "env": [{ "name": "b" }, { "name": "a" }] });
        assert_eq!(
            paths(&before, &after),
            [row("env", Some("a, b"), Some("b, a"))]
        );
        assert!(paths(&before, &before).is_empty());
        let many = json!({ "list": (0..300).collect::<Vec<_>>() });
        let changes = between(&json!({}), &many, None, 200);
        assert_eq!((changes.found.len(), changes.total), (200, 300));
    }

    #[test]
    fn a_change_that_is_unseen_or_far_away_is_shown_where_it_is() {
        let pair = |before: &str, after: &str| told(Some(&json!(before)), Some(&json!(after)));
        let some = |before: &str, after: &str| (Some(before.to_owned()), Some(after.to_owned()));
        assert_eq!(
            pair("app:1", "app:1\u{200b}"),
            some("app:1", "app:1\\u{200b}")
        );
        assert_eq!(pair("a", "a\n"), some("a", "\"a\\n\""));
        assert_eq!(
            pair("a\u{200b}", "a\\u{200b}"),
            some("\"a\\u{200b}\"", "\"a\\\\u{200b}\"")
        );
        let long = "x".repeat(5000);
        let (before, after) = pair(&format!("{long}one"), &format!("{long}two"));
        let lead = "x".repeat(LEAD);
        assert_eq!(before, Some(format!("{CUT}{lead}one")));
        assert_eq!(after, Some(format!("{CUT}{lead}two")));
        let (before, _) = pair(&long, "y");
        assert_eq!(before.map(|text| text.chars().count()), Some(WINDOW + 1));
    }
}
