use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Mutex, MutexGuard, PoisonError};

use keel::prelude::*;
use keel::sdk::sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder};
use keel::types::way::{Refused, Target};
use keel_system::notify::api::{ProblemSource, Problems, Raise, Severity};

use crate::host::{DETACHED, Effects, Renderer, Turn, unlooked};
use crate::site;

pub(crate) const OUTDATED: &str = "hosting.site.outdated";
const STUCK: &str = "hosting.site.stuck";
const LINK: &str = "hosting.site.link";
const LINK_FOREIGN: &str = "hosting.site.link_foreign";
const LINK_UNSEEN: &str = "hosting.site.link_unseen";

#[derive(Serialize)]
#[serde(crate = "keel::sdk::serde")]
struct Left {
    domain: String,
    error: String,
}

#[derive(Serialize)]
#[serde(crate = "keel::sdk::serde")]
struct Unfollowed {
    domain: String,
    path: String,
    user: String,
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

    pub(crate) fn clear(&self, site: &str) -> bool {
        self.seen().reasons.remove(site).is_some()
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

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Watch {
    Off,
    Due,
    On,
}

#[derive(Default)]
pub(crate) struct Watched(Mutex<BTreeMap<String, Watch>>);

impl Watched {
    fn sites(&self) -> MutexGuard<'_, BTreeMap<String, Watch>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn set(&self, site: &str, watch: Watch) {
        self.sites().insert(site.to_owned(), watch);
    }

    pub(crate) fn forget(&self, site: &str) {
        self.sites().remove(site);
    }

    pub(crate) fn of(&self, site: &str) -> Option<Watch> {
        self.sites().get(site).copied()
    }

    fn all(&self) -> BTreeMap<String, Watch> {
        self.sites().clone()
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

pub(crate) fn links(renderer: Arc<Renderer>) -> ProblemSource {
    ProblemSource::new(LINK, move |db| {
        let renderer = Arc::clone(&renderer);
        async move { unfollowed(&db, renderer.attached()?).await }
    })
}

async fn unfollowed(db: &Db, effects: &Effects) -> Result<Vec<Raise>> {
    let open = Problems::open(db, LINK).await?;
    let watched = effects.links().all();
    let unknown = open
        .iter()
        .map(|problem| &problem.subject)
        .filter(|site| !watched.contains_key(*site));
    let ids: BTreeSet<&String> = watched
        .iter()
        .filter(|(_, watch)| **watch != Watch::Off)
        .map(|(site, _)| site)
        .chain(unknown)
        .collect();
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let rows = site::Entity::find()
        .filter(site::Column::Id.is_in(ids))
        .filter(site::Column::Suspended.eq(false))
        .filter(site::Column::State.ne(site::STATE_REMOVING))
        .order_by_asc(site::Column::Domain)
        .all(db)
        .await?;
    let mut raises = Vec::new();
    for row in rows {
        if watched.contains_key(&row.id) {
            match effects.look(db, &row).await {
                Ok(Some((user, link))) => {
                    raises.push(refusal(row, user, link)?);
                    continue;
                }
                Ok(None) => continue,
                Err(error) => unlooked(&row, &error),
            }
        }
        for problem in open.iter().filter(|problem| problem.subject == row.id) {
            raises.push(
                Raise::new(&problem.key, &problem.subject, problem.severity)
                    .params(&problem.params)?,
            );
        }
    }
    Ok(raises)
}

fn refusal(row: site::Model, user: String, link: Refused) -> Result<Raise> {
    let key = match link.target {
        Target::Own => LINK,
        Target::Foreign => LINK_FOREIGN,
        Target::Unseen => LINK_UNSEEN,
    };
    Raise::new(key, &row.id, Severity::Critical).params(Unfollowed {
        domain: row.domain,
        path: link.path,
        user,
    })
}

async fn raises(db: &Db, mut reasons: BTreeMap<String, String>) -> Result<Vec<Raise>> {
    if reasons.is_empty() {
        return Ok(Vec::new());
    }
    let rows = site::Entity::find()
        .filter(site::Column::Id.is_in(reasons.keys().cloned()))
        .filter(site::Column::State.ne(site::STATE_REMOVING))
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
