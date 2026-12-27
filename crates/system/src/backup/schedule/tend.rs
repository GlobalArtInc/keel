use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::fs;
use std::io::ErrorKind;
use std::path::Path;

use keel_sdk::chrono::{DateTime, Utc};
use keel_sdk::prelude::*;
use keel_sdk::sea_orm::{
    ActiveModelTrait, ColumnTrait, EntityTrait, QueryFilter, QuerySelect, Set,
};
use keel_sdk::system::Backups;

use super::archive::{ActiveModel, Column, Entity, Model, ids_of, newest_first};
use super::entity::{self, Plan};
use super::take::offered;
use super::{SOURCE, TEND, Working};
use crate::backup::create::Nothing;
use crate::backup::keep::{Away, KeepMoment, KeptCopy, surplus};
use crate::backup::list::ERROR_DIRECTORY;
use crate::backup::restore::restoring;
use crate::backup::storage::copy::{Copies, begin, commit};
use crate::backup::storage::uses::held;

#[derive(Default, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde")]
#[schemars(crate = "keel_sdk::schemars", rename = "BackupScheduleTended")]
pub(super) struct Tended {
    here: usize,
    there: usize,
}

pub(super) fn tend() -> FunctionDef {
    function::<Nothing, Tended>(TEND)
        .kind(Kind::Action)
        .mode(Mode::Read)
        .level(Level::Admin)
        .unowned()
        .internal()
        .handler(|call: Call<Nothing>| async move {
            let copies = call.require::<dyn Copies>()?;
            let backups = call.require::<dyn Backups>()?;
            let working = call.require::<Working>()?;
            let directory = backups.directory();
            let keeper = Keeper {
                db: call.db(),
                copies: copies.as_ref(),
                directory: &directory,
                backups: backups.as_ref(),
                working: &working,
                now: call.require::<dyn Clock>()?.now(),
            };
            keeper.tended(KeepMoment::Hour).await
        })
}

pub(super) struct Keeper<'a> {
    pub db: &'a Db,
    pub copies: &'a dyn Copies,
    pub directory: &'a Path,
    pub backups: &'a dyn Backups,
    pub working: &'a Working,
    pub now: DateTime<Utc>,
}

