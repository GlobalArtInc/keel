use keel::prelude::*;
use keel::sdk::chrono::{DateTime, NaiveDate, NaiveTime, Utc};
use keel::sdk::sea_orm::{
    ActiveModelTrait, ColumnTrait, ConnectionTrait, EntityTrait, IntoActiveModel, PaginatorTrait,
    QueryFilter, QueryOrder, QuerySelect, Set,
};
use keel::sdk::serde::Deserializer;
use keel::sdk::serde_json::Map;
use keel::sdk::system::Texts;
use keel::types::{ErrorCode, FieldError};
use keel_system::cron::api::{Pace, Timing};

use crate::functions::SITES;
use crate::names;
use crate::plan::Plan;
use crate::rules::{EVERY_NIGHT, STORAGE_MAX, STORAGES, hold, sound, stored};
use crate::{
    KEEP_DEFAULT, KEEP_MAX, KEEP_REMOTE_DEFAULT, KEEP_REMOTE_MAX, MANAGE, READ, rule, run, schedule,
};

const LIST: &str = "hosting.backup.schedule.list";
const GET: &str = "hosting.backup.schedule.get";
const FRESH: &str = "hosting.backup.schedule.fresh";
pub(crate) const CREATE: &str = "hosting.backup.schedule.create";
pub(crate) const EDIT: &str = "hosting.backup.schedule.edit";
pub(crate) const DELETE: &str = "hosting.backup.schedule.delete";
const EXISTS: &str = "hosting.backup.schedule.error.exists";
const MISSING: &str = "hosting.backup.schedule.error.id";
const TURNED_OFF: &str = "hosting.backup.schedule.error.turned_off";
const RULED: &str = "hosting.backup.schedule.error.ruled";
const LAST_YEAR: i32 = 9999;
const FOR_ADMINISTRATORS: &str = "$principal.level in ['admin', 'owner']";
const FOR_EVERYBODY_ELSE: &str = "!($principal.level in ['admin', 'owner'])";
const COPIED: &str = "mode != 'off'";
const NOT_COPIED: &str = "hosting.backup.rules.scope.none";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "lowercase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "HostingBackupMode",
    rename_all = "lowercase"
)]
enum Copying {
    Own,
    Off,
}

impl Copying {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Own => schedule::OWN,
            Self::Off => schedule::OFF,
        }
    }
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Pick {
    id: Id,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
struct ScheduleCreate {
    #[schemars(extend("x-keel" = json!({ "options": SITES })))]
    site: Id,
    #[serde(flatten)]
    timing: Timing,
    #[serde(default = "keep_default")]
    #[schemars(range(min = 1, max = KEEP_MAX))]
    keep: u32,
    #[serde(default)]
    #[schemars(extend(
        "default" = "own",
        "x-keel" = json!({ "level": "admin" }),
        "x-ui" = json!({ "control": "switcher" })
    ))]
    mode: Option<Copying>,
    #[serde(default)]
    #[schemars(
        range(min = 0, max = KEEP_MAX),
        extend(
            "x-keel" = json!({ "level": "admin" }),
            "x-ui" = json!({ "help": "hosting.backup.help.keepLocal", "unlimited": false })
        )
    )]
    keep_local: Option<u32>,
    #[serde(default)]
    #[schemars(
        range(min = 0, max = KEEP_REMOTE_MAX),
        extend(
            "x-keel" = json!({ "level": "admin" }),
            "x-ui" = json!({ "help": "hosting.backup.help.keepRemote", "unlimited": false })
        )
    )]
    keep_remote: Option<u32>,
    #[serde(default, deserialize_with = "present")]
    #[schemars(
        with = "Option<String>",
        length(min = 1, max = STORAGE_MAX),
        extend(
            "x-keel" = json!({ "level": "admin", "options": STORAGES }),
            "x-ui" = json!({ "help": "hosting.backup.help.storage", "clearable": true })
        )
    )]
    storage: Option<Option<String>>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
