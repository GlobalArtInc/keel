use std::collections::BTreeSet;

use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::chrono_tz::Tz;
use keel::sdk::sea_orm::sea_query::Expr;
use keel::sdk::sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder, QuerySelect};
use keel::sdk::serde_json;
use keel::sdk::system::{TaskRunner, TaskSpec, Texts};
use keel_hosting_web::api::{Sites, site_choices};
use keel_system::backup::api::Copies;

use crate::back::{self, Found};
use crate::rebuild::Share;
use crate::run::{self, APPLY, Missing, Restored};
use crate::{
    CLASS, COPY_SETTLED, MANAGE, OWN_CHANGES, READ, backup, listed, names, part, parting, rebuild,
    rule, schedule,
};

pub(crate) const LIST: &str = "hosting.backup.list";
pub(crate) const SITE_COPIES: &str = "hosting.backup.site.list";
pub(crate) const SITES: &str = "hosting.backup.sites";
pub(crate) const DUE: &str = "hosting.backup.due";

pub(crate) const CREATE: &str = "hosting.backup.create";
const RESTORE: &str = "hosting.backup.restore";
const PREVIEW: &str = "hosting.backup.preview";
const DELETE: &str = "hosting.backup.delete";
const DOWNLOAD: &str = "hosting.backup.download";
pub(crate) const RUN: &str = "hosting.backup.run";
const SITE_LIST: &str = "hosting.site.list";
const SEND: &str = "hosting.backup.send";
const WITHOUT_ARCHIVE: &str = "!available";
const RESTORES: &str = "hosting.backup.confirm.restore";
const ADDED_STAY: &str = "hosting.backup.confirm.added_stay";
const RESTORES_POSTGRES: &str = "hosting.backup.confirm.postgres";
pub(crate) const INCOMPLETE: &str = "hosting.backup.confirm.incomplete";
const WITHOUT_DATABASES: &str = "hosting.backup.confirm.missing";
const WITHOUT_MAILBOXES: &str = "hosting.backup.confirm.missing_mailboxes";
const HOLDS_DATABASES: &str = "hosting.backup.confirm.holds_databases";
const HOLDS_MAILBOXES: &str = "hosting.backup.confirm.holds_mailboxes";
const HELD_SHOWN: usize = 10;
const FROM_HERE: &str = "hosting.backup.confirm.from_here";
const FROM_STORAGE_MIB: &str = "hosting.backup.confirm.from_storage_mib";
const FROM_STORAGE_GIB: &str = "hosting.backup.confirm.from_storage_gib";
const MIB: u64 = 1 << 20;
const GIB: u64 = 1 << 30;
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
struct Applied {
    id: Id,
    #[serde(default)]
    share: Option<Share>,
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

pub(crate) fn created_at() -> Column {
    Column::new("createdAt", ColumnType::Datetime).sortable()
}

pub(crate) fn stage() -> Column {
    Column::new("stage", ColumnType::Status).map(listed::STAGE_TONES)
}

pub(crate) fn bytes() -> Column {
    Column::new("bytes", ColumnType::Bytes).sortable()
}

pub(crate) fn places() -> Column {
    Column::new("places", ColumnType::Tags)
}

pub(crate) fn reason() -> Column {
    Column::new("reason", ColumnType::Text).message()
}

pub(crate) fn scheduled() -> Column {
    Column::new("scheduled", ColumnType::Boolean)
}

pub(crate) fn list() -> FunctionDef {
    let screen = List::new("hosting.backup.list.title")
        .search(["domain"])
        .column(
            Column::new("domain", ColumnType::Text)
                .icon_from("icon")
                .sortable()
                .primary(),
        )
        .column(created_at())
        .column(stage())
        .column(places())
        .column(reason())
        .column(bytes())
        .column(scheduled())
        .column(
            Column::new("accountId", ColumnType::Text)
                .level(Level::Reseller)
                .filter_remote("keel.account.options"),
        );
    copies(LIST, screen, listed::Listing::ByDate)
}

pub(crate) fn site_list() -> FunctionDef {
    let screen = List::new("hosting.backup.site.list.title")
        .scope([listed::SCOPE_SITE])
        .column(created_at().primary())
        .column(stage())
        .column(bytes())
        .column(places())
        .column(reason())
        .column(scheduled());
    copies(SITE_COPIES, screen, listed::Listing::OfASite)
}

fn copies(name: &str, screen: List, listing: listed::Listing) -> FunctionDef {
    let screen = screen
        .action(
            Action::new("create", ActionRole::New)
                .screen(CREATE)
                .params([("site", "$screen.params.site")])
                .icon("plus"),
        )
        .action(
            Action::new("download", ActionRole::Download)
                .function(DOWNLOAD)
                .params([("id", "$id")])
                .hidden_if(WITHOUT_ARCHIVE),
        )
        .action(
            Action::new("restore", ActionRole::Button)
                .function(RESTORE)
                .params([("id", "$id")])
                .icon("history")
                .hidden_if(WITHOUT_ARCHIVE)
                .confirm_with(ConfirmDetails {
                    destructive: true,
                    items: Some("domain".to_owned()),
                    input: None,
                    from: Some(PREVIEW.to_owned()),
                }),
        )
        .action(
            Action::new("send", ActionRole::Group)
                .function(SEND)
                .icon("upload")
                .hidden_if("!sendable"),
        )
        .action(
            Action::new("delete", ActionRole::Delete)
                .function(DELETE)
                .confirm_with(ConfirmDetails {
                    destructive: true,
                    items: Some("domain".to_owned()),
                    input: Some(ConfirmInput::Count),
                    from: Some(parting::PREVIEW.to_owned()),
                }),
        )
        .action(Action::new("refresh", ActionRole::Refresh))
        .row_actions(["download", "restore", "send", "delete"])
        .empty("hosting.backup.empty", Some("create"))
        .invalidate_on([OWN_CHANGES, COPY_SETTLED]);
    function::<ListQuery, Page<listed::Listed>>(name)
        .kind(Kind::List)
        .access(Level::User, READ)
        .owned::<backup::Entity>()
        .ui(screen)
        .default_sort("createdAt", SortDir::Desc)
        .source(listing)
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
            .submit("hosting.backup.create.submit")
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
    function::<Applied, Restored>(APPLY)
        .kind(Kind::Action)
        .mode(Mode::Read)
        .access(Level::User, MANAGE)
        .owned::<backup::Entity>()
        .internal()
        .class(CLASS)
        .handler(|call: Call<Applied>| async move {
            let Applied { id, share } = call.params();
            run::restore(&call, id, share.as_ref()).await
        })
}

pub(crate) fn preview() -> FunctionDef {
    function::<Pick, ConfirmPreview>(PREVIEW)
        .kind(Kind::Get)
        .access(Level::User, MANAGE)
        .owned::<backup::Entity>()
        .handler(|call: Call<Pick>| async move {
            let row = run::finished(call.db(), &call.params().id).await?;
            let coming = Found::of(&call, &row).await?.coming(&row)?;
            let missing = run::not_coming_back(&call, &row).await?;
            let texts = call.require::<dyn Texts>()?;
            let lang = &call.principal().lang;
            let stored = coming.map(|coming| coming.bytes);
            Ok(previewed(
                row,
                call.tz(),
                stored,
                &missing,
                |key, params| texts.text(lang, key, params),
            ))
        })
}

fn previewed(
    row: backup::Model,
    tz: Tz,
    stored: Option<u64>,
    missing: &Missing,
    say: impl Fn(&str, &Value) -> Option<String>,
) -> ConfirmPreview {
    let mut said = vec![(RESTORES, Value::Null), (ADDED_STAY, Value::Null)];
    if !row.postgres.0.is_empty() {
        said.push((RESTORES_POSTGRES, Value::Null));
    }
    if row.is_incomplete() {
        said.push((INCOMPLETE, json!({ "count": row.left_out })));
    }
    said.push(stored.map_or((FROM_HERE, Value::Null), from_storage));
    let line = |(key, params): (&str, Value)| say(key, &params).unwrap_or_else(|| key.to_owned());
    let listed = |names: Vec<&str>| {
        let (shown, rest) = names.split_at(names.len().min(HELD_SHOWN));
        let shown = shown.join(", ");
        if rest.is_empty() {
            shown
        } else {
            line((
                rebuild::MORE,
                json!({ "names": shown, "count": rest.len() }),
            ))
        }
    };
    let warned: Vec<String> = [
        (WITHOUT_DATABASES, &missing.databases),
        (WITHOUT_MAILBOXES, &missing.mailboxes),
    ]
    .into_iter()
    .filter(|(_, names)| !names.is_empty())
    .map(|(key, names)| {
        let names = names.iter().map(String::as_str).collect();
        line((key, json!({ "names": listed(names) })))
    })
    .collect();
    let banner = (!warned.is_empty()).then(|| warned.join(" "));
    let text: Vec<String> = said.into_iter().map(line).collect();
    let databases = row.databases.0.iter().chain(&row.postgres.0);
    let mut items = vec![parting::dated(&row.domain, row.created_at, tz)];
    for (key, names) in [
        (HOLDS_DATABASES, databases.map(String::as_str).collect()),
        (
            HOLDS_MAILBOXES,
            row.mailboxes
                .0
                .iter()
                .map(String::as_str)
                .collect::<Vec<_>>(),
        ),
    ] {
        if !names.is_empty() {
            items.push(line((key, json!({ "names": listed(names) }))));
        }
    }
    ConfirmPreview {
        banner_status: banner.is_some().then_some(NoteTone::Warning),
        banner,
        text: Some(text.join(" ")),
        items,
        ..ConfirmPreview::default()
    }
}

pub(crate) fn from_storage(bytes: u64) -> (&'static str, Value) {
    if bytes < GIB {
        return (FROM_STORAGE_MIB, json!({ "size": bytes.div_ceil(MIB) }));
    }
    let tenths = bytes.saturating_mul(10).div_ceil(GIB);
    let size = format!("{}.{}", tenths / 10, tenths % 10);
    (FROM_STORAGE_GIB, json!({ "size": size }))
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
            let row = run::finished(call.db(), &call.params().id).await?;
            let name = names::download_of(&row.domain, row.created_at);
            let download = match Found::of(&call, &row).await? {
                Found::Here(path) => Download::file(name, CONTENT_TYPE, path),
                Found::Stored { copy, .. } => {
                    let opened = back::opened(&call, &row, copy).await?;
                    Download::new(name, CONTENT_TYPE, opened.body).sized(opened.size)
                }
            };
            Ok(download.into())
        })
}

