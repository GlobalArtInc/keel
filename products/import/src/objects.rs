use std::collections::BTreeSet;

use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::list::escape_like;
use keel::sdk::sea_orm::sea_query::extension::postgres::PgExpr;
use keel::sdk::sea_orm::sea_query::{Expr, SimpleExpr};
use keel::sdk::sea_orm::{
    ColumnTrait, ConnectionTrait, DbBackend, EntityTrait, Order, PaginatorTrait, QueryFilter,
    QueryOrder, Statement, Value as SqlValue,
};
use keel::sdk::system::Texts;
use keel::types::{Filter, FilterOp, FilterValue, SortDir};

use crate::entity::plan as view;
use crate::functions::Logins;
use crate::plan::{self, Options};
use crate::{run, secret, undo};

pub(crate) const REFRESH: &str = "import.plan.refresh";
pub(crate) const LIST: &str = "import.object.list";
pub(crate) const GET: &str = "import.object.get";
pub(crate) const CHOOSE: &str = "import.object.choose";
pub(crate) const RENAME: &str = "import.object.rename";
pub(crate) const PARENT: &str = "source_id";
const SOURCE_FROM_LIST: &str = "$screen.params.source_id";
const OLD_SERVERS: &str = "old";
const CLASS: &str = "import";
const ERROR_INLINE: &str = "import.error.inline";
const ERROR_RECORD: &str = "import.error.row_is_record";
const ERROR_GONE: &str = "import.error.row_is_gone";
const ERROR_USERS_ONLY: &str = "import.error.rename_users_only";
const ERROR_RENAME_SKIPPED: &str = "import.error.rename_skipped";
const ERROR_RENAME_NOT_CARRIED: &str = "import.error.rename_not_carried";
const ERROR_RENAME_NO_LOGIN: &str = "import.error.rename_no_login";
pub(crate) const ERROR_RENAME_LOGIN_EXISTS: &str = "import.error.rename_login_exists";
const NOT_FILTERABLE: &str = "keel.error.list.not_filterable";
const FILTER_VALUE: &str = "keel.error.list.filter_value";
const LIST_VALUE_OP: &str = "keel.error.list.list_value_op";
const ERROR_SCOPE: &str = "import.error.scope";
const MORE: &str = "import.object.more";
const SHOWN: usize = 3;
const DETAIL_MAX: usize = 1000;
const LOGIN_MAX: u32 = 64;
const OBJECTS: &str = "SELECT id, source_id, kind, action FROM import_object WHERE id = ANY($1)";
const CHOOSE_IMPORT: &str = "UPDATE import_object SET choice = 'import', target_name = NULL, \
     updated_at = $2 WHERE id = ANY($1)";
const CHOOSE_SKIP: &str =
    "UPDATE import_object SET choice = 'skip', updated_at = $2 WHERE id = ANY($1)";
const CHOOSE_RENAME: &str = "UPDATE import_object SET choice = 'rename', target_name = $3, \
     updated_at = $2 WHERE id = ANY($1)";
const OUTCOME: &str = "SELECT plan, planned_name FROM import_object WHERE id = $1";

#[derive(Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Refresh {
    source: Id,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "ImportPlanned",
    rename_all = "camelCase"
)]
struct Refreshed {
    objects: u64,
    written: u64,
    blocked: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "snake_case")]
#[schemars(crate = "keel::sdk::schemars", rename = "ImportChoice")]
enum Decision {
    Import,
    Skip,
}

#[derive(Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Choose {
    #[schemars(length(min = 1, max = 100))]
    ids: Vec<String>,
    choice: Decision,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "ImportChosen")]
struct Chosen {
    chosen: u64,
}

#[derive(Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Rename {
    #[schemars(length(min = 1, max = 256))]
    id: String,
    #[schemars(length(min = 1, max = LOGIN_MAX))]
    login: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Pick {
    #[schemars(length(min = 1, max = 256))]
    id: String,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "ImportObject",
    rename_all = "camelCase"
)]
struct ObjectRow {
    id: String,
    object_id: String,
    kind: String,
    name: String,
    records: Option<i32>,
    planned_name: Option<String>,
    action: Option<String>,
    changes: String,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "ImportChange")]