struct ScheduleEdit {
    id: Id,
    #[serde(flatten)]
    timing: Timing,
    #[serde(default)]
    #[schemars(with = "u32", range(min = 1, max = KEEP_MAX))]
    keep: Option<u32>,
    #[serde(default)]
    #[schemars(extend(
        "x-keel" = json!({ "level": "admin" }),
        "x-ui" = json!({ "control": "switcher" })
    ))]
    mode: Option<Copying>,
    #[serde(default, deserialize_with = "present")]
    #[schemars(
        with = "Option<u32>",
        range(min = 0, max = KEEP_MAX),
        extend(
            "x-keel" = json!({ "level": "admin" }),
            "x-ui" = json!({ "help": "hosting.backup.help.keepLocal", "unlimited": false })
        )
    )]
    keep_local: Option<Option<u32>>,
    #[serde(default, deserialize_with = "present")]
    #[schemars(
        with = "Option<u32>",
        range(min = 0, max = KEEP_REMOTE_MAX),
        extend(
            "x-keel" = json!({ "level": "admin" }),
            "x-ui" = json!({ "help": "hosting.backup.help.keepRemote", "unlimited": false })
        )
    )]
    keep_remote: Option<Option<u32>>,
    #[serde(default, deserialize_with = "present")]
    #[schemars(
        with = "Option<String>",
        length(min = 1, max = STORAGE_MAX),
        extend(
            "x-keel" = json!({ "level": "admin", "options": STORAGES }),
            "x-ui" = json!({ "help": "hosting.backup.help.storage", "clearable": true })
        )
    )]
    storage: Option<Option<String>>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Batch {
    #[schemars(length(min = 1))]
    ids: Vec<Id>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Deleted {
    deleted: u64,
}

fn keep_default() -> u32 {
    u32::try_from(KEEP_DEFAULT).unwrap_or(1)
}

pub(crate) fn present<'de, D, T>(
    deserializer: D,
) -> std::result::Result<Option<Option<T>>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(deserializer).map(Some)
}

fn is_admin<P>(call: &Call<P>) -> bool {
    call.principal().level >= Level::Admin
}

fn refuse_given<P>(call: &Call<P>, given: [(&str, bool); 4]) -> Result<()> {
    if is_admin(call) {
        return Ok(());
    }
    match given.into_iter().find(|(_, is_given)| *is_given) {
        Some((field, _)) => Err(
            KeelError::new(ErrorCode::ForbiddenField).fields([FieldError {
                path: field.to_owned(),
                code: None,
                key: None,
                params: Map::new(),
            }]),
        ),
        None => Ok(()),
    }
}

fn never() -> Result<DateTime<Utc>> {
    NaiveDate::from_ymd_opt(LAST_YEAR, 1, 1)
        .map(|day| day.and_time(NaiveTime::MIN).and_utc())
        .ok_or_else(|| KeelError::internal("keel.error.internal"))
}

fn next_of(mode: &str, next: DateTime<Utc>) -> Result<DateTime<Utc>> {
    if mode == schedule::OFF {
        never()
    } else {
        Ok(next)
    }
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "HostingBackupScheduleRow",
    rename_all = "camelCase"
)]
struct Listed {
    id: String,
    account_id: String,
    site_id: String,
    domain: String,
    schedule: String,
    keep: i32,
    next_at: Option<DateTime<Utc>>,
    mode: String,
    #[schemars(extend("x-keel" = json!({ "level": "admin" })))]
    keep_local: Option<i32>,
    #[schemars(extend("x-keel" = json!({ "level": "admin" })))]
    keep_remote: Option<i32>,
    #[schemars(extend("x-keel" = json!({ "level": "admin" })))]
    storage: Option<String>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    when: String,
}

impl Listed {
    fn of(row: schedule::Model, texts: &dyn Texts, lang: &str) -> Self {
        let (when, next_at) = if row.is_off() {
            let said = texts.text(lang, NOT_COPIED, &Value::Null);
            (said.unwrap_or_else(|| NOT_COPIED.to_owned()), None)
        } else {
            (Pace::said(texts, lang, &row.schedule), Some(row.next_at))
        };
        Self {
            id: row.id,
            account_id: row.account_id,
            site_id: row.site_id,
            domain: row.domain,
            schedule: row.schedule,
            keep: row.keep,
            next_at,
            mode: row.mode,
            keep_local: row.keep_local,
            keep_remote: row.keep_remote,
            storage: row.storage_id,
            created_at: row.created_at,
            updated_at: row.updated_at,
            when,
        }
    }
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "HostingBackupScheduleOpened")]
struct Opened {
    #[serde(flatten)]
    row: schedule::Model,
    #[serde(flatten)]
    pace: Pace,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Nothing {}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "HostingBackupScheduleFresh",
    rename_all = "camelCase"
)]
struct Fresh {
    schedule: String,
    #[serde(flatten)]
    pace: Pace,
    keep: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(extend("x-keel" = json!({ "level": "admin" })))]
    mode: Option<Copying>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(extend("x-keel" = json!({ "level": "admin" })))]
    keep_local: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(extend("x-keel" = json!({ "level": "admin" })))]
    keep_remote: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(extend("x-keel" = json!({ "level": "admin" })))]
    storage: Option<String>,
}

struct Listing;

