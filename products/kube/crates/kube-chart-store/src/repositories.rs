use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::escape_like;
use keel::sdk::sea_orm::sea_query::Expr;
use keel::sdk::sea_orm::sea_query::extension::postgres::PgExpr;
use keel::sdk::sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder, QuerySelect};
use keel::sdk::system::PermissionCatalogue;
use keel_kube_clusters::api::CLUSTER_PARAM;

use crate::address::RepositoryKind;
use crate::change::{CREATE, DELETE, EDIT, MANAGE, REFRESH, RepositoryPick, missing};
use crate::entity::repository;
use crate::reason;
use crate::words::Words;

pub(crate) const LIST: &str = "kube.chart.repository.list";
pub(crate) const OPTIONS: &str = "kube.chart.repository.options";
pub(crate) const READ: &str = "kube.chart.read";
pub(crate) const CLUSTER_CONTEXT: &str = "$screen.params.cluster";
const GET: &str = "kube.chart.repository.get";
const FAILED: &str = "error";
const MAX_OPTIONS: u32 = 100;
const STATES: [(&str, Tone); 3] = [
    ("new", Tone::Neutral),
    ("ready", Tone::Success),
    (FAILED, Tone::Danger),
];

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "ChartRepository",
    rename_all = "camelCase"
)]
struct Listed {
    id: String,
    name: String,
    state: String,
    state_text: Option<String>,
    kind: String,
    url: String,
    login: Option<String>,
    charts: i32,
    read_at: Option<DateTime<Utc>>,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "ChartRepositoryForm",
    rename_all = "camelCase"
)]
struct Opened {
    id: String,
    name: String,
    kind: String,
    url: String,
    login: Option<String>,
    has_password: bool,
}

pub(crate) struct Standing {
    pub id: String,
    pub name: String,
    pub reason: Option<String>,
    pub charts: i32,
    pub is_cut: bool,
    pub read_at: Option<DateTime<Utc>>,
}

impl Standing {
    pub(crate) async fn all(db: &Db, words: &Words) -> Result<Vec<Self>> {
        let rows = repository::Entity::find()
            .order_by_asc(repository::Column::Name)
            .all(db)
            .await?;
        Ok(rows
            .into_iter()
            .map(|row| Self {
                reason: row.error.as_deref().map(|code| told(words, code)),
                id: row.id,
                name: row.name,
                charts: row.charts,
                is_cut: row.is_cut,
                read_at: row.read_at,
            })
            .collect())
    }
}

fn may_edit(call: &Call<ListQuery>) -> Result<bool> {
    let principal = call.principal();
    Ok(principal.scope.admits_write()
        && principal.scope.admits(EDIT)
        && call
            .require::<dyn PermissionCatalogue>()?
            .holds(principal, MANAGE))
}

pub(crate) fn unread<'a>(
    call: &Call<ListQuery>,
    standing: &'a [Standing],
    words: &Words,
) -> Result<Option<(&'a Standing, Notice)>> {
    let Some((one, reason)) = standing
        .iter()
        .find_map(|one| one.reason.as_ref().map(|reason| (one, reason)))
    else {
        return Ok(None);
    };
    let notice = Notice::new(words.say(
        "kube.chart.repository.notice.title",
        json!({ "name": one.name }),
    ))
    .text(reason.as_str());
    if !may_edit(call)? {
        return Ok(Some((one, notice)));
    }
    let notice = notice.open(
        words.say("kube.chart.repository.notice.open", json!({})),
        EDIT,
        [("id".to_owned(), json!(one.id))],
    );
    Ok(Some((one, notice)))
}

fn told(words: &Words, code: &str) -> String {
    words.say(&format!("{}.{code}", reason::PREFIX), json!({}))
}

fn footer(standing: &[Standing], words: &Words) -> String {
    let unread = standing.iter().filter(|one| one.reason.is_some()).count();
    let charts: i64 = standing.iter().map(|one| i64::from(one.charts)).sum();
    let mut said = Vec::new();
    if unread > 0 {
        said.push(words.say(
            "kube.chart.repository.footer.unread",
            json!({ "count": unread }),
        ));
    }
    said.push(words.say(
        "kube.chart.repository.footer.charts",
        json!({ "count": charts }),
    ));
    said.extend(standing.iter().filter(|one| one.is_cut).map(|one| {
        words.say(
            "kube.chart.repository.footer.cut",
            json!({ "name": one.name }),
        )
    }));
    said.push(words.say("kube.chart.repository.footer.hours", json!({})));
    said.join(" ")
}

struct Listing;

#[async_trait]
impl ListSource for Listing {
    type Row = Listed;

