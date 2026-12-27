use keel_sdk::chrono::{DateTime, Utc};
use keel_sdk::prelude::*;
use keel_sdk::sea_orm::sea_query::OnConflict;
use keel_sdk::sea_orm::{ActiveModelTrait, EntityTrait, IntoActiveModel, Set};

use super::entity::{ActiveModel, Column, Entity, Model, found, locked};
use super::summary::failure;
use super::{EDIT, GET, STORAGES, Working};
use crate::backup::create::Nothing;
use crate::backup::storage::Words;
use crate::backup::storage::copy::ERROR_OPEN;
use crate::backup::storage::uses::{StorageUse, StorageUser, choices, health, held};
use crate::cron::api::{Pace, Timing, next_run};

const KEEP_LOCAL_MAX: u32 = 30;
const KEEP_REMOTE_MAX: u32 = 365;
const STORAGE_MAX: usize = 64;
const KEEP_REMOTE_SUGGESTED: i32 = 30;
const SHOWN_WITH_A_STORAGE: &str = "storage";
const NO_SEALED_STORAGE: &str = "backup.schedule.hint.no_storage";
const PANEL_COPIES: &str = "backup.schedule.panel";
const NOTE_RETURN: &str = "backup.schedule.note.return";
const RETURN_COMMAND: &str = "runuser -u keel -- keel backup fetch";
pub(super) const EXPRESSION: &str = "backup.schedule.error.expression";
const NO_PLACE: &str = "backup.schedule.error.no_place";
const NO_NUMBER: &str = "backup.schedule.error.no_number";
const NO_STORAGE: &str = "backup.schedule.error.no_storage";
const STORAGE_GONE: &str = "backup.schedule.error.storage_gone";

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel_sdk::schemars",
    rename = "BackupScheduleEdit",
    rename_all = "camelCase"
)]
struct Edited {
    enabled: bool,
    #[serde(flatten)]
    timing: Timing,
    #[serde(default)]
    #[schemars(extend("x-ui" = json!({ "control": "checkbox", "caption": "backup.schedule.caption.customerData", "help": "backup.schedule.help.customerData" })))]
    customer_data: bool,
    #[schemars(range(min = 0, max = KEEP_LOCAL_MAX))]
    keep_local: u32,
    #[serde(default)]
    #[schemars(
        length(min = 1, max = STORAGE_MAX),
        extend(
            "x-keel" = json!({ "options": STORAGES }),
            "x-ui" = json!({
                "help": "backup.schedule.help.storage",
                "helpFrom": "storageHint",
                "placeholder": "backup.schedule.placeholder.storage",
                "clearable": true
            })
        )
    )]
    storage: Option<String>,
    #[serde(default)]
    #[schemars(range(min = 0, max = KEEP_REMOTE_MAX))]
    keep_remote: u32,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel_sdk::schemars",
    rename = "BackupSchedule",
    rename_all = "camelCase"
)]
struct View {
    enabled: bool,
    schedule: String,
    #[serde(flatten)]
    pace: Pace,
    customer_data: bool,
    keep_local: i32,
    storage: Option<String>,
    storage_name: Option<String>,
    storage_hint: Option<String>,
    keep_remote: i32,
    next_at: Option<DateTime<Utc>>,
    last_at: Option<DateTime<Utc>>,
    error: Option<String>,
}

async fn viewed<P>(call: &Call<P>, db: &Db, row: Model) -> Result<View> {
    let is_taking = call.require::<Working>()?.is_taking();
    let words = Words::of(call)?;
    let storage_name = match &row.storage_id {
        Some(storage) => health(db, storage).await?.map(|storage| storage.name),
        None => None,
    };
    let has_sealed = choices(db).await?.iter().any(|storage| storage.sealed);
    let error = failure(&words, &row, is_taking);
    Ok(View {
        enabled: row.enabled,
        pace: Pace::of(&row.schedule),
        schedule: row.schedule,
        customer_data: row.customer_data,
        keep_local: row.keep_local,
        storage: row.storage_id,
        storage_name,
        storage_hint: (!has_sealed).then(|| words.say(NO_SEALED_STORAGE, json!({}))),
        keep_remote: row.keep_remote,
        next_at: row.next_at,
        last_at: row.last_at,
        error,
    })
}

pub(super) fn get() -> FunctionDef {
    function::<Nothing, View>(GET)
        .kind(Kind::Get)
        .level(Level::Admin)
        .unowned()
        .handler(|call: Call<Nothing>| async move {
            let now = call.require::<dyn Clock>()?.now();
            let row = found(call.db()).await?;
            let row = row.unwrap_or_else(|| Model::unset(now));
            let mut view = viewed(&call, call.db(), row).await?;
            if view.storage.is_none() {
                view.keep_remote = KEEP_REMOTE_SUGGESTED;
            }
            Ok(view)
        })
}

