use std::collections::{BTreeMap, BTreeSet};

use keel::prelude::*;
use keel::sdk::sea_orm::{ColumnTrait, EntityTrait, QueryFilter};

use crate::{KEEP_DEFAULT, rule, schedule};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Remote {
    pub(crate) storage: String,
    pub(crate) keep: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Plan {
    pub(crate) local: usize,
    pub(crate) remote: Option<Remote>,
}

impl Remote {
    fn of(storage: Option<&str>, keep: i32) -> Option<Self> {
        let keep = usize::try_from(keep).ok().filter(|keep| *keep > 0)?;
        Some(Self {
            storage: storage?.to_owned(),
            keep,
        })
    }
}

impl Plan {
    pub(crate) fn of(rule: Option<&rule::Model>, exception: Option<&schedule::Model>) -> Self {
        let ruled = rule
            .filter(|rule| rule.enabled)
            .and_then(|rule| Remote::of(rule.storage_id.as_deref(), rule.keep_remote));
        let (local, remote) = match (exception, rule) {
            (Some(site), _) if site.is_off() => (own(site).max(KEEP_DEFAULT), None),
            (Some(site), _) => {
                let remote = match site.keep_remote {
                    Some(keep) => Remote::of(site.storage_id.as_deref(), keep),
                    None => ruled,
                };
                (own(site), remote)
            }
            (None, Some(rule)) if rule.enabled => (counted(rule.keep_local), ruled),
            (None, Some(rule)) => (counted(rule.keep_local).max(KEEP_DEFAULT), None),
            (None, None) => (KEEP_DEFAULT, None),
        };
        let least = usize::from(remote.is_none());
        Self {
            local: local.max(least),
            remote,
        }
    }

    pub(crate) async fn of_site(db: &Db, site: &str) -> Result<Self> {
        let rule = rule::of_sites().one(db).await?;
        let exception = schedule::Entity::find()
            .filter(schedule::Column::SiteId.eq(site))
            .one(db)
            .await?;
        Ok(Self::of(rule.as_ref(), exception.as_ref()))
    }

    pub(crate) async fn of_server(db: &Db, server: &str) -> Result<Self> {
        let rule = rule::of_server(server).one(db).await?;
        Ok(Self::of(rule.as_ref(), None))
    }

    pub(crate) fn storage(self) -> Option<String> {
        self.remote.map(|remote| remote.storage)
    }
}

pub(crate) async fn storages_of(
    db: &Db,
    sites: &BTreeSet<&str>,
) -> Result<BTreeMap<String, String>> {
    if sites.is_empty() {
        return Ok(BTreeMap::new());
    }
    let rule = rule::of_sites().one(db).await?;
    let exceptions = schedule::Entity::find()
        .filter(schedule::Column::SiteId.is_in(sites.iter().copied()))
        .all(db)
        .await?;
    Ok(sites
        .iter()
        .filter_map(|site| {
            let own = exceptions.iter().find(|own| own.site_id == *site);
            let storage = Plan::of(rule.as_ref(), own).storage()?;
            Some(((*site).to_owned(), storage))
        })
        .collect())
}

fn own(site: &schedule::Model) -> usize {
    counted(site.keep_local.unwrap_or(site.keep))
}

fn counted(keep: i32) -> usize {
    usize::try_from(keep).unwrap_or(KEEP_DEFAULT)
}

#[cfg(test)]
mod tests {
    use keel::sdk::chrono::{DateTime, Utc};

    use super::*;
    use crate::schedule::{OFF, OWN};

    type Ruled<'a> = Option<(bool, i32, i32, Option<&'a str>)>;
    type Own<'a> = Option<(&'a str, Option<i32>, Option<i32>, Option<&'a str>)>;

    fn planned(ruled: Ruled<'_>, own: Own<'_>) -> Plan {
        let now = DateTime::<Utc>::UNIX_EPOCH;
        let rule = ruled.map(|(enabled, keep_local, keep_remote, storage)| rule::Model {
            id: "r1".to_owned(),
            scope: rule::SITES.to_owned(),
            server_id: None,
            enabled,
            schedule: "0 3 * * *".to_owned(),
            keep_local,
            keep_remote,
            storage_id: storage.map(str::to_owned),
            next_at: now,
            every: None,
            names: None,
            error: None,
            error_params: None,
            error_at: None,
            created_at: now,
            updated_at: now,
        });
        let exception = own.map(|(mode, keep_local, keep_remote, storage)| schedule::Model {
            id: "e1".to_owned(),
            account_id: "a1".to_owned(),
            site_id: "s1".to_owned(),
            domain: "a.example".to_owned(),
            schedule: "0 5 * * *".to_owned(),
            keep: 9,
            next_at: now,
            mode: mode.to_owned(),
            keep_local,
            keep_remote,
            storage_id: storage.map(str::to_owned),
            created_at: now,
            updated_at: now,
        });
        Plan::of(rule.as_ref(), exception.as_ref())
    }

    fn kept(local: usize, remote: Option<(&str, usize)>) -> Plan {
        Plan {
            local,
            remote: remote.map(|(storage, keep)| Remote {
                storage: storage.to_owned(),
                keep,
            }),
        }
    }

    #[test]
    fn the_plan_of_a_site_is_its_exception_over_the_rule_over_what_was_kept_before_there_was_one() {
        let main = Some((true, 3, 14, Some("main")));
        let bare = Some((true, 3, 0, None));
        let paused = Some((false, 3, 14, Some("main")));
        let away = Some((true, 0, 14, Some("main")));
        let roomy = Some((false, 20, 14, Some("main")));
        let table = [
            (None, None, kept(KEEP_DEFAULT, None)),
            (paused, None, kept(KEEP_DEFAULT, None)),
            (roomy, None, kept(20, None)),
            (bare, None, kept(3, None)),
            (main, None, kept(3, Some(("main", 14)))),
            (away, None, kept(0, Some(("main", 14)))),
            (Some((true, 3, 0, Some("main"))), None, kept(3, None)),
            (None, Some((OWN, None, None, None)), kept(9, None)),
            (paused, Some((OWN, None, None, None)), kept(9, None)),
            (bare, Some((OWN, None, None, None)), kept(9, None)),
            (
                main,
                Some((OWN, None, None, None)),
                kept(9, Some(("main", 14))),
            ),
            (
                main,
                Some((OWN, Some(2), None, None)),
                kept(2, Some(("main", 14))),
            ),
            (main, Some((OWN, Some(2), Some(0), None)), kept(2, None)),
            (
                main,
                Some((OWN, Some(2), Some(0), Some("other"))),
                kept(2, None),
            ),
            (
                main,
                Some((OWN, Some(0), Some(5), Some("other"))),
                kept(0, Some(("other", 5))),
            ),
            (
                paused,
                Some((OWN, None, Some(5), Some("other"))),
                kept(9, Some(("other", 5))),
            ),
            (main, Some((OWN, Some(0), Some(0), None)), kept(1, None)),
            (paused, Some((OWN, Some(0), None, None)), kept(1, None)),
            (None, Some((OFF, None, None, None)), kept(9, None)),
            (
                main,
                Some((OFF, Some(2), Some(5), Some("other"))),
                kept(KEEP_DEFAULT, None),
            ),
        ];
        for (rule, own, plan) in table {
            assert_eq!(planned(rule, own), plan, "{rule:?} {own:?}");
        }
        assert_eq!(planned(main, None).storage().as_deref(), Some("main"));
        assert_eq!(planned(bare, None).storage(), None);
        assert_eq!(planned(main, Some((OFF, None, None, None))).storage(), None);
    }
}
