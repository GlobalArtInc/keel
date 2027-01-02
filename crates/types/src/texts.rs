use serde_json::{Map, Value};

pub const SHARED_PREFIX: &str = "keel";

const SHARED_DEPTHS: [usize; 3] = [2, 1, 3];
const ENTITY_DEPTH: usize = 3;
const MEMBER_KINDS: [&str; 7] = [
    "action", "band", "chart", "column", "confirm", "done", "page",
];
const TITLE_TAIL: &str = "title";

pub fn shared_keys(key: &str) -> Vec<String> {
    let segments: Vec<&str> = key.split('.').collect();
    SHARED_DEPTHS
        .into_iter()
        .filter(|&depth| segments.len() > depth && owns_depth(&segments, depth))
        .map(|depth| format!("{SHARED_PREFIX}.{}", segments[depth..].join(".")))
        .filter(|shared| shared != key)
        .collect()
}

pub fn is_key(text: &str) -> bool {
    text.contains('.')
        && !text.contains(char::is_whitespace)
        && text.split('.').all(|segment| !segment.is_empty())
}

pub fn unfilled(dictionary: &str, key: &str, params: &Map<String, Value>) -> Option<Vec<String>> {
    let messages: Value = serde_json::from_str(dictionary).ok()?;
    let mut rest = text_of(messages.as_object()?, key)?;
    let mut missing = Vec::new();
    while let Some((_, after)) = rest.split_once('{') {
        rest = after;
        if let Some((name, _)) = after.split_once('}')
            && is_placeholder(name)
            && !params.contains_key(name)
        {
            missing.push(name.to_owned());
        }
    }
    Some(missing)
}

fn text_of<'a>(messages: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    if let Some(Value::String(text)) = messages.get(key) {
        return Some(text);
    }
    key.match_indices('.').find_map(|(at, _)| {
        let child = messages.get(&key[..at])?.as_object()?;
        text_of(child, &key[at + 1..])
    })
}

pub fn is_placeholder(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|first| first.is_ascii_alphabetic() || first == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn owns_depth(segments: &[&str], depth: usize) -> bool {
    depth < ENTITY_DEPTH
        || (!MEMBER_KINDS.contains(&segments[2]) && segments[depth..] != [TITLE_TAIL])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_placeholders_a_text_still_asks_for_are_named() {
        let dictionary = r#"{"a": {"b": "{one} and {two}, not {3} or { four }", "c.d": "plain"}}"#;
        let given = Map::from_iter([("one".to_owned(), Value::from(1))]);
        assert_eq!(
            unfilled(dictionary, "a.b", &given),
            Some(vec!["two".to_owned()])
        );
        assert_eq!(unfilled(dictionary, "a.c.d", &Map::new()), Some(Vec::new()));
        assert_eq!(unfilled(dictionary, "a.e", &Map::new()), None);
        assert_eq!(unfilled(dictionary, "a", &Map::new()), None);
    }

    #[test]
    fn the_shared_keys_of_a_key_are_those_the_shell_asks_for() {
        let cases: [(&str, &[&str]); 19] = [
            ("bare", &[]),
            ("title", &[]),
            ("note.title", &["keel.title"]),
            ("note.column.title", &["keel.title", "keel.column.title"]),
            (
                "dns.zone.column.name",
                &["keel.column.name", "keel.zone.column.name"],
            ),
            (
                "shop.order.line.action.delete",
                &[
                    "keel.line.action.delete",
                    "keel.order.line.action.delete",
                    "keel.action.delete",
                ],
            ),
            (
                "shop.order.line.name",
                &["keel.line.name", "keel.order.line.name", "keel.name"],
            ),
            (
                "shop.order.line.title",
                &["keel.line.title", "keel.order.line.title"],
            ),
            ("a.b.action.x", &["keel.action.x", "keel.b.action.x"]),
            ("a.b.band.x", &["keel.band.x", "keel.b.band.x"]),
            ("a.b.chart.x", &["keel.chart.x", "keel.b.chart.x"]),
            ("a.b.column.x", &["keel.column.x", "keel.b.column.x"]),
            ("a.b.confirm.x", &["keel.confirm.x", "keel.b.confirm.x"]),
            ("a.b.done.x", &["keel.done.x", "keel.b.done.x"]),
            ("a.b.page.x", &["keel.page.x", "keel.b.page.x"]),
            (
                "a.b.c.d.name",
                &["keel.c.d.name", "keel.b.c.d.name", "keel.d.name"],
            ),
            ("keel.column.id", &["keel.id"]),
            ("keel.page.main", &["keel.main"]),
            ("keel.account.kind", &["keel.kind"]),
        ];
        for (key, shared) in cases {
            assert_eq!(shared_keys(key), shared, "{key}");
        }
    }
}