struct Change {
    severity: String,
    text: String,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "ImportObjectDetail",
    rename_all = "camelCase"
)]
struct Detail {
    id: String,
    object_id: String,
    kind: String,
    name: String,
    login: Option<String>,
    records: Option<i32>,
    planned_name: Option<String>,
    value: Option<String>,
    action: Option<String>,
    severity: Option<String>,
    changes: Vec<Change>,
}

fn rank(problem: &Value) -> u8 {
    match problem.get("severity").and_then(Value::as_str) {
        Some("blocker") => 0,
        Some("warning") => 1,
        _ => 2,
    }
}

fn sorted(changes: &Value) -> Vec<&Value> {
    let mut found: Vec<&Value> = changes
        .as_array()
        .map(|all| all.iter().collect())
        .unwrap_or_default();
    found.sort_by_key(|problem| rank(problem));
    found
}

fn severity_of(problem: &Value) -> String {
    problem
        .get("severity")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

fn servers_was(problem: &Value) -> Option<Value> {
    if problem.get("key").and_then(Value::as_str) != Some(plan::ZONE_NAMESERVERS) {
        return None;
    }
    let params = problem.get("params")?;
    let old = params.get(OLD_SERVERS).and_then(Value::as_str)?;
    (!old.is_empty()).then(|| {
        json!({ "severity": "info", "key": plan::ZONE_NAMESERVERS_WAS, "params": { OLD_SERVERS: old } })
    })
}

fn record_value(changes: &Value) -> Option<String> {
    changes
        .as_array()?
        .iter()
        .find_map(|problem| problem.get("record")?.get("value")?.as_str())
        .map(str::to_owned)
}

fn text_of(texts: &dyn Texts, lang: &str, problem: &Value) -> String {
    let key = problem
        .get("key")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let params = problem.get("params").cloned().unwrap_or_else(|| json!({}));
    texts
        .text(lang, key, &params)
        .unwrap_or_else(|| key.to_owned())
}

fn summary(texts: &dyn Texts, lang: &str, changes: &Value) -> String {
    let mut found = sorted(changes);
    if found.iter().any(|problem| rank(problem) < 2) {
        found.retain(|problem| rank(problem) < 2);
    }
    let mut lines: Vec<String> = found
        .iter()
        .take(SHOWN)
        .map(|problem| text_of(texts, lang, problem))
        .collect();
    let rest = found.len().saturating_sub(SHOWN);
    if rest > 0 {
        let more = json!({ "count": rest.to_string() });
        lines.push(
            texts
                .text(lang, MORE, &more)
                .unwrap_or_else(|| MORE.to_owned()),
        );
    }
    lines.join(". ")
}

fn refused_filter(index: usize, key: &str) -> KeelError {
    KeelError::validation(NOT_FILTERABLE)
        .field(format!("filters[{index}].key"))
        .param("field", key)
}

fn condition(filter: &Filter, index: usize) -> Result<SimpleExpr> {
    let (column, number) = match filter.key.as_str() {
        "kind" => (view::Column::Kind, false),
        "action" => (view::Column::Action, false),
        "name" => (view::Column::Name, false),
        "plannedName" => (view::Column::PlannedName, false),
        "records" => (view::Column::Records, true),
        other => return Err(refused_filter(index, other)),
    };
    let value = |text: &str| -> Result<SqlValue> {
        if number {
            text.parse::<i32>().map(SqlValue::from).map_err(|_| {
                KeelError::validation(FILTER_VALUE)
                    .field(format!("filters[{index}].value"))
                    .param("value", text)
            })
        } else {
            Ok(SqlValue::from(text))
        }
    };
    Ok(match (&filter.value, filter.op) {
        (FilterValue::One(text), FilterOp::Eq) => column.eq(value(text)?),
        (FilterValue::One(text), FilterOp::Ne) => column.ne(value(text)?),
        (FilterValue::One(text), FilterOp::Gt) => column.gt(value(text)?),
        (FilterValue::One(text), FilterOp::Gte) => column.gte(value(text)?),
        (FilterValue::One(text), FilterOp::Lt) => column.lt(value(text)?),
        (FilterValue::One(text), FilterOp::Lte) => column.lte(value(text)?),
        (FilterValue::Many(texts), FilterOp::Eq) => column.is_in(
            texts
                .iter()
                .map(|text| value(text))
                .collect::<Result<Vec<_>>>()?,
        ),
        (FilterValue::Many(texts), FilterOp::Ne) => column.is_not_in(
            texts
                .iter()
                .map(|text| value(text))
                .collect::<Result<Vec<_>>>()?,
        ),
        (FilterValue::Many(_), _) => {
            return Err(KeelError::validation(LIST_VALUE_OP)
                .field(format!("filters[{index}].op"))
                .param("field", filter.key.clone()));
        }
    })
}

struct Plans;

#[async_trait]
impl ListSource for Plans {
    type Row = ObjectRow;

    async fn fetch(&self, call: &Call<ListQuery>, spec: &ListSpec) -> Result<Page<ObjectRow>> {
        let query = call.params();
        let mut select = view::Entity::find();
        if let Some(source) = query.scope.get(PARENT) {
            let source = source.as_str().ok_or_else(|| {
                KeelError::validation(ERROR_SCOPE).field(format!("scope.{PARENT}"))
            })?;
            select = select.filter(view::Column::SourceId.eq(source));
        }
        if !query.search.is_empty() && !spec.search.is_empty() {
            let pattern = format!("%{}%", escape_like(&query.search));
            select = select
                .filter(Expr::col(view::Column::Name.as_column_ref()).ilike(pattern.as_str()));
        }
        for (index, filter) in query.filters.iter().enumerate() {
            select = select.filter(condition(filter, index)?);
        }
        select = match &query.sort {
            Some(sort) if sort.key == "name" => {
                let order = match sort.dir {
                    SortDir::Asc => Order::Asc,
                    SortDir::Desc => Order::Desc,
                };
                select
                    .order_by(view::Column::Name, order)
                    .order_by_asc(view::Column::Id)
            }
            Some(sort) => {
                return Err(KeelError::validation("keel.error.list.not_sortable")
                    .field("sort.key")
                    .param("field", sort.key.clone()));
            }
            None => select
                .order_by_asc(view::Column::Position)
                .order_by_asc(view::Column::Id),
        };
        let paginator = select.paginate(call.db(), u64::from(query.page_size));
        let total = paginator.num_items().await?;
        let data = paginator
            .fetch_page(u64::from(query.page).saturating_sub(1))
            .await?;
        let texts = call.require::<dyn Texts>()?;
        let lang = call.principal().lang.as_str();
        Ok(Page {
            data: data
                .into_iter()
                .map(|row| ObjectRow {
                    changes: summary(texts.as_ref(), lang, &row.changes),
                    id: row.id,
                    object_id: row.object_id,
                    kind: row.kind,
                    name: row.name,
                    records: row.records,
                    planned_name: row.planned_name,
                    action: row.action,
                })
                .collect(),
            total,
            totals: None,
            heading: None,
            notes: Vec::new(),
            footer: None,
            notice: None,
            columns: None,
        })
    }
}

pub(crate) fn refresh() -> FunctionDef {
    function::<Refresh, Refreshed>(REFRESH)
        .kind(Kind::Action)
        .level(Level::Admin)
        .unowned()
        .class(CLASS)
        .ui(ActionScreen::new("import.plan.refresh.title").result(ScreenResult::Task))
        .handler(|call: Call<Refresh>| async move {
            let task = call
                .task()
                .ok_or_else(|| KeelError::internal(ERROR_INLINE))?;
            let source = call.params().source.to_string();
            plan::lock(&call, &source).await?;
            let options = plan::current_options(call.tx()?, &source).await?;
            let planned = plan::refresh(&call, &source, &options).await?;
            task.log(&format!(
                "planned {} object(s), {} changed, {} blocked",
                planned.objects, planned.written, planned.blocked
            ))
            .await?;
            Ok(Refreshed {
                objects: planned.objects,
                written: planned.written,
                blocked: planned.blocked,
            })
        })
}

pub(crate) fn list() -> FunctionDef {
    function::<ListQuery, Page<ObjectRow>>(LIST)
        .kind(Kind::List)
        .level(Level::Admin)
        .unowned()
        .key("id")
        .ui(List::new("import.object.list.title")
            .search(["name"])
            .scope([PARENT])
            .column(
                Column::new("name", ColumnType::Link)
                    .to(GET, [("id", "$id")])
                    .sortable()
                    .primary(),
            )
            .column(
                Column::new("action", ColumnType::Status)
                    .map([
                        ("create", Tone::Success),
                        ("update", Tone::Info),
                        ("unchanged", Tone::Neutral),
                        ("blocked", Tone::Danger),
                        ("not_carried", Tone::Neutral),
                        ("skipped", Tone::Warning),
                        ("gone", Tone::Neutral),
                        ("applied", Tone::Success),
                        ("failed", Tone::Danger),
                    ])
                    .filter_options([
                        "create",
                        "update",
                        "unchanged",
                        "blocked",
                        "not_carried",
                        "skipped",
                        "gone",
                        "applied",
                        "failed",
                    ]),
            )
            .column(Column::new("changes", ColumnType::Text))
            .column(
                Column::new("kind", ColumnType::Status)
                    .map([
                        ("zone", Tone::Neutral),
                        ("replica", Tone::Neutral),
                        ("user", Tone::Neutral),
                        ("record", Tone::Neutral),
                    ])
                    .filter_options(["zone", "replica", "user", "record"]),
            )
            .column(Column::new("records", ColumnType::Number))
            .action(
                Action::new("run", ActionRole::New)
                    .function(run::RUN)
                    .params([("source", SOURCE_FROM_LIST)])
                    .icon("play")
                    .confirm(),
            )
            .action(
                Action::new("refresh", ActionRole::Button)
                    .screen(REFRESH)
                    .params([("source", SOURCE_FROM_LIST)])
                    .icon("refresh-cw"),
            )
            .action(
                Action::new("secrets", ActionRole::Download)
                    .function(secret::SECRETS)
                    .params([("source", SOURCE_FROM_LIST)])
                    .icon("download")
                    .confirm(),
            )
            .action(
                Action::new("undo", ActionRole::Button)
                    .function(undo::UNDO)
                    .params([("source", SOURCE_FROM_LIST)])
                    .icon("undo-2")
                    .confirm_with(ConfirmDetails {
                        destructive: true,
                        items: None,
                        input: None,
                        ..ConfirmDetails::default()
                    }),
            )
            .action(
                Action::new("skip", ActionRole::Group)
                    .function(CHOOSE)
                    .params([("choice", "skip")])
                    .icon("ban")
                    .hidden_if("kind == 'record' || action == 'gone' || action == 'skipped'"),
            )
            .action(
                Action::new("include", ActionRole::Group)
                    .function(CHOOSE)
                    .params([("choice", "import")])
                    .icon("check")
                    .hidden_if("action != 'skipped' || kind == 'record'"),
            )
            .action(
                Action::new("rename", ActionRole::Edit)
                    .screen(RENAME)
                    .icon("pencil")
                    .hidden_if(
                        "kind != 'user' || action == 'gone' || action == 'skipped' || action == 'not_carried'",
                    ),
            )
            .row_actions(["skip", "include", "rename"])
            .empty("import.object.empty", None)
            .invalidate_on(["import.object.*", "import.plan.*", "import.source.*"]))
        .source(Plans)
}

pub(crate) fn get() -> FunctionDef {
    function::<Pick, Detail>(GET)
        .kind(Kind::Get)
        .level(Level::Admin)
        .unowned()
        .key("id")
        .ui(ObjectScreen::new("import.object.get.title"))
        .handler(|call: Call<Pick>| async move {
            let id = call.params().id.as_str();
            let row = view::Entity::find_by_id(id)
                .one(call.db())
                .await?
                .ok_or_else(|| KeelError::not_found("keel.error.not_found").field("id"))?;
            let texts = call.require::<dyn Texts>()?;
            let lang = call.principal().lang.as_str();
            let mut changes = Vec::new();
            for problem in sorted(&row.changes).into_iter().take(DETAIL_MAX) {
                changes.push(Change {
                    severity: severity_of(problem),
                    text: text_of(texts.as_ref(), lang, problem),
                });
                if let Some(was) = servers_was(problem) {
                    changes.push(Change {
                        severity: severity_of(&was),
                        text: text_of(texts.as_ref(), lang, &was),
                    });
                }
            }
            let value = record_value(&row.changes);
            let login = (row.kind == "user")
                .then(|| row.planned_name.clone().unwrap_or_else(|| row.name.clone()));
            Ok(Detail {
                id: row.id,
                object_id: row.object_id,
                kind: row.kind,
                name: row.name,
                login,
                records: row.records,
                planned_name: row.planned_name,
                value,
                action: row.action,
                severity: row.severity,
                changes,
            })
        })
}

struct Found {
    id: String,
    source: String,
    kind: String,
    action: Option<String>,
    gone: bool,
}

async fn found(db: &Db, ids: &[String]) -> Result<Vec<Found>> {
    if let Some(index) = ids.iter().position(|id| id.contains('.')) {
        return Err(KeelError::validation(ERROR_RECORD).field(format!("ids[{index}]")));
    }
    let rows = db
        .query_all(Statement::from_sql_and_values(
            DbBackend::Postgres,
            OBJECTS,
            vec![ids.to_vec().into()],
        ))
        .await?;
    let mut objects = Vec::with_capacity(rows.len());
    for row in rows {
        let action: Option<String> = row.try_get("", "action")?;
        objects.push(Found {
            id: row.try_get("", "id")?,
            source: row.try_get("", "source_id")?,
            kind: row.try_get("", "kind")?,
            gone: action.as_deref() == Some(plan::GONE),
            action,
        });
    }
    for (index, id) in ids.iter().enumerate() {
        if !objects.iter().any(|object| &object.id == id) {
            return Err(KeelError::not_found("keel.error.not_found").field(format!("ids[{index}]")));
        }
    }
    if let Some(index) = ids
        .iter()
        .position(|id| objects.iter().any(|object| &object.id == id && object.gone))
    {
        return Err(KeelError::conflict(ERROR_GONE).field(format!("ids[{index}]")));
    }
    Ok(objects)
}

async fn replan<P>(call: &Call<P>, objects: &[Found]) -> Result<()> {
    let sources: BTreeSet<&str> = objects
        .iter()
        .map(|object| object.source.as_str())
        .collect();
    for source in sources {
        let options: Options = plan::current_options(call.tx()?, source).await?;
        plan::refresh(call, source, &options).await?;
    }
    Ok(())
}

async fn locked<P>(call: &Call<P>, ids: &[String]) -> Result<Vec<Found>> {
    let early = found(call.tx()?, ids).await?;
    let sources: BTreeSet<&str> = early.iter().map(|object| object.source.as_str()).collect();
    for source in sources {
        plan::lock(call, source).await?;
    }
    found(call.tx()?, ids).await
}

pub(crate) fn choose() -> FunctionDef {
    function::<Choose, Chosen>(CHOOSE)
        .kind(Kind::Action)
        .level(Level::Admin)
        .key("ids")
        .unowned()
        .handler(|call: Call<Choose>| async move {
            let params = call.params();
            let objects = locked(&call, &params.ids).await?;
            let now: DateTime<Utc> = call.require::<dyn Clock>()?.now();
            let sql = match params.choice {
                Decision::Import => CHOOSE_IMPORT,
                Decision::Skip => CHOOSE_SKIP,
            };
            call.tx()?
                .execute(Statement::from_sql_and_values(
                    DbBackend::Postgres,
                    sql,
                    vec![params.ids.clone().into(), now.into()],
                ))
                .await?;
            replan(&call, &objects).await?;
            call.emit("import.object.chosen", &json!({ "ids": params.ids }))?;
            Ok(Chosen {
                chosen: u64::try_from(objects.len()).unwrap_or(u64::MAX),
            })
        })
}

pub(crate) fn rename() -> FunctionDef {
    function::<Rename, Chosen>(RENAME)
        .kind(Kind::Form)
        .level(Level::Admin)
        .unowned()
        .key("id")
        .ui(Form::new("import.object.rename.title")
            .read(GET)
            .page("main", ["login"]))
        .handler(|call: Call<Rename>| async move {
            let params = call.params();
            let ids = vec![params.id.clone()];
            let objects = locked(&call, &ids).await?;
            if objects
                .iter()
                .any(|object| object.kind != crate::intake::KIND_USER)
            {
                return Err(KeelError::validation(ERROR_USERS_ONLY).field("id"));
            }
            let tx = call.tx()?;
            let refusal = match objects.first().and_then(|object| object.action.as_deref()) {
                Some(plan::SKIPPED) => Some(ERROR_RENAME_SKIPPED),
                Some(plan::NOT_CARRIED) => Some(ERROR_RENAME_NOT_CARRIED),
                _ => None,
            };
            if let Some(key) = refusal {
                return Err(KeelError::conflict(key).field("id"));
            }
            if let Some(object) = objects.first() {
                let options = plan::current_options(tx, &object.source).await?;
                if options.logins == Logins::NoLogin {
                    return Err(KeelError::conflict(ERROR_RENAME_NO_LOGIN).field("id"));
                }
            }
            if !plan::valid_login(&params.login) {
                return Err(KeelError::validation(plan::LOGIN_INVALID)
                    .field("login")
                    .param("limit", plan::LOGIN_MAX));
            }
            let now: DateTime<Utc> = call.require::<dyn Clock>()?.now();
            tx.execute(Statement::from_sql_and_values(
                DbBackend::Postgres,
                CHOOSE_RENAME,
                vec![
                    ids.clone().into(),
                    now.into(),
                    SqlValue::from(params.login.clone()),
                ],
            ))
            .await?;
            replan(&call, &objects).await?;
            let outcome = tx
                .query_one(Statement::from_sql_and_values(
                    DbBackend::Postgres,
                    OUTCOME,
                    vec![params.id.clone().into()],
                ))
                .await?
                .ok_or_else(|| KeelError::not_found("keel.error.not_found").field("id"))?;
            let planned: Option<String> = outcome.try_get("", "planned_name")?;
            let outcome: Value = outcome.try_get("", "plan")?;
            let refused = outcome.as_array().into_iter().flatten().find(|problem| {
                matches!(
                    problem.get("key").and_then(Value::as_str),
                    Some(plan::LOGIN_CHOSEN_TAKEN | plan::LOGIN_INVALID)
                )
            });
            if let Some(problem) = refused {
                let key = problem
                    .get("key")
                    .and_then(Value::as_str)
                    .unwrap_or(plan::LOGIN_INVALID);
                let mut error = KeelError::validation(key).field("login");
                if let Some(params) = problem.get("params").and_then(Value::as_object) {
                    for (name, value) in params {
                        error = error.param(name.clone(), value.clone());
                    }
                }
                return Err(error);
            }
            if let Some(present) = planned.filter(|planned| *planned != params.login) {
                return Err(KeelError::conflict(ERROR_RENAME_LOGIN_EXISTS)
                    .field("login")
                    .param("login", crate::intake::shown(&present)));
            }
            call.emit("import.object.chosen", &json!({ "ids": ids }))?;
            Ok(Chosen { chosen: 1 })
        })
}
