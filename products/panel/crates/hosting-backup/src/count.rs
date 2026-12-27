use std::cmp::Reverse;
use std::collections::BTreeSet;

use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::sea_orm::{
    ColumnTrait, EntityTrait, QueryFilter, QueryOrder, QuerySelect, Select, Set,
};
use keel::sdk::system::Caller;
use keel_host::api::Host;
use keel_system::backup::api::Copies;
use keel_system::notify::api::{Problems, Raise, Severity};

use crate::away::{Away, Places, SOURCE, begin, commit, settled};
use crate::plan::{Plan, Remote};
use crate::{STATE_ACTIVE, backup, run};

pub(crate) const PROBLEM: &str = "hosting.backup.problem.unsent";
const UNSENT_MAX: usize = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Moment {
    NewBackup,
    Hour,
}

pub(crate) struct Counted {
    pub(crate) removed: usize,
    pub(crate) is_waiting: bool,
}

#[derive(Clone, Copy, Debug)]
struct Held<'a> {
    id: &'a str,
    is_local: bool,
    away: Away,
    keep: Option<usize>,
    is_full: bool,
}

#[derive(Debug, Default, PartialEq, Eq)]
struct Verdict<'a> {
    archives: BTreeSet<&'a str>,
    unsent: BTreeSet<&'a str>,
    copies: BTreeSet<&'a str>,
}

struct Seen {
    newest_first: Vec<backup::Model>,
    places: Places,
    plan: Plan,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Surplus {
    pub(crate) copies: BTreeSet<String>,
    pub(crate) keep: usize,
}

#[derive(Default)]
struct Cleared {
    removed: BTreeSet<String>,
    unsent: Option<backup::Model>,
}

impl Held<'_> {
    fn is_whole_here(&self) -> bool {
        self.is_local && self.away != Away::Failed
    }

    fn is_there(&self) -> bool {
        self.away == Away::Stored
    }

    fn is_waiting(&self) -> bool {
        self.is_on_the_way() || (self.is_local && self.away == Away::Failed)
    }

    fn is_on_the_way(&self) -> bool {
        self.is_local && matches!(self.away, Away::Queued | Away::Sending)
    }
}

impl Seen {
    async fn now(db: &Db, copies: &dyn Copies, site: &str) -> Result<Self> {
        let rows = of_site(site).all(db).await?;
        let places = Places::of(&copies.of(db, SOURCE, &ids_of(&rows)).await?);
        Self::of(db, site, rows, places).await
    }

    async fn locked(tx: &Db, copies: &dyn Copies, site: &str) -> Result<Self> {
        let rows = of_site(site)
            .order_by_asc(backup::Column::Id)
            .lock_exclusive()
            .all(tx)
            .await?;
        let places = settled(tx, copies, &ids_of(&rows)).await?;
        Self::of(tx, site, rows, places).await
    }

    async fn of(db: &Db, site: &str, mut rows: Vec<backup::Model>, places: Places) -> Result<Self> {
        rows.retain(|row| row.state == STATE_ACTIVE);
        rows.sort_by_cached_key(|row| Reverse((row.created_at, row.id.clone())));
        Ok(Self {
            newest_first: rows,
            places,
            plan: Plan::of_site(db, site).await?,
        })
    }

    fn held(&self, removed: &BTreeSet<String>) -> Vec<Held<'_>> {
        self.newest_first
            .iter()
            .map(|row| Held {
                id: &row.id,
                is_local: row.local && !removed.contains(&row.id),
                away: self.places.of_backup(row),
                keep: row.keep_remote.and_then(|keep| usize::try_from(keep).ok()),
                is_full: !row.is_incomplete(),
            })
            .collect()
    }

    fn oldest_extra(
        &self,
        moment: Moment,
        removed: &BTreeSet<String>,
        tried: &BTreeSet<String>,
    ) -> Option<(backup::Model, bool)> {
        let held = self.held(removed);
        let verdict = weigh(&held, &self.plan, moment);
        let row =
            self.newest_first.iter().rev().find(|row| {
                verdict.archives.contains(row.id.as_str()) && !tried.contains(&row.id)
            })?;
        Some((row.clone(), verdict.unsent.contains(row.id.as_str())))
    }
}

