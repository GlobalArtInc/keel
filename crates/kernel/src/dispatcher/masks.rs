use std::collections::BTreeMap;
use std::fmt;
use std::sync::OnceLock;

use keel_sdk::KeelError;
use keel_sdk::system::ParamMasker;
use serde_json::Value;

use super::group;
use super::strip::Plan;
use crate::registry::Function;

pub const ERROR_UNAVAILABLE: &str = "keel.error.masker_unavailable";
pub const ERROR_FUNCTION: &str = "keel.error.function_not_found";

pub struct ParamsMask {
    plan: Plan,
    group_key: Option<String>,
}

impl ParamsMask {
    pub fn of(function: &Function) -> Self {
        let def = function.def();
        let descriptor = function.descriptor();
        Self {
            plan: Plan::of_params(descriptor),
            group_key: def
                .key()
                .filter(|_| group::accepts_groups(def, descriptor))
                .map(str::to_owned),
        }
    }

    pub fn apply(&self, params: &mut Value) {
        self.plan.mask_sent(params);
        if let (Some(key), Value::Object(object)) = (&self.group_key, params)
            && group::is_body(key, object)
        {
            group::mask(&self.plan, object);
        }
    }
}

#[derive(Default)]
pub struct MaskHandle {
    masks: OnceLock<BTreeMap<String, ParamsMask>>,
}

impl MaskHandle {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn fill<'a>(&self, functions: impl IntoIterator<Item = &'a Function>) {
        self.masks.get_or_init(|| {
            functions
                .into_iter()
                .map(|function| (function.name().to_owned(), ParamsMask::of(function)))
                .collect()
        });
    }

    pub fn is_filled(&self) -> bool {
        self.masks.get().is_some()
    }
}

impl ParamMasker for MaskHandle {
    fn mask(&self, func: &str, params: &mut Value) -> Result<(), KeelError> {
        let masks = self
            .masks
            .get()
            .ok_or_else(|| KeelError::unavailable(ERROR_UNAVAILABLE).param("function", func))?;
        let mask = masks
            .get(func)
            .ok_or_else(|| KeelError::not_found(ERROR_FUNCTION).param("function", func))?;
        mask.apply(params);
        Ok(())
    }
}

impl fmt::Debug for MaskHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MaskHandle")
            .field("filled", &self.is_filled())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use keel_types::ErrorCode;
    use serde_json::json;

    use super::*;

    #[test]
    fn an_unfilled_handle_answers_unavailable_and_reports_itself_as_such() {
        let handle = MaskHandle::new();
        assert!(!handle.is_filled());
        assert_eq!(format!("{handle:?}"), "MaskHandle { filled: false }");
        let mut params = json!({ "password": "hunter2" });
        let error = handle
            .mask("auth.login", &mut params)
            .expect_err("nothing is filled");
        assert_eq!(error.code(), ErrorCode::Unavailable);
        assert_eq!(error.key(), ERROR_UNAVAILABLE);
        assert_eq!(error.params()["function"], json!("auth.login"));
        assert_eq!(params["password"], json!("hunter2"));
        handle.fill([]);
        assert!(handle.is_filled());
        assert_eq!(format!("{handle:?}"), "MaskHandle { filled: true }");
        let missing = handle
            .mask("auth.login", &mut params)
            .expect_err("no such function");
        assert_eq!(missing.code(), ErrorCode::NotFound);
        assert_eq!(missing.key(), ERROR_FUNCTION);
    }
}