pub(crate) fn sites() -> FunctionDef {
    function::<OptionsQuery, Choices>(SITES)
        .kind(Kind::Options)
        .access(Level::User, READ)
        .unowned()
        .handler(|call: Call<OptionsQuery>| async move {
            let query = call.params();
            if !query.values.is_empty() {
                return site_choices(&call, &query.values).await;
            }
            if query.search.parse::<Id>().is_ok() {
                return site_choices(&call, std::slice::from_ref(&query.search)).await;
            }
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
            rebuild::note(&call, tx).await?;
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

pub(crate) async fn ready<P>(call: &Call<P>, mut sites: Vec<String>) -> Result<Vec<String>> {
    if sites.is_empty() {
        return Ok(sites);
    }
    let awaited = rebuild::awaited(call.db()).await?;
    let named = sites.len();
    sites.retain(|site| !awaited.contains(site));
    if sites.len() < named {
        tracing::info!(
            sites = named - sites.len(),
            "sites that wait for their restore are left out of the scheduled backups"
        );
    }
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

pub(crate) fn run_of(site: &str, principal: Principal, request_id: &str) -> TaskSpec {
    TaskSpec {
        function: RUN.to_owned(),
        params: json!({ "site": site }),
        principal,
        class: CLASS.to_owned(),
        sequence: Vec::new(),
        resumable: false,
        request_id: Some(request_id.to_owned()),
    }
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
                .spawn(run_of(&site, ctx.principal().clone(), ctx.request_id()))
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
    use crate::STATE_ACTIVE;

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
    fn a_restore_names_the_rights_it_leaves_out_and_where_the_backup_comes_from() {
        let now = DateTime::<Utc>::UNIX_EPOCH;
        let asked = |postgres: &[&str], stored: Option<u64>, missing: &Missing| {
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
                local: stored.is_none(),
                digest: None,
                tag: None,
                storage_id: None,
                keep_remote: None,
                unsent: None,
                left_out: None,
                left_out_first: None,
                created_at: now,
                updated_at: now,
            };
            previewed(row, Tz::UTC, stored, missing, |key, params| {
                let shown = params.get("names").unwrap_or(&params["size"]);
                Some(format!("<{key}{shown}>"))
            })
        };
        let shown =
            |postgres: &[&str], stored: Option<u64>| asked(postgres, stored, &Missing::default());
        let plain = shown(&[], None);
        assert_eq!(
            plain.text,
            Some(format!(
                "<{RESTORES}null> <{ADDED_STAY}null> <{FROM_HERE}null>"
            ))
        );
        let date = "a.org, 1970-01-01 00:00".to_owned();
        let held = |names: &str| format!("<{HOLDS_DATABASES}\"{names}\">");
        assert_eq!(plain.items, [date.clone(), held("wp")]);
        assert_eq!(shown(&["shop"], None).items, [date, held("wp, shop")]);
        let many = shown(&["a", "b", "c", "d", "e", "f", "g", "h", "i", "j"], None);
        let more = rebuild::MORE;
        assert!(many.items[1].contains(more), "{:?}", many.items);
        assert!(!many.items[1].contains(", j"), "{:?}", many.items);
        assert_eq!((plain.banner, plain.banner_status), (None, None));
        let named = |names: &[&str]| names.iter().map(|name| (*name).to_owned()).collect();
        let warned = asked(
            &[],
            None,
            &Missing {
                databases: named(&["wp"]),
                mailboxes: named(&["info@a.org", "pay@a.org"]),
            },
        );
        assert_eq!(warned.banner_status, Some(NoteTone::Warning));
        assert_eq!(
            warned.banner,
            Some(format!(
                "<{WITHOUT_DATABASES}\"wp\"> <{WITHOUT_MAILBOXES}\"info@a.org, pay@a.org\">"
            ))
        );
        let lost = |kind: &str| (0..12).map(|index| format!("{kind}{index}")).collect();
        let many = Missing {
            databases: lost("db"),
            mailboxes: lost("box"),
        };
        let banner = asked(&[], None, &many).banner.expect("a banner");
        assert_eq!(banner.matches(more).count(), 2, "{banner}");
        for (name, is_named) in [
            ("db9", true),
            ("db10", false),
            ("box9", true),
            ("box10", false),
        ] {
            assert_eq!(banner.contains(name), is_named, "{name}: {banner}");
        }
        assert_eq!(
            shown(&["shop"], Some(1)).text,
            Some(format!(
                "<{RESTORES}null> <{ADDED_STAY}null> <{RESTORES_POSTGRES}null> <{FROM_STORAGE_MIB}1>"
            ))
        );
        assert_eq!(
            shown(&[], Some(GIB + 1)).text,
            Some(format!(
                "<{RESTORES}null> <{ADDED_STAY}null> <{FROM_STORAGE_GIB}\"1.1\">"
            ))
        );
    }
}
