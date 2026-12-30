use std::collections::BTreeMap;
use std::sync::OnceLock;

use keel_sdk::KeelError;
use keel_sdk::system::TaskGate;
use keel_types::Principal;

use super::guards::{self, Terms};
use super::masks::ERROR_FUNCTION;
use crate::registry::Function;

pub const ERROR_UNAVAILABLE: &str = "keel.error.task_gate_unavailable";

#[derive(Debug, Default)]
pub struct GateHandle {
    terms: OnceLock<BTreeMap<String, Terms>>,
}

impl GateHandle {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn fill<'a>(&self, functions: impl IntoIterator<Item = &'a Function>) {
        self.terms.get_or_init(|| {
            functions
                .into_iter()
                .map(|function| (function.name().to_owned(), Terms::of(function.def())))
                .collect()
        });
    }
}

impl TaskGate for GateHandle {
    fn admits(&self, func: &str, principal: &Principal) -> Result<(), KeelError> {
        if !principal.is_assistant() {
            return Ok(());
        }
        let terms = self
            .terms
            .get()
            .ok_or_else(|| KeelError::unavailable(ERROR_UNAVAILABLE).param("function", func))?
            .get(func)
            .ok_or_else(|| KeelError::not_found(ERROR_FUNCTION).param("function", func))?;
        guards::scope_of(func, *terms, principal)
    }
}

#[cfg(test)]
mod tests {
    use keel_types::{AssistantScope, ErrorCode, Id, Level, Scope, Via};

    use super::*;

    #[test]
    fn a_task_of_an_assistant_waits_for_the_functions_and_any_other_is_never_asked_about() {
        let handle = GateHandle::new();
        let person = Principal {
            id: Id::generate(),
            login: "a1".into(),
            level: Level::User,
            account_id: Id::ROOT_ACCOUNT,
            role: "user".into(),
            actor: None,
            scope: Scope::Full,
            assistant: None,
            via: Via::Http,
            external_id: None,
            origin: None,
            lang: "en".into(),
            grants: BTreeMap::new(),
        };
        let assistant = Principal {
            assistant: Some(AssistantScope {
                token: Id::generate(),
                change: true,
                remove: true,
            }),
            scope: Scope::Functions(vec!["dns.zone.settle".into()]),
            ..person.clone()
        };
        handle.admits("dns.zone.settle", &person).unwrap();
        let unfilled = handle.admits("dns.zone.settle", &assistant).unwrap_err();
        assert_eq!(unfilled.code(), ErrorCode::Unavailable);
        assert_eq!(unfilled.key(), ERROR_UNAVAILABLE);
        handle.fill([]);
        handle.admits("dns.zone.settle", &person).unwrap();
        let missing = handle.admits("dns.zone.settle", &assistant).unwrap_err();
        assert_eq!(missing.code(), ErrorCode::NotFound);
        assert_eq!(missing.key(), ERROR_FUNCTION);
        assert_eq!(missing.params()["function"], "dns.zone.settle");
    }
}
