use std::collections::BTreeMap;
use std::sync::{Mutex, MutexGuard, PoisonError};

use keel::prelude::*;
use keel::sdk::sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder};
use keel_system::notify::api::{ProblemSource, Raise, Severity};

use crate::host::{DETACHED, Turn};
use crate::site;

pub(crate) const OUTDATED: &str = "hosting.site.outdated";
const STUCK: &str = "hosting.site.stuck";

#[derive(Serialize)]
#[serde(crate = "keel::sdk::serde")]
struct Left {
    domain: String,
    error: String,
}

#[derive(Default)]
struct Seen {
    tried: bool,
    reasons: BTreeMap<String, String>,
}

#[derive(Default)]
pub(crate) struct Outdated(Mutex<Seen>);

impl Outdated {
    fn seen(&self) -> MutexGuard<'_, Seen> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn mark(&self, site: &str, reason: String) {
        self.seen().reasons.insert(site.to_owned(), reason);
    }

    pub(crate) fn clear(&self, site: &str) {
        self.seen().reasons.remove(site);
    }

    pub(crate) fn tried(&self) {
        self.seen().tried = true;
    }

    fn reasons(&self) -> Result<BTreeMap<String, String>> {
        let seen = self.seen();
        if seen.tried {
            Ok(seen.reasons.clone())
        } else {
            Err(KeelError::unavailable(DETACHED))
        }
    }
}

pub(crate) fn source(turn: Turn) -> ProblemSource {
    ProblemSource::new(OUTDATED, move |db| {
        let turn = Arc::clone(&turn);
        async move { raises(&db, turn.outdated().reasons()?).await }
    })
}

pub(crate) fn stuck() -> ProblemSource {
    ProblemSource::new(STUCK, |db| async move {
        site::Entity::find()
            .filter(site::Column::State.eq(site::STATE_REMOVING))
            .filter(site::Column::Error.is_not_null())
            .order_by_asc(site::Column::Domain)
            .all(&db)
            .await?
            .into_iter()
            .map(|row| {
                Raise::new(STUCK, &row.id, Severity::Critical).params(Left {
                    domain: row.domain,
                    error: row.error.unwrap_or_default(),
                })
            })
            .collect()
    })
}

async fn raises(db: &Db, mut reasons: BTreeMap<String, String>) -> Result<Vec<Raise>> {
    if reasons.is_empty() {
        return Ok(Vec::new());
    }
    let rows = site::Entity::find()
        .filter(site::Column::Id.is_in(reasons.keys().cloned()))
        .order_by_asc(site::Column::Domain)
        .all(db)
        .await?;
    rows.into_iter()
        .map(|row| {
            Raise::new(OUTDATED, &row.id, Severity::Critical).params(Left {
                error: reasons.remove(&row.id).unwrap_or_default(),
                domain: row.domain,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_is_reported_before_the_first_pass_so_the_open_problems_stand() {
        let outdated = Outdated::default();
        outdated.mark("one", "refused".to_owned());
        assert_eq!(outdated.reasons().unwrap_err().key(), DETACHED);
        outdated.tried();
        assert_eq!(outdated.reasons().unwrap()["one"], "refused");
        outdated.clear("one");
        assert!(outdated.reasons().unwrap().is_empty());
    }
}