#[async_trait]
impl ListSource for Listing {
    type Row = Listed;

    async fn fetch(&self, call: &Call<ListQuery>, spec: &ListSpec) -> Result<Page<Listed>> {
        let select = call.account_scope().apply(schedule::Entity::find());
        let page = fetch_page(select, call, spec).await?;
        let texts = call.require::<dyn Texts>()?;
        let lang = &call.principal().lang;
        let data = page
            .data
            .into_iter()
            .map(|row| Listed::of(row, texts.as_ref(), lang))
            .collect();
        Ok(Page {
            data,
            total: page.total,
            totals: page.totals,
            heading: page.heading,
            notes: page.notes,
            footer: page.footer,
            notice: page.notice,
            columns: page.columns,
        })
    }
}

pub(crate) fn list() -> FunctionDef {
    function::<ListQuery, Page<Listed>>(LIST)
        .kind(Kind::List)
        .access(Level::User, READ)
        .owned::<schedule::Entity>()
        .ui(List::new("hosting.backup.schedule.list.title")
            .search(["domain"])
            .column(
                Column::new("domain", ColumnType::Link)
                    .to(EDIT, [("id", "$id")])
                    .sortable()
                    .primary(),
            )
            .column(Column::new("when", ColumnType::Text))
            .column(Column::new("keep", ColumnType::Number))
            .column(Column::new("nextAt", ColumnType::Datetime).sortable())
            .column(
                Column::new("accountId", ColumnType::Text)
                    .level(Level::Reseller)
                    .filter_remote("keel.account.options"),
            )
            .action(
                Action::new("create", ActionRole::New)
                    .screen(CREATE)
                    .icon("plus"),
            )
            .action(Action::new("edit", ActionRole::Edit).screen(EDIT).default())
            .action(
                Action::new("delete", ActionRole::Delete)
                    .function(DELETE)
                    .confirm_with(ConfirmDetails {
                        destructive: true,
                        items: Some("domain".to_owned()),
                        input: None,
                        ..ConfirmDetails::default()
                    }),
            )
            .row_actions(["edit", "delete"])
            .empty("hosting.backup.schedule.empty", Some("create"))
            .invalidate_on(["hosting.backup.*"]))
        .default_sort("domain", SortDir::Asc)
        .source(Listing)
}

pub(crate) fn get() -> FunctionDef {
    function::<Pick, Opened>(GET)
        .kind(Kind::Get)
        .access(Level::User, READ)
        .owned::<schedule::Entity>()
        .handler(|call: Call<Pick>| async move {
            let mut row = load(call.db(), &call.params().id).await?;
            if is_admin(&call) {
                let rule = rule::of_sites().one(call.db()).await?;
                show_acting(&mut row, rule.as_ref());
            }
            let pace = Pace::of(&row.schedule);
            Ok(Opened { row, pace })
        })
}

fn show_acting(row: &mut schedule::Model, rule: Option<&rule::Model>) {
    let mut copied = row.clone();
    copied.mode = schedule::OWN.to_owned();
    let plan = Plan::of(rule, Some(&copied));
    row.keep_local = row.keep_local.or(Some(row.keep));
    row.keep_remote = Some(
        plan.remote
            .as_ref()
            .and_then(|remote| i32::try_from(remote.keep).ok())
            .unwrap_or(KEEP_REMOTE_DEFAULT),
    );
    row.storage_id = plan.storage();
}

pub(crate) fn fresh() -> FunctionDef {
    function::<Nothing, Fresh>(FRESH)
        .kind(Kind::Get)
        .access(Level::User, READ)
        .unowned()
        .handler(|call: Call<Nothing>| async move {
            let plain = Fresh {
                schedule: EVERY_NIGHT.to_owned(),
                pace: Pace::of(EVERY_NIGHT),
                keep: keep_default(),
                mode: None,
                keep_local: None,
                keep_remote: None,
                storage: None,
            };
            if !is_admin(&call) {
                return Ok(plain);
            }
            let rule = rule::of_sites()
                .one(call.db())
                .await?
                .filter(|rule| rule.enabled);
            let plan = Plan::of(rule.as_ref(), None);
            let schedule = rule.map_or(plain.schedule, |rule| rule.schedule);
            Ok(Fresh {
                pace: Pace::of(&schedule),
                schedule,
                mode: Some(Copying::Own),
                keep_local: Some(plan.local),
                keep_remote: Some(
                    plan.remote
                        .as_ref()
                        .and_then(|remote| i32::try_from(remote.keep).ok())
                        .unwrap_or(KEEP_REMOTE_DEFAULT),
                ),
                storage: plan.storage(),
                ..plain
            })
        })
}

