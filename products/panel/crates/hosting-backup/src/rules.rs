use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::sea_orm::sea_query::{Expr, SimpleExpr};
use keel::sdk::sea_orm::{
    ActiveModelTrait, ColumnTrait, EntityTrait, IntoActiveModel, QueryFilter, QueryOrder,
    QuerySelect, Set,
};
use keel::sdk::serde_json;
use keel_system::backup::api::{StorageUse, StorageUser, held, leaving};
use keel_system::cron::api::{Pace, Timing};

use crate::names;
use crate::{
    KEEP_DEFAULT, KEEP_MAX, KEEP_REMOTE_DEFAULT, KEEP_REMOTE_MAX, MANAGE, READ, rule, schedule,
};

const GET: &str = "hosting.backup.rule.get";
const SHOWN_WITH_A_STORAGE: &str = "storage";
pub(crate) const EDIT: &str = "hosting.backup.rule.edit";
pub(crate) const ALL_SITES: &str = "hosting.backup.rule.sites";
const NO_PLACE: &str = "hosting.backup.rule.error.no_place";
const NO_NUMBER: &str = "hosting.backup.rule.error.no_number";
const NO_STORAGE: &str = "hosting.backup.rule.error.no_storage";
const STORAGE_GONE: &str = "hosting.backup.rule.error.storage_gone";
pub(crate) const EVERY_NIGHT: &str = "0 3 * * *";
const AT_LEAST_ONE: &str = "CASE WHEN keep_local = 0 THEN 1 ELSE keep_local END";
pub(crate) const STORAGES: &str = "backup.storage.options";
pub(crate) const STORAGE_MAX: usize = 64;

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Nothing {}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
struct RuleEdit {
    enabled: bool,
    #[serde(flatten)]
    timing: Timing,
    #[schemars(
        range(min = 0, max = KEEP_MAX),
        extend("x-ui" = json!({ "help": "hosting.backup.help.keepLocal" }))
    )]
    keep_local: u32,
    #[serde(default)]
    #[schemars(
        range(min = 0, max = KEEP_REMOTE_MAX),
        extend("x-ui" = json!({ "help": "hosting.backup.help.keepRemote", "unlimited": false }))
    )]
    keep_remote: Option<u32>,
    #[serde(default)]
    #[schemars(
        length(min = 1, max = STORAGE_MAX),
        extend(
            "x-keel" = json!({ "options": STORAGES }),
            "x-ui" = json!({ "help": "hosting.backup.help.storage", "clearable": true })
        )
    )]
    storage: Option<String>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "HostingBackupRule",
    rename_all = "camelCase"
)]
pub(crate) struct RuleView {
    pub(crate) enabled: bool,
    pub(crate) schedule: String,
    #[serde(flatten)]
    pub(crate) pace: Pace,
    pub(crate) keep_local: i32,
    pub(crate) keep_remote: i32,
    pub(crate) storage: Option<String>,
    pub(crate) next_at: Option<DateTime<Utc>>,
}

impl RuleView {
    pub(crate) fn of(row: Option<rule::Model>) -> Self {
        match row {
            Some(row) => Self {
                enabled: row.enabled,
                pace: Pace::of(&row.schedule),
                schedule: row.schedule,
                keep_local: row.keep_local,
                keep_remote: row.keep_remote,
                storage: row.storage_id,
                next_at: row.enabled.then_some(row.next_at),
            },
            None => Self {
                enabled: false,
                schedule: EVERY_NIGHT.to_owned(),
                pace: Pace::of(EVERY_NIGHT),
                keep_local: i32::try_from(KEEP_DEFAULT).unwrap_or(1),
                keep_remote: 0,
                storage: None,
                next_at: None,
            },
        }
    }
}

pub(crate) fn get() -> FunctionDef {
    function::<Nothing, RuleView>(GET)
        .kind(Kind::Get)
        .access(Level::Admin, READ)
        .unowned()
        .handler(|call: Call<Nothing>| async move {
            let mut view = RuleView::of(rule::of_sites().one(call.db()).await?);
            if view.storage.is_none() {
                view.keep_remote = KEEP_REMOTE_DEFAULT;
            }
            Ok(view)
        })
}

pub(crate) fn edit() -> FunctionDef {
    function::<RuleEdit, RuleView>(EDIT)
        .kind(Kind::Form)
        .access(Level::Admin, MANAGE)
        .unowned()
        .ui(form())
        .handler(|call: Call<RuleEdit>| async move {
            let params = call.params();
            let now = call.require::<dyn Clock>()?.now();
            let (text, next_at) = names::next_run(&params.timing.expression()?, now)?;
            let keep_local = stored(params.keep_local);
            let keep_remote = params.keep_remote.map(stored);
            let storage = params.storage.as_deref();
            sound(keep_local, keep_remote, storage)?;
            let tx = call.tx()?;
            if let Some(storage) = storage {
                hold(tx, storage).await?;
            }
            let wanted = rule::ActiveModel {
                enabled: Set(params.enabled),
                schedule: Set(text),
                keep_local: Set(keep_local),
                keep_remote: Set(keep_remote.unwrap_or(0)),
                storage_id: Set(params.storage.clone()),
                next_at: Set(next_at),
                updated_at: Set(now),
                ..Default::default()
            };
            let row = match rule::of_sites().lock_exclusive().one(tx).await? {
                Some(row) => {
                    let id = row.into_active_model().id;
                    rule::ActiveModel { id, ..wanted }.update(tx).await?
                }
                None => {
                    rule::ActiveModel {
                        id: Set(Id::generate().to_string()),
                        scope: Set(rule::SITES.to_owned()),
                        server_id: Set(None),
                        created_at: Set(now),
                        ..wanted
                    }
                    .insert(tx)
                    .await?
                }
            };
            Ok(RuleView::of(Some(row)))
        })
}