pub(super) fn edit() -> FunctionDef {
    function::<Edited, View>(EDIT)
        .kind(Kind::Form)
        .level(Level::Admin)
        .unowned()
        .ui(screen())
        .handler(|call: Call<Edited>| async move {
            let params = call.params();
            let now = call.require::<dyn Clock>()?.now();
            let expression = params.timing.expression()?;
            let (schedule, next_at) = next_run(&expression, now).ok_or_else(|| {
                KeelError::validation(EXPRESSION)
                    .field("schedule")
                    .param("schedule", expression.as_str())
            })?;
            sound(params)?;
            let tx = call.tx()?;
            if let Some(storage) = &params.storage {
                fit(tx, storage).await?;
            }
            let row = ensured(tx, now).await?;
            let mut row = row.into_active_model();
            row.enabled = Set(params.enabled);
            row.schedule = Set(schedule);
            row.customer_data = Set(params.customer_data);
            row.keep_local = Set(stored(params.keep_local));
            row.storage_id = Set(params.storage.clone());
            row.keep_remote = Set(stored(params.keep_remote));
            row.next_at = Set(params.enabled.then_some(next_at));
            row.updated_at = Set(now);
            let row = row.update(tx).await?;
            viewed(&call, tx, row).await
        })
}

fn screen() -> Form {
    let when = std::iter::once("enabled").chain(Timing::FIELDS);
    Timing::shown(
        Form::new("backup.schedule.edit.title")
            .read(GET)
            .page("when", when)
            .page("what", ["customerData"])
            .page("keeping", ["keepLocal", "storage", "keepRemote"])
            .note_after(NOTE_RETURN)
            .note_command(RETURN_COMMAND)
            .note_if(SHOWN_WITH_A_STORAGE),
    )
    .field("keepRemote")
    .show_if(SHOWN_WITH_A_STORAGE)
}

pub(super) fn storages() -> FunctionDef {
    function::<OptionsQuery, Choices>(STORAGES)
        .kind(Kind::Options)
        .level(Level::Admin)
        .unowned()
        .handler(|call: Call<OptionsQuery>| async move {
            let query = call.params();
            let search = query.search.trim().to_lowercase();
            let wanted = choices(call.db())
                .await?
                .into_iter()
                .filter(|storage| storage.sealed)
                .filter(|storage| {
                    if query.values.is_empty() {
                        storage.name.to_lowercase().contains(&search)
                    } else {
                        query.values.contains(&storage.id)
                    }
                });
            Ok(Choices {
                data: wanted
                    .map(|storage| Choice::new(storage.id, storage.name))
                    .collect(),
                more: false,
                total: None,
            })
        })
}

pub(super) fn uses() -> StorageUse {
    StorageUse::new(|db, storage| async move {
        let is_used = found(&db)
            .await?
            .is_some_and(|row| row.storage_id.as_ref() == Some(&storage));
        Ok(is_used
            .then_some(StorageUser::Worded(PANEL_COPIES))
            .into_iter()
            .collect())
    })
}

pub(super) async fn ensured(tx: &Db, now: DateTime<Utc>) -> Result<Model> {
    if let Some(row) = locked(tx).await? {
        return Ok(row);
    }
    Entity::insert(ActiveModel::from(Model::unset(now)).reset_all())
        .on_conflict(OnConflict::column(Column::Id).do_nothing().to_owned())
        .exec_without_returning(tx)
        .await?;
    locked(tx)
        .await?
        .ok_or_else(|| KeelError::internal("keel.error.internal"))
}

fn sound(params: &Edited) -> Result<()> {
    if params.keep_remote > 0 && params.storage.is_none() {
        return Err(KeelError::validation(NO_STORAGE).field("storage"));
    }
    if params.keep_remote == 0 && params.storage.is_some() {
        return Err(KeelError::validation(NO_NUMBER).field("keepRemote"));
    }
    if params.keep_local == 0 && params.keep_remote == 0 {
        return Err(KeelError::validation(NO_PLACE).field("keepLocal"));
    }
    Ok(())
}

async fn fit(tx: &Db, storage: &str) -> Result<()> {
    match held(tx, &[storage.to_owned()]).await?.first() {
        Some(storage) if storage.sealed => Ok(()),
        Some(_) => Err(KeelError::validation(ERROR_OPEN).field("storage")),
        None => Err(KeelError::validation(STORAGE_GONE).field("storage")),
    }
}

fn stored(number: u32) -> i32 {
    i32::try_from(number).unwrap_or(i32::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_schedule_names_a_place_for_its_copies() {
        let asked = |keep_local, storage: Option<&str>, keep_remote| Edited {
            enabled: true,
            timing: Timing::default(),
            customer_data: false,
            keep_local,
            storage: storage.map(str::to_owned),
            keep_remote,
        };
        for (here, storage, there) in [(1, None, 0), (0, Some("main"), 1), (3, Some("main"), 30)] {
            assert!(sound(&asked(here, storage, there)).is_ok());
        }
        for (here, storage, there, key, field) in [
            (3, None, 1, NO_STORAGE, "storage"),
            (0, None, 0, NO_PLACE, "keepLocal"),
            (0, Some("main"), 0, NO_NUMBER, "keepRemote"),
            (3, Some("main"), 0, NO_NUMBER, "keepRemote"),
        ] {
            let refusal = sound(&asked(here, storage, there)).expect_err("a refusal");
            assert_eq!((refusal.key(), refusal.field_path()), (key, Some(field)));
        }
    }
}
