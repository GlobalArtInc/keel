use keel::prelude::*;
use keel::sdk::serde_json::Map;
use keel::sdk::system::Texts;
use keel_containers_core::api::Reason;

#[derive(Clone, Debug, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "ContainersAppMessage")]
pub(crate) struct Message {
    pub(crate) key: String,
    pub(crate) params: Map<String, Value>,
    pub(crate) text: String,
}

impl Message {
    pub(crate) fn of(reason: Reason, texts: &dyn Texts, lang: &str) -> Self {
        Self {
            text: reason.spoken(texts, lang),
            key: reason.key,
            params: reason.params,
        }
    }

    pub(crate) fn told(error: &KeelError, texts: &dyn Texts, lang: &str) -> Self {
        Self::of(reason_of(error), texts, lang)
    }
}

pub(crate) fn reason_of(error: &KeelError) -> Reason {
    let answer = error.to_call_error();
    let field = answer.fields.into_iter().next();
    match field.and_then(|field| Some((field.key?, field.params))) {
        Some((key, params)) => Reason { key, params },
        None => Reason {
            key: answer.key,
            params: answer.params,
        },
    }
}

pub(crate) fn conflict(reason: &Reason) -> KeelError {
    reason
        .params
        .iter()
        .fold(KeelError::conflict(&reason.key), |error, (name, value)| {
            error.param(name.as_str(), value.clone())
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reason_is_that_of_the_field_when_a_refusal_is_about_one() {
        let taken =
            || KeelError::conflict("hosting.site.error.exists").param("domain", "a.example");
        let about_a_field = taken().field("domain").to_call_error();
        let passed_on = KeelError::with_key(about_a_field.code, about_a_field.key);
        let passed_on = passed_on.fields(about_a_field.fields);
        for error in [taken(), taken().field("domain"), passed_on] {
            let reason = reason_of(&error);
            assert_eq!(reason.key, "hosting.site.error.exists");
            assert_eq!(reason.params["domain"], json!("a.example"));
        }
    }
}
