use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use keel::prelude::{AgentAccess, AgentOpError};
use tokio::sync::Mutex as Lock;

use super::held;
use crate::errors::POLICY;

type Object = (String, String);

#[derive(Default)]
pub(super) struct Locks {
    host: Arc<Lock<()>>,
    objects: Mutex<BTreeMap<Object, Arc<Lock<()>>>>,
}

impl Locks {
    pub(super) fn of(
        &self,
        class: &str,
        access: AgentAccess,
    ) -> Result<Option<Arc<Lock<()>>>, AgentOpError> {
        Ok(match access {
            AgentAccess::Read => None,
            AgentAccess::Host => Some(Arc::clone(&self.host)),
            AgentAccess::Object(key) => {
                let mut objects = held(&self.objects);
                let lock = objects.entry((class.to_owned(), key)).or_default();
                Some(Arc::clone(lock))
            }
            AgentAccess::Home(home) => {
                return Err(AgentOpError::new(
                    POLICY,
                    format!("the policy class {class} names no {} root", home.root()),
                ));
            }
        })
    }
}
