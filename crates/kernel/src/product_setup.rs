use std::collections::BTreeMap;
use std::sync::{Mutex, MutexGuard, PoisonError};

use chrono::{DateTime, Utc};
use keel_types::{CallError, Id};
use sea_orm::ConnectionTrait;
use serde::{Deserialize, Serialize};

use crate::kv;
use crate::products::{ProductsError, lock};

pub(crate) const KEY: &str = "product_setup";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Attempt {
    pub(crate) task: Id,
    pub(crate) at: DateTime<Utc>,
    pub(crate) by: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) pressed: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) error: Option<CallError>,
}

pub(crate) type Attempts = BTreeMap<String, Attempt>;

pub(crate) async fn attempts<C: ConnectionTrait>(db: &C) -> Result<Attempts, ProductsError> {
    match kv::get(db, KEY).await? {
        None => Ok(Attempts::new()),
        Some(value) => serde_json::from_value(value).map_err(unreadable),
    }
}

pub(crate) async fn locked<C: ConnectionTrait>(tx: &C) -> Result<Attempts, ProductsError> {
    lock(tx).await?;
    attempts(tx).await
}

pub(crate) async fn write<C: ConnectionTrait>(
    tx: &C,
    attempts: &Attempts,
) -> Result<(), ProductsError> {
    let value = serde_json::to_value(attempts).map_err(unreadable)?;
    kv::set(tx, KEY, &value).await?;
    Ok(())
}

pub(crate) async fn forget<C: ConnectionTrait>(tx: &C, id: &str) -> Result<(), ProductsError> {
    let mut attempts = locked(tx).await?;
    if attempts.remove(id).is_some() {
        write(tx, &attempts).await?;
    }
    Ok(())
}

fn unreadable(error: serde_json::Error) -> ProductsError {
    ProductsError::Stored {
        reason: format!("{KEY}: {error}"),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Step {
    pub(crate) done: u64,
    pub(crate) total: u64,
}

impl Step {
    pub(crate) fn current(self) -> u64 {
        (self.done + 1).min(self.total)
    }
}

#[derive(Default)]
pub(crate) struct Steps(Mutex<BTreeMap<Id, Step>>);

impl Steps {
    fn held(&self) -> MutexGuard<'_, BTreeMap<Id, Step>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn of(&self, task: Id) -> Option<Step> {
        self.held().get(&task).copied()
    }

    pub(crate) fn reach(&self, task: Id, step: Step) -> bool {
        self.held().insert(task, step) != Some(step)
    }

    pub(crate) fn finish(&self, task: Id) {
        self.held().remove(&task);
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn an_attempt_keeps_its_task_and_the_reason_it_stopped_and_reads_a_newer_record() {
        let stored = json!({
            "boxes": {
                "task": "01J9Q3W6B1R8N5X2K4T7M0V9A1",
                "at": "2026-12-28T10:00:00Z",
                "by": "alice",
                "error": { "code": "unavailable", "key": "host.error.download" },
                "later": true
            }
        });
        let attempts: Attempts = serde_json::from_value(stored).unwrap();
        assert_eq!(attempts["boxes"].by, "alice");
        assert_eq!(
            attempts["boxes"].error.as_ref().unwrap().key,
            "host.error.download"
        );
    }

    #[test]
    fn a_step_is_counted_from_one_and_never_passes_the_last() {
        let steps = Steps::default();
        let task = Id::generate();
        assert_eq!(steps.of(task), None);
        assert!(steps.reach(task, Step { done: 1, total: 5 }));
        assert!(!steps.reach(task, Step { done: 1, total: 5 }));
        assert_eq!(steps.of(task).map(Step::current), Some(2));
        assert_eq!(Step { done: 5, total: 5 }.current(), 5);
        steps.finish(task);
        assert_eq!(steps.of(task), None);
    }
}
