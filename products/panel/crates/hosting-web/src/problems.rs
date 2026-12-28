use std::collections::BTreeMap;
use std::sync::{Mutex, MutexGuard, PoisonError};

use keel::prelude::*;
use keel::sdk::sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder};
use keel_system::notify::api::{ProblemSource, Raise, Severity};

use crate::host::{DETACHED, Renderer, Turn};
use crate::links::Target;
use crate::site;

const OUTDATED: &str = "hosting.site.outdated";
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
struct Refused {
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
pub(crate) struct Marks(Mutex<Seen>);

impl Marks {
    fn seen(&self) -> MutexGuard<'_, Seen> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn mark(&self, site: &str, reason: &str) {
        self.seen()
            .reasons
            .insert(site.to_owned(), reason.to_owned());
    }

    pub(crate) fn marked(&self, site: &str) -> bool {
        self.seen().reasons.contains_key(site)
    }

    pub(crate) fn clear(&self, site: &str) {
        self.seen().reasons.remove(site);
    }

    pub(crate) fn tried(&self) {
        self.seen().tried = true;
    }

    pub(crate) fn reasons(&self) -> Result<BTreeMap<String, String>> {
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

pub(crate) fn links(renderer: Arc<Renderer>) -> ProblemSource {
    ProblemSource::new(LINK, move |db| {
        let renderer = Arc::clone(&renderer);
        async move {
            let refused = renderer.refused_links(&db).await?;
            refused
                .into_iter()
                .map(|(row, user, link)| {
                    let key = match link.target {
                        Target::Own => LINK,
                        Target::Foreign => LINK_FOREIGN,
                        Target::Unseen => LINK_UNSEEN,
                    };
                    Raise::new(key, &row.id, Severity::Critical).params(Refused {
                        domain: row.domain,
                        path: link.path,
                        user,
                    })
                })
                .collect()
        }
    })
}

pub(crate) async fn rows(db: &Db, marked: &BTreeMap<String, String>) -> Result<Vec<site::Model>> {
    if marked.is_empty() {
        return Ok(Vec::new());
    }
    Ok(site::Entity::find()
        .filter(site::Column::Id.is_in(marked.keys().cloned()))
        .filter(site::Column::Suspended.eq(false))
        .order_by_asc(site::Column::Domain)
        .all(db)
        .await?)
}

async fn raises(db: &Db, mut reasons: BTreeMap<String, String>) -> Result<Vec<Raise>> {
    let rows = rows(db, &reasons).await?;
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
        let marks = Marks::default();
        marks.mark("one", "refused");
        assert_eq!(marks.reasons().unwrap_err().key(), DETACHED);
        marks.tried();
        assert_eq!(marks.reasons().unwrap()["one"], "refused");
        marks.clear("one");
        assert!(marks.reasons().unwrap().is_empty());
    }
}