pub(crate) fn create() -> FunctionDef {
    function::<ScheduleCreate, schedule::Model>(CREATE)
        .kind(Kind::Form)
        .access(Level::User, MANAGE)
        .owned::<schedule::Entity>()
        .ui(sections(
            Form::new("hosting.backup.schedule.create.title")
                .read(FRESH)
                .page("site", ["site", "mode"]),
        ))
        .handler(|call: Call<ScheduleCreate>| async move {
            let params = call.params();
            refuse_given(
                &call,
                [
                    ("mode", params.mode.is_some()),
                    ("keepLocal", params.keep_local.is_some()),
                    ("keepRemote", params.keep_remote.is_some()),
                    ("storage", params.storage.is_some()),
                ],
            )?;
            let now = call.require::<dyn Clock>()?.now();
            let mode = params.mode.unwrap_or(Copying::Own).as_str();
            let text = if mode == schedule::OFF && params.timing.is_left_out() {
                EVERY_NIGHT.to_owned()
            } else {
                params.timing.expression()?
            };
            let (text, next_at) = names::next_run(&text, now)?;
            let keep = stored(params.keep);
            let places = Places {
                keep_local: params.keep_local.map(stored),
                keep_remote: match params.storage {
                    Some(None) => Some(params.keep_remote.map_or(0, stored)),
                    _ => params.keep_remote.map(stored),
                },
                storage: params.storage.clone().flatten(),
            };
            sound(
                places.keep_local.unwrap_or(keep),
                places.keep_remote,
                places.storage.as_deref(),
            )?;
            let site = run::site_of(&call, &params.site).await?;
            let owner = owner_of(&site.account_id, &site.domain)?;
            let owner = call.resolve_account(Some(owner)).await?.to_string();
            let tx = call.tx()?;
            if let Some(storage) = &places.storage {
                hold(tx, storage).await?;
            }
            let taken = schedule::Entity::find()
                .filter(schedule::Column::SiteId.eq(site.id.as_str()))
                .count(tx)
                .await?;
            if taken > 0 {
                return Err(KeelError::conflict(EXISTS)
                    .field("site")
                    .param("site", site.domain.as_str()));
            }
            let places = untied(tx, places, None, keep, params.storage.is_some()).await?;
            Ok(schedule::ActiveModel {
                id: Set(Id::generate().to_string()),
                account_id: Set(owner),
                site_id: Set(site.id),
                domain: Set(site.domain),
                schedule: Set(text),
                keep: Set(keep),
                next_at: Set(next_of(mode, next_at)?),
                mode: Set(mode.to_owned()),
                keep_local: Set(places.keep_local),
                keep_remote: Set(places.keep_remote),
                storage_id: Set(places.storage),
                created_at: Set(now),
                updated_at: Set(now),
            }
            .insert(tx)
            .await?)
        })
}

pub(crate) fn edit() -> FunctionDef {
    function::<ScheduleEdit, schedule::Model>(EDIT)
        .kind(Kind::Form)
        .access(Level::User, MANAGE)
        .owned::<schedule::Entity>()
        .ui(sections(
            Form::new("hosting.backup.schedule.edit.title")
                .read(GET)
                .page("site", ["mode"])
                .show_if(FOR_ADMINISTRATORS),
        ))
        .handler(|call: Call<ScheduleEdit>| async move {
            let params = call.params();
            refuse_given(
                &call,
                [
                    ("mode", params.mode.is_some()),
                    ("keepLocal", params.keep_local.is_some()),
                    ("keepRemote", params.keep_remote.is_some()),
                    ("storage", params.storage.is_some()),
                ],
            )?;
            let now = call.require::<dyn Clock>()?.now();
            let tx = call.tx()?;
            if let Some(Some(storage)) = &params.storage {
                hold(tx, storage).await?;
            }
            let row = schedule::Entity::find_by_id(params.id.to_string())
                .lock_exclusive()
                .one(tx)
                .await?
                .ok_or_else(|| missing(&params.id))?;
            if row.is_off() && !is_admin(&call) {
                return Err(KeelError::conflict(TURNED_OFF).param("site", row.domain.as_str()));
            }
            let mode = params
                .mode
                .map_or_else(|| row.mode.clone(), |mode| mode.as_str().to_owned());
            let text = if mode == schedule::OFF && params.timing.is_left_out() {
                row.schedule.clone()
            } else {
                params.timing.expression()?
            };
            let (text, next_at) = names::next_run(&text, now)?;
            let keep = params.keep.map_or(row.keep, stored);
            let places = Places {
                keep_local: match params.keep_local {
                    Some(number) => number.map(stored),
                    None => row.keep_local,
                },
                keep_remote: match (params.keep_remote, &params.storage) {
                    (number, Some(None)) => Some(number.flatten().map_or(0, stored)),
                    (Some(number), _) => number.map(stored),
                    (None, _) => row.keep_remote,
                },
                storage: params
                    .storage
                    .clone()
                    .unwrap_or_else(|| row.storage_id.clone()),
            };
            if params.keep_local.is_some()
                || params.keep_remote.is_some()
                || params.storage.is_some()
            {
                sound(
                    places.keep_local.unwrap_or(keep),
                    places.keep_remote,
                    places.storage.as_deref(),
                )?;
            }
            let places = untied(tx, places, Some(&row), keep, params.storage.is_some()).await?;
            let mut row = row.into_active_model();
            row.schedule = Set(text);
            row.keep = Set(keep);
            row.next_at = Set(next_of(&mode, next_at)?);
            row.mode = Set(mode);
            row.keep_local = Set(places.keep_local);
            row.keep_remote = Set(places.keep_remote);
            row.storage_id = Set(places.storage);
            row.updated_at = Set(now);
            Ok(row.update(tx).await?)
        })
}

