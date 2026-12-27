use std::collections::BTreeSet;

use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder, QuerySelect, Set};
use keel::sdk::system::Caller;
use keel_host::api::Host;
use keel_system::backup::api::Copies;
use keel_system::notify::api::{Problems, Raise, Severity};

use crate::away::{Away, Places, SOURCE, begin, commit, settled};
use crate::plan::Plan;
use crate::{STATE_ACTIVE, backup, run};

pub(crate) const PROBLEM: &str = "hosting.backup.problem.unsent";
const UNSENT_MAX: usize = 2;

pub(crate) struct Counted {
    pub(crate) removed: usize,
    pub(crate) is_waiting: bool,
}

#[derive(Clone, Copy, Debug)]
struct Held<'a> {
    id: &'a str,
    is_local: bool,
    away: Away,
}

#[derive(Debug, Default, PartialEq, Eq)]
struct Verdict<'a> {
    archives: BTreeSet<&'a str>,
    unsent: BTreeSet<&'a str>,
    copies: BTreeSet<&'a str>,
}

impl Held<'_> {
    fn is_whole_here(&self) -> bool {
        self.is_local && self.away != Away::Failed
    }
}

fn weigh<'a>(newest_first: &[Held<'a>], plan: &Plan) -> Verdict<'a> {
    let mut verdict = Verdict::default();
    let Plan::Kept { local, remote } = plan else {
        return verdict;
    };
    let mut held_back = 0;
    for row in newest_first.iter().filter(|row| row.is_local).skip(*local) {
        match row.away {
            Away::Stored | Away::Nowhere => {
                verdict.archives.insert(row.id);
            }
            Away::Waiting | Away::Failed if held_back < UNSENT_MAX => held_back += 1,
            Away::Waiting | Away::Failed => {
                verdict.archives.insert(row.id);
                verdict.unsent.insert(row.id);
            }
        }
    }
    if let Some(remote) = remote {
        let stored = newest_first.iter().filter(|row| row.away == Away::Stored);
        verdict.copies = stored.skip(remote.keep).map(|row| row.id).collect();
    }
    let stays = newest_first.iter().any(|row| {
        (row.is_whole_here() && !verdict.archives.contains(row.id))
            || (row.away == Away::Stored && !verdict.copies.contains(row.id))
    });
    if !stays && let Some(last) = newest_first.iter().find(|row| row.is_whole_here()) {
        verdict.archives.remove(last.id);
        verdict.unsent.remove(last.id);
    }
    verdict
}

pub(crate) async fn count<P>(call: &Call<P>, host: &Host<'_>, site: &str) -> Result<Counted> {
    let db = call.db();
    let copies = call.require::<dyn Copies>()?;
    let plan = Plan::of_site(db, site).await?;
    let rows = backup::Entity::find()
        .filter(backup::Column::SiteId.eq(site))
        .filter(backup::Column::State.eq(STATE_ACTIVE))
        .order_by_desc(backup::Column::CreatedAt)
        .order_by_desc(backup::Column::Id)
        .all(db)
        .await?;
    let ids: Vec<String> = rows.iter().map(|row| row.id.clone()).collect();
    let places = Places::of(&copies.of(db, SOURCE, &ids).await?);
    let held: Vec<Held<'_>> = rows
        .iter()
        .map(|row| Held {
            id: &row.id,
            is_local: row.local,
            away: places.of_backup(row),
        })
        .collect();
    let verdict = weigh(&held, &plan);
    let mut outcome = Ok(());
    let mut removed = BTreeSet::new();
    for row in &rows {
        if !verdict.archives.contains(row.id.as_str()) {
            continue;
        }
        match run::remove_archives(host, std::slice::from_ref(&row.file)).await {
            Ok(()) => {
                removed.insert(row.id.as_str());
            }
            Err(error) => outcome = outcome.and(Err(error)),
        }
    }
    let homeless = held
        .iter()
        .filter(|row| !row.is_local && row.away != Away::Stored)
        .map(|row| row.id);
    let touched: BTreeSet<&str> = homeless
        .chain(removed.iter().copied())
        .chain(verdict.copies.iter().copied())
        .collect();
    if !touched.is_empty() {
        let now = call.require::<dyn Clock>()?.now();
        write_down(
            db,
            copies.as_ref(),
            now,
            &touched,
            &removed,
            &verdict.copies,
        )
        .await?;
    }
    if let Some(row) = rows
        .iter()
        .find(|row| verdict.unsent.contains(row.id.as_str()) && removed.contains(row.id.as_str()))
    {
        raise(call, row).await;
    }
    outcome?;
    Ok(Counted {
        removed: removed.len(),
        is_waiting: held.iter().any(|row| {
            row.is_local
                && matches!(row.away, Away::Waiting | Away::Failed)
                && !removed.contains(row.id)
        }),
    })
}

