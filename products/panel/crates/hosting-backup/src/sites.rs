use std::slice;

use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder, QuerySelect, Set};
use keel_host::api::Host;
use keel_system::notify::api::{Raise, Severity};

use crate::away::SOURCE;
use crate::count::{Change, Files, Look, Shelf, Standing};
use crate::plan::Plan;
use crate::rebuild::Hold;
use crate::{STATE_ACTIVE, backup, run};

pub(crate) const PROBLEM: &str = "hosting.backup.problem.unsent";

pub(crate) struct OfASite<'a>(pub(crate) &'a str);

fn standing(row: backup::Model, hold: &Hold) -> Standing {
    Standing {
        is_held: hold.covers(row.created_at),
        is_made: row.state == STATE_ACTIVE,
        is_full: !row.is_incomplete(),
        id: row.id,
        label: row.domain,
        file: row.file,
        local: row.local,
        storage_id: row.storage_id,
        keep_remote: row.keep_remote,
        created_at: row.created_at,
    }
}

#[async_trait]
impl Shelf for OfASite<'_> {
    fn source(&self) -> &'static str {
        SOURCE
    }

    async fn rows(&self, db: &Db, look: Look) -> Result<Vec<Standing>> {
        let rows = backup::Entity::find().filter(backup::Column::SiteId.eq(self.0));
        let rows = match look {
            Look::Free => rows,
            Look::Locked => rows.order_by_asc(backup::Column::Id).lock_exclusive(),
        };
        let rows = rows.all(db).await?;
        let hold = Hold::of(db, self.0).await?;
        Ok(rows.into_iter().map(|row| standing(row, &hold)).collect())
    }

    async fn plan(&self, db: &Db) -> Result<Plan> {
        Plan::of_site(db, self.0).await
    }

    async fn settle(&self, tx: &Db, now: DateTime<Utc>, change: Change) -> Result<()> {
        if !change.gone.is_empty() {
            backup::Entity::delete_many()
                .filter(backup::Column::Id.is_in(change.gone))
                .exec(tx)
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
        for (set, ids) in [(moved, change.only_there), (kept_here, change.only_here)] {
            if ids.is_empty() {
                continue;
            }
            backup::Entity::update_many()
                .set(set)
                .filter(backup::Column::Id.is_in(ids))
                .exec(tx)
                .await?;
        }
        Ok(())
    }

    fn problem(&self, lost: &Standing) -> Result<Raise> {
        Ok(Raise::new(PROBLEM, self.0, Severity::Warning)
            .params(json!({ "domain": lost.label }))?
            .source(PROBLEM))
    }
}

#[async_trait]
impl Files for Host<'_> {
    async fn remove(&self, file: &str) -> Result<()> {
        run::remove_archives(self, slice::from_ref(&file.to_owned())).await
    }
}