struct Places {
    keep_local: Option<i32>,
    keep_remote: Option<i32>,
    storage: Option<String>,
}

async fn untied<C: ConnectionTrait>(
    db: &C,
    mut places: Places,
    before: Option<&schedule::Model>,
    keep: i32,
    is_storage_given: bool,
) -> Result<Places> {
    if before.is_none_or(|row| row.keep_local.is_none()) && places.keep_local == Some(keep) {
        places.keep_local = None;
    }
    if before.is_none_or(|row| row.keep_remote.is_none()) && is_storage_given {
        let rule = rule::of_sites().one(db).await?;
        let is_as_ruled = match (&places.storage, Plan::of(rule.as_ref(), None).remote) {
            (None, None) => true,
            (Some(storage), Some(ruled)) => {
                *storage == ruled.storage && places.keep_remote == i32::try_from(ruled.keep).ok()
            }
            _ => false,
        };
        if is_as_ruled {
            places.keep_remote = None;
            places.storage = None;
        }
    }
    Ok(places)
}

fn sections(form: Form) -> Form {
    Timing::shown(
        form.page("when", Timing::FIELDS)
            .show_if(COPIED)
            .page("keeping", ["keepLocal", "storage", "keepRemote", "keep"])
            .show_if(COPIED),
    )
    .field("keepRemote")
    .show_if("storage")
    .field("keep")
    .show_if(FOR_EVERYBODY_ELSE)
}

pub(crate) fn delete() -> FunctionDef {
    function::<Batch, Deleted>(DELETE)
        .kind(Kind::Action)
        .access(Level::User, MANAGE)
        .key("ids")
        .owned::<schedule::Entity>()
        .handler(|call: Call<Batch>| async move {
            let ids: Vec<String> = call.params().ids.iter().map(ToString::to_string).collect();
            let tx = call.tx()?;
            let rows = schedule::Entity::find()
                .filter(schedule::Column::Id.is_in(ids))
                .order_by_asc(schedule::Column::Id)
                .lock_exclusive()
                .all(tx)
                .await?;
            if !is_admin(&call)
                && let Some(ruled) = rows.iter().find(|row| row.is_ruled())
            {
                return Err(KeelError::conflict(RULED).param("site", ruled.domain.as_str()));
            }
            let gone = schedule::Entity::delete_many()
                .filter(schedule::Column::Id.is_in(rows.into_iter().map(|row| row.id)))
                .exec(tx)
                .await?;
            Ok(Deleted {
                deleted: gone.rows_affected,
            })
        })
}

async fn load<C: ConnectionTrait>(db: &C, id: &Id) -> Result<schedule::Model> {
    schedule::Entity::find_by_id(id.to_string())
        .one(db)
        .await?
        .ok_or_else(|| missing(id))
}

fn missing(id: &Id) -> KeelError {
    KeelError::not_found(MISSING).param("id", id.to_string())
}

fn owner_of(account: &str, domain: &str) -> Result<Id> {
    account
        .parse()
        .map_err(|_| KeelError::internal(run::SITE_ROW).param("site", domain))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_site_whose_owner_cannot_be_read_is_named() {
        let error = owner_of("not-an-id", "example.org").unwrap_err();
        assert_eq!(error.params()["site"], "example.org");
        assert_eq!(
            keel_testkit::unfilled(include_str!("../i18n/en.json"), error.key(), error.params()),
            Some(Vec::new()),
            "{error:?}"
        );
    }
}