fn of_site(site: &str) -> Select<backup::Entity> {
    backup::Entity::find().filter(backup::Column::SiteId.eq(site))
}

fn ids_of(rows: &[backup::Model]) -> Vec<String> {
    rows.iter().map(|row| row.id.clone()).collect()
}

fn weigh<'a>(newest_first: &[Held<'a>], plan: &Plan, moment: Moment) -> Verdict<'a> {
    let mut verdict = Verdict::default();
    if moment == Moment::Hour && plan.remote.is_none() {
        return verdict;
    }
    let here = newest_first.iter().filter(|row| row.is_local);
    let (whole, broken): (Vec<&Held<'a>>, Vec<&Held<'a>>) =
        here.partition(|row| row.is_whole_here());
    let extra = whole.get(plan.local..).unwrap_or_default();
    let that_are = |away: Away| extra.iter().filter(move |row| row.away == away);
    verdict
        .archives
        .extend(that_are(Away::Stored).map(|row| row.id));
    if moment == Moment::NewBackup {
        let room = UNSENT_MAX.saturating_sub(that_are(Away::Sending).count());
        verdict.unsent = that_are(Away::Queued)
            .chain(&broken)
            .skip(room)
            .map(|row| row.id)
            .collect();
        verdict
            .archives
            .extend(that_are(Away::Nowhere).map(|row| row.id));
        verdict.archives.extend(&verdict.unsent);
    }
    if let Some(keep) = in_force(newest_first, plan) {
        let stored = newest_first.iter().filter(|row| row.is_there());
        verdict.copies = stored.skip(keep).map(|row| row.id).collect();
    }
    let mut standing = newest_first
        .iter()
        .filter(|row| row.is_whole_here() || row.is_there());
    let newest = standing.clone().next();
    let newest_full = standing.find(|row| row.is_full);
    for kept in newest.into_iter().chain(newest_full) {
        if kept.is_there() {
            verdict.copies.remove(kept.id);
        } else {
            verdict.archives.remove(kept.id);
            verdict.unsent.remove(kept.id);
        }
    }
    verdict
}

fn in_force(newest_first: &[Held<'_>], plan: &Plan) -> Option<usize> {
    let Remote { keep, .. } = plan.remote.as_ref()?;
    let newest = newest_first.iter().find(|row| row.is_there())?;
    Some(newest.keep?.max(*keep))
}

pub(crate) async fn surplus(
    db: &Db,
    copies: &dyn Copies,
    site: &str,
    chosen: &BTreeSet<String>,
) -> Result<Option<Surplus>> {
    let seen = Seen::now(db, copies, site).await?;
    let nothing = BTreeSet::new();
    let held = seen.held(&nothing);
    Ok(surplus_among(held, &seen.plan, chosen))
}

fn surplus_among(
    mut held: Vec<Held<'_>>,
    plan: &Plan,
    chosen: &BTreeSet<String>,
) -> Option<Surplus> {
    for row in &mut held {
        if chosen.contains(row.id) || row.is_on_the_way() {
            row.away = Away::Stored;
        }
    }
    let extra = weigh(&held, plan, Moment::Hour).copies;
    let copies = chosen
        .iter()
        .filter(|id| extra.contains(id.as_str()))
        .cloned()
        .collect();
    let keep = in_force(&held, plan)?;
    Some(Surplus { copies, keep })
}

fn agreed(before: &Verdict<'_>, now: &Verdict<'_>) -> BTreeSet<String> {
    before
        .copies
        .intersection(&now.copies)
        .map(|id| (*id).to_owned())
        .collect()
}

pub(crate) async fn count<P>(
    call: &Call<P>,
    host: &Host<'_>,
    site: &str,
    moment: Moment,
) -> Result<Counted> {
    let db = call.db();
    let copies = call.require::<dyn Copies>()?;
    let mut cleared = Cleared::default();
    let outcome = clear(db, copies.as_ref(), host, site, moment, &mut cleared).await;
    let seen = Seen::now(db, copies.as_ref(), site).await?;
    let held = seen.held(&cleared.removed);
    let verdict = weigh(&held, &seen.plan, moment);
    let has_homeless = held.iter().any(|row| !row.is_local && !row.is_there());
    if has_homeless || !cleared.removed.is_empty() || !verdict.copies.is_empty() {
        let now = call.require::<dyn Clock>()?.now();
        let settling = Settling {
            site,
            moment,
            removed: &cleared.removed,
            before: &verdict,
        };
        settling.write_down(db, copies.as_ref(), now).await?;
    }
    if let Some(row) = &cleared.unsent {
        raise(call, row).await;
    }
    outcome?;
    Ok(Counted {
        removed: cleared.removed.len(),
        is_waiting: held.iter().any(Held::is_waiting),
    })
}

async fn clear(
    db: &Db,
    copies: &dyn Copies,
    host: &Host<'_>,
    site: &str,
    moment: Moment,
    cleared: &mut Cleared,
) -> Result<()> {
    let mut tried = BTreeSet::new();
    let mut outcome = Ok(());
    loop {
        let seen = Seen::now(db, copies, site).await?;
        let Some((row, is_unsent)) = seen.oldest_extra(moment, &cleared.removed, &tried) else {
            return outcome;
        };
        tried.insert(row.id.clone());
        match run::remove_archives(host, std::slice::from_ref(&row.file)).await {
            Ok(()) => {
                cleared.removed.insert(row.id.clone());
                if is_unsent {
                    cleared.unsent.get_or_insert(row);
                }
            }
            Err(error) => outcome = outcome.and(Err(error)),
        }
    }
}

struct Settling<'a> {
    site: &'a str,
    moment: Moment,
    removed: &'a BTreeSet<String>,
    before: &'a Verdict<'a>,
}

