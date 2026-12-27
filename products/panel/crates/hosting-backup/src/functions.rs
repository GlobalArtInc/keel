use std::collections::BTreeSet;
use std::path::PathBuf;

use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::sea_orm::sea_query::Expr;
use keel::sdk::sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder, QuerySelect};
use keel::sdk::serde_json;
use keel::sdk::system::{TaskRunner, TaskSpec, Texts};
use keel::sdk::tokio;
use keel_hosting_web::api::Sites;
use keel_system::backup::api::Copies;

use crate::config::BackupConfig;
use crate::run::{self, APPLY, NOT_READY, Restored};
use crate::{
    CLASS, MANAGE, READ, STATE_ACTIVE, STATE_ERROR, STATE_PENDING, backup, listed, names, part,
    rule, schedule,
};

pub(crate) const LIST: &str = "hosting.backup.list";
pub(crate) const SITES: &str = "hosting.backup.sites";
pub(crate) const DUE: &str = "hosting.backup.due";

pub(crate) const CREATE: &str = "hosting.backup.create";
const RESTORE: &str = "hosting.backup.restore";
const PREVIEW: &str = "hosting.backup.preview";
const DELETE: &str = "hosting.backup.delete";
const DOWNLOAD: &str = "hosting.backup.download";
const RUN: &str = "hosting.backup.run";
const SITE_LIST: &str = "hosting.site.list";
const GONE: &str = "hosting.backup.error.gone";
const RESTORES: &str = "hosting.backup.confirm.restore";
const RESTORES_POSTGRES: &str = "hosting.backup.confirm.postgres";
const CONTENT_TYPE: &str = "application/zstd";
const CHOICES: u32 = 20;

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Pick {
    id: Id,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct SitePick {
    #[schemars(extend("x-keel" = json!({ "options": SITES })))]
    site: Id,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Batch {
    #[schemars(length(min = 1))]
    ids: Vec<Id>,
    #[serde(default)]
    everywhere: bool,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Deleted {
    deleted: u64,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Nothing {}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Started {
    started: u64,
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde")]
struct SiteChoice {
    id: String,
    domain: String,
}

pub(crate) fn list() -> FunctionDef {
    function::<ListQuery, Page<listed::Listed>>(LIST)
        .kind(Kind::List)
        .access(Level::User, READ)
        .owned::<backup::Entity>()
        .ui(List::new("hosting.backup.list.title")
            .search(["domain"])
            .scope([listed::SCOPE_SITE])
            .column(Column::new("domain", ColumnType::Text).sortable().primary())
            .column(Column::new("createdAt", ColumnType::Datetime).sortable())
            .column(Column::new("bytes", ColumnType::Number).sortable())
            .column(Column::new("scheduled", ColumnType::Boolean))
            .column(
                Column::new("state", ColumnType::Status)
                    .map([
                        (STATE_PENDING, Tone::Neutral),
                        (STATE_ACTIVE, Tone::Success),
                        (STATE_ERROR, Tone::Danger),
                    ])
                    .filter_options([STATE_PENDING, STATE_ACTIVE, STATE_ERROR]),
            )
            .column(Column::new("error", ColumnType::Text).message())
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
            .action(
                Action::new("download", ActionRole::Download)
                    .function(DOWNLOAD)
                    .params([("id", "$id")]),
            )
            .action(
                Action::new("restore", ActionRole::Button)
                    .function(RESTORE)
                    .params([("id", "$id")])
                    .icon("history")
                    .confirm_with(ConfirmDetails {
                        destructive: true,
                        items: Some("domain".to_owned()),
                        input: None,
                        from: Some(PREVIEW.to_owned()),
                    }),
            )
            .action(
                Action::new("delete", ActionRole::Delete)
                    .function(DELETE)
                    .confirm_with(ConfirmDetails {
                        destructive: true,
                        items: Some("domain".to_owned()),
                        input: Some(ConfirmInput::Count),
                        ..ConfirmDetails::default()
                    }),
            )
            .action(Action::new("refresh", ActionRole::Refresh))
            .row_actions(["download", "restore", "delete"])
            .empty("hosting.backup.empty", Some("create"))
            .invalidate_on(["hosting.backup.*"]))
        .default_sort("createdAt", SortDir::Desc)
        .source(listed::Listing)
}

pub(crate) fn create() -> FunctionDef {
    function::<SitePick, backup::Model>(CREATE)
        .kind(Kind::Form)
        .mode(Mode::Read)
        .access(Level::User, MANAGE)
        .unowned()
        .class(CLASS)
        .ui(Form::new("hosting.backup.create.title")
            .page("main", ["site"])
            .result(ScreenResult::Task))
        .handler(|call: Call<SitePick>| async move {
            let site = call.params().site;
            run::take(&call, &site, false).await
        })
}

pub(crate) fn restore() -> FunctionDef {
    function::<Pick, TaskRef>(RESTORE)
        .kind(Kind::Action)
        .access(Level::User, MANAGE)
        .owned::<backup::Entity>()
        .ui(ActionScreen::new("hosting.backup.restore.title"))
        .handler(|call: Call<Pick>| async move {
            let id = call.params().id;
            run::queue_restore(&call, &id).await
        })
}

pub(crate) fn apply() -> FunctionDef {
    function::<Pick, Restored>(APPLY)
        .kind(Kind::Action)
        .mode(Mode::Read)
        .access(Level::User, MANAGE)
        .owned::<backup::Entity>()
        .internal()
        .class(CLASS)
        .handler(|call: Call<Pick>| async move {
            let id = call.params().id;
            run::restore(&call, &id).await
        })
}

pub(crate) fn preview() -> FunctionDef {
    function::<Pick, ConfirmPreview>(PREVIEW)
        .kind(Kind::Get)
        .access(Level::User, MANAGE)
        .owned::<backup::Entity>()
        .handler(|call: Call<Pick>| async move {
            let row = run::load(call.db(), &call.params().id).await?;
            run::refuse_away(&row)?;
            let texts = call.require::<dyn Texts>()?;
            let lang = &call.principal().lang;
            Ok(previewed(row, |key| texts.text(lang, key, &Value::Null)))
        })
}

fn previewed(row: backup::Model, say: impl Fn(&str) -> Option<String>) -> ConfirmPreview {
    let mut keys = vec![RESTORES];
    if !row.postgres.0.is_empty() {
        keys.push(RESTORES_POSTGRES);
    }
    let text: Vec<String> = keys
        .into_iter()
        .map(|key| say(key).unwrap_or_else(|| key.to_owned()))
        .collect();
    ConfirmPreview {
        text: Some(text.join(" ")),
        items: vec![row.domain],
        ..ConfirmPreview::default()
    }
}

pub(crate) fn delete() -> FunctionDef {
    function::<Batch, Deleted>(DELETE)
        .kind(Kind::Action)
        .access(Level::User, MANAGE)
        .key("ids")
        .owned::<backup::Entity>()
        .handler(|call: Call<Batch>| async move {
            let params = call.params();
            let ids: Vec<String> = params.ids.iter().map(ToString::to_string).collect();
            let chosen = backup::Column::Id.is_in(ids);
            let copies = call.require::<dyn Copies>()?;
            let tx = call.tx()?;
            let parted = if params.everywhere {
                part::everywhere(tx, copies.as_ref(), chosen).await?
            } else {
                let now = call.require::<dyn Clock>()?.now();
                part::here(tx, copies.as_ref(), now, chosen).await?
            };
            run::forget_after_commit(&call, parted.files)?;
            Ok(Deleted {
                deleted: parted.backups,
            })
        })
}

pub(crate) fn download() -> FunctionDef {
    function::<Pick, DownloadFile>(DOWNLOAD)
        .access(Level::User, READ)
        .owned::<backup::Entity>()
        .download(|call: Call<Pick>| async move {
            let id = call.params().id;
            let row = run::load(call.db(), &id).await?;
            if row.state != STATE_ACTIVE {
                return Err(KeelError::conflict(NOT_READY).param("id", id.to_string()));
            }
            run::refuse_away(&row)?;
            let path = PathBuf::from(call.config::<BackupConfig>()?.archive_path(&row.file));
            if tokio::fs::symlink_metadata(&path).await.is_err() {
                return Err(KeelError::not_found(GONE).param("id", id.to_string()));
            }
            Ok(Download::file(
                names::download_of(&row.domain, row.created_at),
                CONTENT_TYPE,
                path,
            )
            .into())
        })
}

pub(crate) fn sites() -> FunctionDef {
    function::<OptionsQuery, Choices>(SITES)
        .kind(Kind::Options)
        .access(Level::User, READ)
        .unowned()
        .handler(|call: Call<OptionsQuery>| async move {
            let query = call.params();
            let limit = if query.limit == 0 {
                CHOICES
            } else {
                query.limit.min(CHOICES)
            };
            let page = call
                .invoke(
                    SITE_LIST,
                    json!({ "page": 1, "pageSize": limit, "search": query.search }),
                )
                .await?;
            let rows: Vec<SiteChoice> = serde_json::from_value(page["data"].clone())?;
            Ok(Choices {
                data: rows
                    .into_iter()
                    .map(|site| Choice::new(site.id, site.domain))
                    .collect(),
                more: false,
                total: None,
            })
        })
}

pub(crate) fn scheduled_run() -> FunctionDef {
    function::<SitePick, backup::Model>(RUN)
        .kind(Kind::Action)
        .mode(Mode::Read)
        .level(Level::Admin)
        .unowned()
        .internal()
        .class(CLASS)
        .handler(|call: Call<SitePick>| async move {
            let site = call.params().site;
            run::take(&call, &site, true).await
        })
}

pub(crate) fn due() -> FunctionDef {
    function::<Nothing, Started>(DUE)
        .kind(Kind::Action)
        .level(Level::Admin)
        .unowned()
        .internal()
        .handler(|call: Call<Nothing>| async move {
            let now = call.require::<dyn Clock>()?.now();
            let tx = call.tx()?;
            let taking = call.require::<run::Taking>()?;
            let left = run::interrupt(tx, now, &taking).await?;
            if left > 0 {
                tracing::warn!(
                    rows = left,
                    "site backups whose tasks are over were still pending; their outcome could not be written"
                );
            }
            let is_rule_due = rule_came_due(tx, now).await?;
            let mut due = schedule::Entity::find()
                .filter(schedule::Column::Mode.eq(schedule::OWN))
                .filter(schedule::Column::NextAt.lte(now))
                .order_by_asc(schedule::Column::Id)
                .lock_exclusive()
                .all(tx)
                .await?;
            due.sort_by_key(|row| row.next_at);
            let mut sites = Vec::with_capacity(due.len());
            for row in due {
                let (_, next) = names::next_run(&row.schedule, now)?;
                schedule::Entity::update_many()
                    .col_expr(schedule::Column::NextAt, Expr::value(next))
                    .col_expr(schedule::Column::UpdatedAt, Expr::value(now))
                    .filter(schedule::Column::Id.eq(row.id.as_str()))
                    .exec(tx)
                    .await?;
                sites.push(row.site_id);
            }
            if is_rule_due {
                sites.extend(under_the_rule(&call, tx).await?);
            }
            if call.require::<dyn Components>()?.paused(DUE) {
                tracing::info!(
                    skipped = sites.len(),
                    "the site backups are turned off, so the scheduled ones that came due are left out"
                );
                return Ok(Started { started: 0 });
            }
            let sites = ready(&call, sites).await?;
            let started = u64::try_from(sites.len()).unwrap_or(u64::MAX);
            spawn_after_commit(&call, sites)?;
            Ok(Started { started })
        })
}

async fn rule_came_due(tx: &Db, now: DateTime<Utc>) -> Result<bool> {
    let Some(rule) = rule::of_sites()
        .lock_exclusive()
        .one(tx)
        .await?
        .filter(|rule| rule.enabled && rule.next_at <= now)
    else {
        return Ok(false);
    };
    let (_, next) = names::next_run(&rule.schedule, now)?;
    rule::Entity::update_many()
        .col_expr(rule::Column::NextAt, Expr::value(next))
        .col_expr(rule::Column::UpdatedAt, Expr::value(now))
        .filter(rule::Column::Id.eq(rule.id.as_str()))
        .exec(tx)
        .await?;
    Ok(true)
}

pub(crate) async fn under_the_rule<P>(call: &Call<P>, tx: &Db) -> Result<Vec<String>> {
    let excepted: BTreeSet<String> = schedule::Entity::find()
        .select_only()
        .column(schedule::Column::SiteId)
        .into_tuple::<String>()
        .all(tx)
        .await?
        .into_iter()
        .collect();
    let mut sites = call.require::<dyn Sites>()?.standing(tx).await?;
    sites.retain(|site| !excepted.contains(site));
    Ok(sites)
}

async fn ready<P>(call: &Call<P>, sites: Vec<String>) -> Result<Vec<String>> {
    if sites.is_empty() || !run::databases_paused(call)? {
        return Ok(sites);
    }
    let mut ready = Vec::with_capacity(sites.len());
    for site in sites {
        let held = match site.parse::<Id>() {
            Ok(id) => run::databases_of(call, &id).await,
            Err(_) => Err(KeelError::internal(run::SITE_ROW).param("site", site.as_str())),
        };
        match held {
            Ok(databases) if databases.is_empty() => ready.push(site),
            Ok(databases) => tracing::info!(
                site,
                databases = databases.len(),
                "the databases are turned off, so the scheduled backup of a site with databases on this server is left out"
            ),
            Err(error) => {
                tracing::warn!(
                    site,
                    error = %error,
                    "the databases of a site could not be read; its scheduled backup starts and says why itself"
                );
                ready.push(site);
            }
        }
    }
    Ok(ready)
}

fn spawn_after_commit<P>(call: &Call<P>, sites: Vec<String>) -> Result<()> {
    if sites.is_empty() {
        return Ok(());
    }
    let runner = call.require::<dyn TaskRunner>()?;
    call.after_commit(move |ctx| async move {
        let mut outcome = Ok(());
        for site in sites {
            let spawned = runner
                .spawn(TaskSpec {
                    function: RUN.to_owned(),
                    params: json!({ "site": site }),
                    principal: ctx.principal().clone(),
                    class: CLASS.to_owned(),
                    sequence: Vec::new(),
                    resumable: false,
                    request_id: Some(ctx.request_id().to_owned()),
                })
                .await;
            if let Err(error) = spawned {
                tracing::error!(
                    site,
                    error = %error,
                    "the scheduled backup of a site could not be started; the other sites go on"
                );
                outcome = outcome.and(Err(error));
            }
        }
        outcome
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_restore_is_asked_for_in_a_write_and_nothing_that_waits_for_the_host_holds_one() {
        assert_eq!(restore().mode(), Mode::Write);
        assert!(apply().is_internal());
        for def in [create(), scheduled_run(), apply()] {
            assert_eq!(def.mode(), Mode::Read, "{}", def.name());
            assert_eq!(def.class(), CLASS, "{}", def.name());
        }
    }

    #[test]
    fn a_restore_names_the_rights_it_leaves_out_only_where_the_backup_holds_postgres() {
        let now = keel::sdk::chrono::Utc::now();
        let shown = |postgres: &[&str]| {
            let row = backup::Model {
                id: "b1".to_owned(),
                account_id: "a1".to_owned(),
                site_id: "s1".to_owned(),
                domain: "a.org".to_owned(),
                file: "keel-panel-b1.tar.zst".to_owned(),
                bytes: None,
                databases: backup::Names(vec!["wp".to_owned()]),
                postgres: backup::Names(postgres.iter().map(|name| (*name).to_owned()).collect()),
                mailboxes: backup::Names::default(),
                scheduled: false,
                state: STATE_ACTIVE.to_owned(),
                error: None,
                local: true,
                digest: None,
                tag: None,
                storage_id: None,
                keep_remote: None,
                unsent: None,
                created_at: now,
                updated_at: now,
            };
            previewed(row, |key| Some(format!("<{key}>")))
        };
        let plain = shown(&[]);
        assert_eq!(plain.text, Some(format!("<{RESTORES}>")));
        assert_eq!(plain.items, ["a.org"]);
        assert_eq!(
            shown(&["shop"]).text,
            Some(format!("<{RESTORES}> <{RESTORES_POSTGRES}>"))
        );
    }
}