async fn write_down(
    db: &Db,
    copies: &dyn Copies,
    now: DateTime<Utc>,
    touched: &BTreeSet<&str>,
    removed: &BTreeSet<&str>,
    surplus: &BTreeSet<&str>,
) -> Result<()> {
    let tx = begin(db).await?;
    let rows = backup::Entity::find()
        .filter(backup::Column::Id.is_in(touched.iter().copied()))
        .order_by_asc(backup::Column::Id)
        .lock_exclusive()
        .all(&tx)
        .await?;
    let ids: Vec<String> = rows.iter().map(|row| row.id.clone()).collect();
    let places = settled(&tx, copies, &ids).await?;
    let mut gone = Vec::new();
    let mut only_there = Vec::new();
    let mut only_here = Vec::new();
    for row in rows {
        let is_here = row.local && !removed.contains(row.id.as_str());
        let is_surplus = surplus.contains(row.id.as_str());
        let is_there = places.is_stored(&row.id) && !is_surplus;
        match (is_here, is_there) {
            (false, false) => gone.push(row.id),
            (false, true) => only_there.push(row.id),
            (true, false) if is_surplus => only_here.push(row.id),
            (true, _) => {}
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
    use crate::plan::Remote;

    fn plan(local: usize, keep: Option<usize>) -> Plan {
        Plan::Kept {
            local,
            remote: keep.map(|keep| Remote {
                storage: "main".to_owned(),
                keep,
            }),
        }
    }

    fn weighed(rows: &str, plan: &Plan) -> [String; 3] {
        let ids: Vec<String> = (0..rows.split_whitespace().count())
            .map(|index| index.to_string())
            .collect();
        let held: Vec<Held<'_>> = rows
            .split_whitespace()
            .zip(&ids)
            .map(|(row, id)| Held {
                id,
                is_local: row.starts_with('+'),
                away: match &row[1..] {
                    "stored" => Away::Stored,
                    "waits" => Away::Waiting,
                    "failed" => Away::Failed,
                    _ => Away::Nowhere,
                },
            })
            .collect();
        let verdict = weigh(&held, plan);
        [verdict.archives, verdict.unsent, verdict.copies]
            .map(|ids| ids.into_iter().collect::<Vec<_>>().join(" "))
    }

    #[test]
    fn the_server_and_the_storage_are_counted_apart_and_the_last_whole_copy_stays() {
        let table = [
            ("+here +here +here", plan(2, None), ["2", "", ""]),
            (
                "+stored +stored +stored",
                plan(1, Some(2)),
                ["1 2", "", "2"],
            ),
            ("+waits +stored", plan(0, Some(7)), ["1", "", ""]),
            ("+waits -stored", plan(0, Some(7)), ["", "", ""]),
            (
                "+waits +waits +waits +waits +waits",
                plan(1, Some(7)),
                ["3 4", "3 4", ""],
            ),
            ("+failed +waits +waits", plan(0, Some(7)), ["2", "2", ""]),
            ("+here -stored -stored", plan(1, None), ["", "", ""]),
            ("-stored -stored", plan(1, Some(1)), ["", "", "1"]),
            ("+here +here", plan(0, Some(1)), ["1", "", ""]),
            ("+failed +here", plan(1, Some(1)), ["", "", ""]),
            ("+failed +failed +waits", plan(0, Some(1)), ["", "", ""]),
            ("+stored +stored", Plan::Untouched, ["", "", ""]),
        ];
        for (rows, plan, expected) in table {
            assert_eq!(weighed(rows, &plan), expected, "{rows} {plan:?}");
        }
    }
}