    async fn fetch(&self, call: &Call<ListQuery>, spec: &ListSpec) -> Result<Page<Listed>> {
        let page = fetch_page(repository::Entity::find(), call, spec).await?;
        let words = Words::of(call)?;
        let standing = Standing::all(call.db(), &words).await?;
        let data = page
            .data
            .into_iter()
            .map(|row| Listed {
                state_text: row.error.as_deref().map(|code| told(&words, code)),
                id: row.id,
                name: row.name,
                state: row.state,
                kind: row.kind,
                url: row.url,
                login: row.login,
                charts: row.charts,
                read_at: row.read_at,
            })
            .collect();
        let shown = Page::new(data, page.total);
        let shown = if page.total == 0 {
            shown
        } else {
            shown.footer(footer(&standing, &words))
        };
        Ok(match unread(call, &standing, &words)? {
            Some((_, notice)) => shown.notice(notice),
            None => shown,
        })
    }
}

pub(crate) fn list() -> FunctionDef {
    function::<ListQuery, Page<Listed>>(LIST)
        .kind(Kind::List)
        .access(Level::Admin, READ)
        .unowned()
        .ui(List::new("kube.chart.repository.list.title")
            .continuous()
            .scope([CLUSTER_PARAM])
            .search(["name", "url"])
            .column(
                Column::new("name", ColumnType::Link)
                    .to(EDIT, [("id", "$id")])
                    .sortable()
                    .primary(),
            )
            .column(
                Column::new("state", ColumnType::Status)
                    .sortable()
                    .filter_options(STATES.map(|(state, _)| state))
                    .map(STATES)
                    .text_from("stateText"),
            )
            .column(
                Column::new("kind", ColumnType::Status)
                    .filter_options(RepositoryKind::ALL.map(RepositoryKind::as_str))
                    .map(RepositoryKind::ALL.map(|kind| (kind.as_str(), Tone::Neutral))),
            )
            .column(Column::new("url", ColumnType::Text).sortable())
            .column(Column::new("login", ColumnType::Text))
            .column(Column::new("charts", ColumnType::Number).sortable())
            .column(Column::new("readAt", ColumnType::Datetime).sortable())
            .action(
                Action::new("create", ActionRole::New)
                    .screen(CREATE)
                    .params([(CLUSTER_PARAM, CLUSTER_CONTEXT)])
                    .icon("plus"),
            )
            .action(
                Action::new("refresh", ActionRole::Button)
                    .function(REFRESH)
                    .params([("id", "$id")])
                    .icon("rotate-cw"),
            )
            .action(
                Action::new("edit", ActionRole::Edit)
                    .screen(EDIT)
                    .params([("id", "$id")])
                    .default(),
            )
            .action(
                Action::new("delete", ActionRole::Delete)
                    .function(DELETE)
                    .confirm_with(ConfirmDetails {
                        destructive: true,
                        items: Some("name".to_owned()),
                        ..ConfirmDetails::default()
                    }),
            )
            .row_actions(["refresh", "edit", "delete"])
            .empty("kube.chart.repository.empty", Some("create"))
            .invalidate_on(["kube.chart.*"]))
        .default_sort("name", SortDir::Asc)
        .source(Listing)
}

pub(crate) fn get() -> FunctionDef {
    function::<RepositoryPick, Opened>(GET)
        .kind(Kind::Get)
        .access(Level::Admin, MANAGE)
        .unowned()
        .handler(|call: Call<RepositoryPick>| async move {
            let row = repository::Entity::find_by_id(call.params().id.as_str())
                .one(call.db())
                .await?
                .ok_or_else(missing)?;
            Ok(Opened {
                has_password: row.password_sealed.is_some(),
                id: row.id,
                name: row.name,
                kind: row.kind,
                url: row.url,
                login: row.login,
            })
        })
}

pub(crate) fn options() -> FunctionDef {
    function::<OptionsQuery, Choices>(OPTIONS)
        .kind(Kind::Options)
        .access(Level::Admin, READ)
        .unowned()
        .handler(|call: Call<OptionsQuery>| async move {
            let query = call.params();
            let mut select = repository::Entity::find();
            let limit = if query.values.is_empty() {
                if !query.search.is_empty() {
                    let pattern = format!("%{}%", escape_like(&query.search));
                    select =
                        select.filter(Expr::col(repository::Column::Name).ilike(pattern.as_str()));
                }
                if let Some(cursor) = &query.cursor {
                    select = select.filter(repository::Column::Id.gt(cursor.as_str()));
                }
                query.limit.clamp(1, MAX_OPTIONS)
            } else {
                select = select
                    .filter(repository::Column::Id.is_in(query.values.iter().map(String::as_str)));
                MAX_OPTIONS
            };
            let mut rows = select
                .order_by_asc(repository::Column::Id)
                .limit(u64::from(limit) + 1)
                .all(call.db())
                .await?;
            let more = rows.len() > limit as usize;
            rows.truncate(limit as usize);
            Ok(Choices {
                data: rows
                    .into_iter()
                    .map(|row| Choice::new(row.id, row.name))
                    .collect(),
                more,
                total: None,
            })
        })
}
