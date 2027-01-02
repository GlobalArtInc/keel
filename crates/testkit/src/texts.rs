use keel_types::is_placeholder;
use serde_json::{Map, Value};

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
}