impl Keeper<'_> {
    pub(super) async fn tended(&self, moment: KeepMoment) -> Result<Tended> {
        let tx = begin(self.db).await?;
        let storages: Vec<String> = Entity::find()
            .select_only()
            .column(Column::StorageId)
            .distinct()
            .filter(Column::StorageId.is_not_null())
            .into_tuple()
            .all(&tx)
            .await?;
        let storages: BTreeSet<String> = held(&tx, &storages)
            .await?
            .into_iter()
            .map(|storage| storage.id)
            .collect();
        let Some(schedule) = entity::locked(&tx).await? else {
            return Ok(Tended::default());
        };
        let plan = schedule.plan();
        let mut rows = newest_first().lock_exclusive().all(&tx).await?;
        rows.retain(|row| {
            row.storage_id
                .as_ref()
                .is_none_or(|storage| storages.contains(storage))
        });
        if rows.is_empty() {
            return Ok(Tended::default());
        }
        fs::metadata(self.directory).map_err(|error| {
            KeelError::internal(ERROR_DIRECTORY)
                .param("path", self.directory.display().to_string())
                .source(error)
        })?;
        let ids = ids_of(&rows);
        let offered: BTreeSet<String> = self
            .copies
            .of(&tx, SOURCE, &ids)
            .await?
            .into_iter()
            .map(|copy| copy.source_id)
            .collect();
        for row in rows.iter_mut().filter(|row| !offered.contains(&row.id)) {
            self.offered_again(&tx, row, &plan).await?;
        }
        let _files = self.working.files().await;
        let copies = self.copies.of(&tx, SOURCE, &ids).await?;
        let mut stand = Vec::new();
        for row in &rows {
            stand.push(KeptCopy {
                id: &row.id,
                is_here: row.is_here(self.directory)?,
                away: row.away(&copies),
                keep: row.keep_remote.and_then(|keep| usize::try_from(keep).ok()),
            });
        }
        let mut surplus = surplus(&stand, plan.keep, moment);
        if let Some(row) = self.awaited(&rows).await? {
            surplus.here.remove(row.id.as_str());
            surplus.unsent.remove(row.id.as_str());
        }
        let restoring = restoring(&tx).await?;
        let is_used =
            |row: &&Model| self.working.is_used(&row.file) || restoring.contains(&row.file);
        for row in rows.iter().filter(is_used) {
            for places in [&mut surplus.here, &mut surplus.unsent, &mut surplus.there] {
                places.remove(row.id.as_str());
            }
        }
        let gone: BTreeSet<&str> = surplus.there.union(&surplus.unsent).copied().collect();
        let (mut lost, mut home) = (Vec::new(), Vec::new());
        for (row, copy) in rows.iter().zip(&stand) {
            let is_here = copy.is_here && !surplus.here.contains(copy.id);
            let is_gone = gone.contains(copy.id);
            let is_there = !is_gone
                && matches!(
                    Away::of(row.own(&copies)),
                    Some(Away::Queued | Away::Sending | Away::Stored)
                );
            if !is_here && !is_there {
                lost.push(copy.id.to_owned());
            } else if is_here && is_gone {
                home.push(copy.id.to_owned());
            }
        }
        let forgotten: BTreeSet<String> = gone
            .into_iter()
            .map(str::to_owned)
            .chain(lost.iter().cloned())
            .collect();
        let forgotten: Vec<String> = forgotten.into_iter().collect();
        if !forgotten.is_empty() {
            self.copies.forget(&tx, SOURCE, &forgotten).await?;
        }
        for row in rows
            .iter()
            .filter(|row| surplus.here.contains(row.id.as_str()))
        {
            self.unlinked(&row.file)?;
        }
        Entity::delete_many()
            .filter(Column::Id.is_in(lost))
            .exec(&tx)
            .await?;
        for row in rows.iter().filter(|row| home.contains(&row.id)) {
            self.kept_home(&tx, row).await?;
        }
        let tended = Tended {
            here: surplus.here.len(),
            there: surplus.there.len(),
        };
        commit(tx).await?;
        Ok(tended)
    }

    async fn awaited<'r>(&self, rows: &'r [Model]) -> Result<Option<&'r Model>> {
        let Some(archive) = self.backups.pending_restore().await? else {
            return Ok(None);
        };
        Ok(rows
            .iter()
            .find(|row| archive.file_name() == Some(OsStr::new(&row.file))))
    }

    async fn offered_again(&self, tx: &Db, row: &mut Model, plan: &Plan) -> Result<()> {
        let Some(storage) = row.storage_id.clone() else {
            return Ok(());
        };
        if !row.is_here(self.directory)? {
            return Ok(());
        }
        if plan.storage.as_ref() != Some(&storage) {
            *row = self.kept_home(tx, row).await?;
            return Ok(());
        }
        let unsent = offered(self.copies, tx, &storage, row.parcel(self.directory)?).await?;
        if unsent != row.unsent {
            let changed = ActiveModel {
                id: Set(row.id.clone()),
                unsent: Set(unsent),
                updated_at: Set(self.now),
                ..Default::default()
            };
            *row = changed.update(tx).await?;
        }
        Ok(())
    }

    async fn kept_home(&self, tx: &Db, row: &Model) -> Result<Model> {
        let home = ActiveModel {
            id: Set(row.id.clone()),
            storage_id: Set(None),
            keep_remote: Set(None),
            unsent: Set(None),
            updated_at: Set(self.now),
            ..Default::default()
        };
        Ok(home.update(tx).await?)
    }

    fn unlinked(&self, file: &str) -> Result<()> {
        match fs::remove_file(self.directory.join(file)) {
            Err(error) if error.kind() != ErrorKind::NotFound => {
                Err(KeelError::internal(ERROR_DIRECTORY)
                    .param("path", self.directory.display().to_string())
                    .source(error))
            }
            _ => Ok(()),
        }
    }
}
