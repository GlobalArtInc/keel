use keel::prelude::*;
use keel::sdk::serde_json;

pub(crate) fn written(error: &KeelError) -> String {
    if error.params().is_empty() {
        return error.key().to_owned();
    }
    format!("{} {}", error.key(), Value::Object(error.params().clone()))
}

pub(crate) fn read(text: &str) -> (&str, Value) {
    text.split_once(' ')
        .filter(|(key, _)| is_a_key(key))
        .and_then(|(key, params)| {
            let params: Value = serde_json::from_str(params).ok()?;
            params.is_object().then_some((key, params))
        })
        .unwrap_or((text, Value::Null))
}

fn is_a_key(text: &str) -> bool {
    text.contains('.')
        && text
            .bytes()
            .all(|byte| matches!(byte, b'a'..=b'z' | b'0'..=b'9' | b'_' | b'.'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_error_is_read_back_with_its_params_and_any_other_text_stays_as_it_is() {
        let error = KeelError::conflict("shop.error.full").param("name", "a {b} c");
        let text = written(&error);
        assert_eq!(
            read(&text),
            ("shop.error.full", json!({ "name": "a {b} c" }))
        );
        assert_eq!(
            written(&KeelError::conflict("shop.error.id")),
            "shop.error.id"
        );
        for plain in [
            "shop.error.id",
            "tar: {}",
            "exit status: 2",
            "shop.error.id {",
            "",
        ] {
            assert_eq!(read(plain), (plain, Value::Null), "{plain}");
        }
    }
}