fn form() -> Form {
    timed(
        Form::new("hosting.backup.rule.edit.title").read(GET),
        std::iter::once("enabled").chain(Timing::FIELDS),
    )
}

pub(crate) fn timed<'a>(form: Form, when: impl IntoIterator<Item = &'a str>) -> Form {
    Timing::shown(
        form.page("when", when)
            .page("keeping", ["keepLocal", "storage", "keepRemote"]),
    )
    .field("keepRemote")
    .show_if(SHOWN_WITH_A_STORAGE)
}

pub(crate) fn stored(number: u32) -> i32 {
    i32::try_from(number).unwrap_or(i32::MAX)
}

pub(crate) fn sound(
    keep_local: i32,
    keep_remote: Option<i32>,
    storage: Option<&str>,
) -> Result<()> {
    let sent = keep_remote.unwrap_or(0) > 0;
    let refused = |key: &str, field: &str| Err(KeelError::validation(key).field(field));
    if sent && storage.is_none() {
        return refused(NO_STORAGE, "storage");
    }
    if storage.is_some() && keep_remote.is_none() {
        return refused(NO_NUMBER, "keepRemote");
    }
    if keep_local < 1 && !sent {
        return refused(NO_PLACE, "keepLocal");
    }
    Ok(())
}

pub(crate) async fn hold(tx: &Db, storage: &str) -> Result<()> {
    if held(tx, &[storage.to_owned()]).await?.is_empty() {
        return Err(KeelError::validation(STORAGE_GONE).field("storage"));
    }
    Ok(())
}

pub(crate) fn uses() -> StorageUse {
    StorageUse::new(|db, storage| async move {
        let rule = rule::of_sites()
            .filter(rule::Column::StorageId.eq(storage.as_str()))
            .one(&db)
            .await?;
        let sites: Vec<String> = schedule::Entity::find()
            .select_only()
            .column(schedule::Column::Domain)
            .filter(schedule::Column::StorageId.eq(storage.as_str()))
            .order_by_asc(schedule::Column::Domain)
            .into_tuple()
            .all(&db)
            .await?;
        Ok(rule
            .map(|_| StorageUser::Worded(ALL_SITES))
            .into_iter()
            .chain(sites.into_iter().map(StorageUser::Named))
            .collect())
    })
}

pub(crate) async fn let_go(call: Call<Value>) -> Result<()> {
    let ids: Vec<String> = serde_json::from_value(call.params()["ids"].clone())?;
    let tx = call.tx()?;
    let now = call.require::<dyn Clock>()?.now();
    leaving(tx, &ids).await?;
    without(tx, now, &ids).await
}

pub(crate) async fn without(tx: &Db, now: DateTime<Utc>, storages: &[String]) -> Result<()> {
    let rules: Vec<String> = rule::Entity::find()
        .select_only()
        .column(rule::Column::Id)
        .filter(rule::Column::StorageId.is_in(storages))
        .order_by_asc(rule::Column::Id)
        .lock_exclusive()
        .into_tuple()
        .all(tx)
        .await?;
    rule::Entity::update_many()
        .col_expr(rule::Column::StorageId, nowhere())
        .col_expr(rule::Column::KeepRemote, Expr::value(0))
        .col_expr(rule::Column::KeepLocal, Expr::cust(AT_LEAST_ONE))
        .col_expr(rule::Column::UpdatedAt, Expr::value(now))
        .filter(rule::Column::Id.is_in(rules))
        .exec(tx)
        .await?;
    let sites: Vec<String> = schedule::Entity::find()
        .select_only()
        .column(schedule::Column::Id)
        .filter(schedule::Column::StorageId.is_in(storages))
        .order_by_asc(schedule::Column::Id)
        .lock_exclusive()
        .into_tuple()
        .all(tx)
        .await?;
    schedule::Entity::update_many()
        .col_expr(schedule::Column::StorageId, nowhere())
        .col_expr(schedule::Column::KeepRemote, Expr::value(0))
        .col_expr(schedule::Column::KeepLocal, Expr::cust(AT_LEAST_ONE))
        .col_expr(schedule::Column::UpdatedAt, Expr::value(now))
        .filter(schedule::Column::Id.is_in(sites))
        .exec(tx)
        .await?;
    Ok(())
}

fn nowhere() -> SimpleExpr {
    Expr::value(Option::<String>::None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_rule_names_a_place_for_every_copy_it_asks_for() {
        for (local, remote, storage) in [
            (7, Some(0), None),
            (7, None, None),
            (1, Some(14), Some("main")),
            (0, Some(1), Some("main")),
            (3, Some(0), Some("main")),
        ] {
            assert!(sound(local, remote, storage).is_ok(), "{local} {remote:?}");
        }
        for (local, remote, storage, key, field) in [
            (7, Some(1), None, NO_STORAGE, "storage"),
            (7, None, Some("main"), NO_NUMBER, "keepRemote"),
            (0, Some(0), Some("main"), NO_PLACE, "keepLocal"),
            (0, None, None, NO_PLACE, "keepLocal"),
        ] {
            let refusal = sound(local, remote, storage).unwrap_err();
            assert_eq!(
                (refusal.key(), refusal.field_path()),
                (key, Some(field)),
                "{local} {remote:?}"
            );
        }
    }
}