impl Settling<'_> {
    async fn write_down(self, db: &Db, copies: &dyn Copies, now: DateTime<Utc>) -> Result<()> {
        let tx = begin(db).await?;
        let seen = Seen::locked(&tx, copies, self.site).await?;
        let held = seen.held(self.removed);
        let surplus = agreed(self.before, &weigh(&held, &seen.plan, self.moment));
        let mut gone = Vec::new();
        let mut only_there = Vec::new();
        let mut only_here = Vec::new();
        for row in &held {
            let is_surplus = surplus.contains(row.id);
            match (row.is_local, row.is_there() && !is_surplus) {
                (false, false) => gone.push(row.id.to_owned()),
                (false, true) if self.removed.contains(row.id) => {
                    only_there.push(row.id.to_owned());
                }
                (true, false) if is_surplus => only_here.push(row.id.to_owned()),
                _ => {}
            }
        }
        let unwanted: Vec<String> = gone.iter().chain(&only_here).cloned().collect();
        copies.forget(&tx, SOURCE, &unwanted).await?;
        if !gone.is_empty() {
            backup::Entity::delete_many()
                .filter(backup::Column::Id.is_in(gone))
                .exec(&tx)
                .await?;
        }
        let moved = backup::ActiveModel {
            local: Set(false),
            updated_at: Set(now),
            ..Default::default()
        };
        let kept_here = backup::ActiveModel {
            storage_id: Set(None),
            updated_at: Set(now),
            ..Default::default()
        };
        for (change, ids) in [(moved, only_there), (kept_here, only_here)] {
            if ids.is_empty() {
                continue;
            }
            backup::Entity::update_many()
                .set(change)
                .filter(backup::Column::Id.is_in(ids))
                .exec(&tx)
                .await?;
        }
        commit(tx).await
    }
}

async fn raise<P>(call: &Call<P>, row: &backup::Model) {
    let raised = async {
        let caller = call.require::<dyn Caller>()?;
        let raise = Raise::new(PROBLEM, &row.site_id, Severity::Warning)
            .params(json!({ "domain": row.domain }))?
            .source(PROBLEM);
        Problems::raise(caller.as_ref(), raise).await
    };
    if let Err(error) = raised.await {
        tracing::error!(
            site = %row.site_id,
            error = %error,
            "a site backup was deleted before it reached its storage, and this could not be raised as a problem"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plan(local: usize, keep: Option<usize>) -> Plan {
        Plan {
            local,
            remote: keep.map(|keep| Remote {
                storage: "main".to_owned(),
                keep,
            }),
        }
    }

    fn backups(rows: &str) -> Vec<Held<'_>> {
        rows.split_whitespace()
            .map(|row| {
                let (id, place) = row.split_once(':').expect("an id and a place");
                let (away, keep) = place.split_once('/').unwrap_or((place, ""));
                let is_full = !away.starts_with('~');
                let away = away.trim_start_matches('~');
                Held {
                    id,
                    is_local: !away.starts_with('-'),
                    away: match away.trim_start_matches('-') {
                        "here" => Away::Nowhere,
                        "failed" => Away::Failed,
                        "queued" => Away::Queued,
                        "sending" => Away::Sending,
                        "stored" => Away::Stored,
                        other => panic!("{other} is no place"),
                    },
                    keep: keep.parse().ok(),
                    is_full,
                }
            })
            .collect()
    }

    fn said(ids: BTreeSet<&str>) -> String {
        ids.into_iter().collect::<Vec<_>>().join(" ")
    }

    #[test]
    fn a_new_backup_removes_what_is_extra_here_and_there_and_never_the_newest_whole_copy() {
        let table = [
            ("a:here b:here c:here", plan(2, None), ["c", "", ""]),
            (
                "a:stored/2 b:stored c:stored",
                plan(1, Some(2)),
                ["b c", "", "c"],
            ),
            ("a:queued b:stored", plan(0, Some(7)), ["b", "", ""]),
            ("a:queued b:-stored", plan(0, Some(7)), ["", "", ""]),
            (
                "a:queued b:queued c:queued d:queued e:queued",
                plan(1, Some(7)),
                ["d e", "d e", ""],
            ),
            (
                "a:queued b:queued c:sending",
                plan(0, Some(7)),
                ["b", "b", ""],
            ),
            (
                "a:sending b:sending c:sending",
                plan(0, Some(7)),
                ["", "", ""],
            ),
            (
                "a:failed b:queued c:queued",
                plan(0, Some(7)),
                ["a", "a", ""],
            ),
            ("a:failed b:here c:here", plan(2, Some(7)), ["", "", ""]),
            ("a:here b:queued", plan(0, Some(7)), ["", "", ""]),
            ("a:here b:here", plan(0, Some(7)), ["b", "", ""]),
            ("a:here b:-stored c:-stored", plan(1, None), ["", "", ""]),
            ("a:-stored/1 b:-stored", plan(1, Some(1)), ["", "", "b"]),
        ];
        for (rows, plan, expected) in table {
            let verdict = weigh(&backups(rows), &plan, Moment::NewBackup);
            let found = [verdict.archives, verdict.unsent, verdict.copies].map(said);
            assert_eq!(found, expected, "{rows} {plan:?}");
        }
    }

    #[test]
    fn the_newest_full_copy_stays_where_it_is_until_a_newer_full_one_stands() {
        let table = [
            (
                "a:~here b:~here c:~here d:here e:here",
                plan(2, None),
                ["c e", "", ""],
            ),
            (
                "n:here a:~here b:~here c:~here d:here",
                plan(2, None),
                ["b c d", "", ""],
            ),
            (
                "a:~-stored/1 b:~-stored c:~-stored d:-stored e:-stored",
                plan(1, Some(1)),
                ["", "", "b c e"],
            ),
            (
                "n:-stored/1 a:~-stored b:~-stored c:~-stored d:-stored",
                plan(1, Some(1)),
                ["", "", "a b c d"],
            ),
            ("a:~-stored/1 d:here", plan(0, Some(1)), ["", "", ""]),
            ("a:~stored/1 d:stored", plan(1, Some(1)), ["d", "", ""]),
            (
                "a:~queued b:~queued c:~queued d:queued",
                plan(0, Some(7)),
                ["c", "c", ""],
            ),
            ("a:~here b:~here c:~here", plan(1, None), ["b c", "", ""]),
        ];
        for (rows, plan, expected) in table {
            let verdict = weigh(&backups(rows), &plan, Moment::NewBackup);
            let found = [verdict.archives, verdict.unsent, verdict.copies].map(said);
            assert_eq!(found, expected, "{rows} {plan:?}");
        }
    }

    #[test]
    fn the_hourly_pass_finishes_what_was_sent_and_removes_nothing_else() {
        let rows = "a:queued b:stored/2 c:here d:queued e:failed f:sending g:stored h:-stored";
        let table = [
            (plan(1, Some(2)), ["b g", "", "h"]),
            (plan(3, Some(3)), ["g", "", ""]),
            (plan(1, None), ["", "", ""]),
        ];
        for (plan, expected) in table {
            let verdict = weigh(&backups(rows), &plan, Moment::Hour);
            let found = [verdict.archives, verdict.unsent, verdict.copies].map(said);
            assert_eq!(found, expected, "{plan:?}");
        }
    }

    #[test]
    fn a_smaller_number_counts_in_the_storage_from_the_first_new_copy_that_arrived() {
        let table = [
            ("a:-stored/3 b:-stored/3 c:-stored/3", 1, ""),
            ("n:queued/1 a:-stored/3 b:-stored/3 c:-stored/3", 1, ""),
            (
                "n:-stored/1 a:-stored/3 b:-stored/3 c:-stored/3",
                1,
                "a b c",
            ),
            ("a:-stored/1 b:-stored/1 c:-stored/1", 2, "c"),
            ("a:-stored b:-stored/1 c:-stored/1", 1, ""),
        ];
        for (rows, keep, expected) in table {
            for moment in [Moment::NewBackup, Moment::Hour] {
                let verdict = weigh(&backups(rows), &plan(1, Some(keep)), moment);
                assert_eq!(said(verdict.copies), expected, "{rows} {keep} {moment:?}");
            }
        }
    }

    #[test]
    fn a_copy_sent_by_hand_is_surplus_when_the_rule_would_delete_it_on_arrival() {
        let table = [
            ("a:-stored/2 b:-stored/2 c:failed", 2, "c", Some(("c", 2))),
            ("a:-stored/2 b:-stored/2 c:failed", 3, "c", Some(("", 3))),
            (
                "a:-stored/3 b:-stored c:-stored d:failed",
                1,
                "d",
                Some(("d", 3)),
            ),
            ("a:-stored/2 b:failed c:-stored", 2, "b", Some(("", 2))),
            ("a:queued/2 b:sending c:failed", 2, "c", Some(("c", 2))),
            ("a:failed/2 b:queued c:queued", 2, "a", Some(("", 2))),
            ("a:failed/1 b:-stored/3 c:-stored/3", 1, "a", Some(("", 1))),
            ("a:here/1 b:here/1 c:queued", 1, "a b", Some(("b", 1))),
            ("a:here b:here", 1, "a b", None),
            ("a:~-stored/1 b:~failed c:failed", 1, "b c", Some(("b", 1))),
        ];
        for (rows, keep, sent, expected) in table {
            let chosen: BTreeSet<String> = sent.split(' ').map(str::to_owned).collect();
            let found = surplus_among(backups(rows), &plan(1, Some(keep)), &chosen);
            let found = found.map(|surplus| {
                let copies: Vec<String> = surplus.copies.into_iter().collect();
                (copies.join(" "), surplus.keep)
            });
            let expected = expected.map(|(copies, keep)| (copies.to_owned(), keep));
            assert_eq!(found, expected, "{rows} {keep}");
        }
    }

    #[test]
    fn a_copy_is_forgotten_only_when_it_is_still_extra_under_the_lock() {
        let plan = plan(0, Some(1));
        let before = backups("b:-stored/1 a:-stored");
        let before = weigh(&before, &plan, Moment::Hour);
        for (rows, forgotten) in [
            ("b:-stored/1 a:-stored", vec!["a"]),
            ("a:-stored", vec![]),
            ("c:-stored/1 b:-stored a:-stored", vec!["a"]),
        ] {
            let now = backups(rows);
            let now = weigh(&now, &plan, Moment::Hour);
            assert_eq!(
                agreed(&before, &now).into_iter().collect::<Vec<_>>(),
                forgotten,
                "{rows}"
            );
        }
    }
}
