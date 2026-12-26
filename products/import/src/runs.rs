use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::sea_orm::{ColumnTrait, EntityTrait, PaginatorTrait, QueryFilter, QueryOrder};
use keel::sdk::serde_json;
use keel::sdk::system::Texts;

use crate::entity::source;
use crate::objects;

pub(crate) const LIST: &str = "import.run.list";
pub(crate) const GET: &str = "import.run.get";
const ERROR_STATE: &str = "import.error.run_state";
const ERROR_SCOPE: &str = "import.error.scope";
#[cfg(test)]
pub(crate) const KEYS: [&str; 1] = [ERROR_STATE];

mod row {
    use keel::sdk::sea_orm;
    use keel::sdk::sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "import_run")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: String,
        pub source_id: String,
        pub task_id: Option<String>,
        pub started_by: String,
        pub kind: String,
        pub state: String,
        pub counts: Json,
        pub error: Option<String>,
        pub error_params: Option<Json>,
        pub started_at: DateTimeUtc,
        pub finished_at: Option<DateTimeUtc>,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "snake_case")]
#[schemars(crate = "keel::sdk::schemars", rename = "ImportRunState")]
enum State {
    Running,
    Done,
    Partial,
    Cancelled,
    Interrupted,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "snake_case")]
#[schemars(crate = "keel::sdk::schemars", rename = "ImportRunKindShown")]
enum What {
    Import,
    Undo,
}

#[derive(Default, Deserialize)]
#[serde(crate = "keel::sdk::serde", default)]
struct Tally {
    planned: u64,
    applied: u64,
    failed: u64,
    left: u64,
}

#[derive(Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Pick {
    id: Id,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "ImportRunRow",
    rename_all = "camelCase"
)]
struct RunRow {
    id: String,
    started_at: DateTime<Utc>,
    kind: What,
    state: State,
    applied: u64,
    failed: u64,
    started_by: String,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "ImportRunDetail",
    rename_all = "camelCase"
)]
struct RunDetail {
    id: String,
    source: String,
    kind: What,
    state: State,
    started_at: DateTime<Utc>,
    finished_at: Option<DateTime<Utc>>,
    started_by: String,
    planned: u64,
    applied: u64,
    failed: u64,
    left: u64,
    error: Option<String>,
}

fn state_of(model: &row::Model) -> Result<State> {
    serde_json::from_value(Value::String(model.state.clone())).map_err(|error| {
        KeelError::internal(ERROR_STATE)
            .param("run", model.id.as_str())
            .source(error)
    })
}

fn kind_of(model: &row::Model) -> Result<What> {
    serde_json::from_value(Value::String(model.kind.clone())).map_err(|error| {
        KeelError::internal(ERROR_STATE)
            .param("run", model.id.as_str())
            .source(error)
    })
}

fn tally_of(model: &row::Model) -> Result<Tally> {
    Ok(serde_json::from_value(model.counts.clone())?)
}

fn error_text(texts: &dyn Texts, lang: &str, model: &row::Model) -> Option<String> {
    let key = model.error.as_deref()?;
    let params = model.error_params.clone().unwrap_or_else(|| json!({}));
    Some(
        texts
            .text(lang, key, &params)
            .unwrap_or_else(|| key.to_owned()),
    )
}

struct Runs;

#[async_trait]
impl ListSource for Runs {
    type Row = RunRow;

    async fn fetch(&self, call: &Call<ListQuery>, _spec: &ListSpec) -> Result<Page<RunRow>> {
        let query = call.params();
        let mut select = row::Entity::find();
        if let Some(source) = query.scope.get(objects::PARENT) {
            let source = source.as_str().ok_or_else(|| {
                KeelError::validation(ERROR_SCOPE).field(format!("scope.{}", objects::PARENT))
            })?;
            select = select.filter(row::Column::SourceId.eq(source));
        }
        let paginator = select
            .order_by_desc(row::Column::StartedAt)
            .order_by_desc(row::Column::Id)
            .paginate(call.db(), u64::from(query.page_size));
        let total = paginator.num_items().await?;
        let found = paginator
            .fetch_page(u64::from(query.page).saturating_sub(1))
            .await?;
        let mut data = Vec::with_capacity(found.len());
        for model in found {
            let tally = tally_of(&model)?;
            data.push(RunRow {
                kind: kind_of(&model)?,
                state: state_of(&model)?,
                started_by: model.started_by,
                id: model.id,
                started_at: model.started_at,
                applied: tally.applied,
                failed: tally.failed,
            });
        }
        Ok(Page {
            data,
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

pub(crate) fn list() -> FunctionDef {
    function::<ListQuery, Page<RunRow>>(LIST)
        .kind(Kind::List)
        .level(Level::Admin)
        .unowned()
        .key("id")
        .ui(List::new("import.run.list.title")
            .scope([objects::PARENT])
            .column(Column::new("startedAt", ColumnType::Datetime))
            .column(
                Column::new("kind", ColumnType::Status)
                    .map([("import", Tone::Neutral), ("undo", Tone::Warning)]),
            )
            .column(Column::new("state", ColumnType::Status).map([
                ("running", Tone::Info),
                ("done", Tone::Success),
                ("partial", Tone::Warning),
                ("cancelled", Tone::Neutral),
                ("interrupted", Tone::Danger),
            ]))
            .column(Column::new("applied", ColumnType::Number))
            .column(Column::new("failed", ColumnType::Number))
            .column(Column::new("startedBy", ColumnType::Text))
            .action(
                Action::new("open", ActionRole::Button)
                    .screen(GET)
                    .params([("id", "$id")])
                    .icon("eye")
                    .default(),
            )
            .row_actions(["open"])
            .empty("import.run.empty", None)
            .invalidate_on(["import.run.*"]))
        .source(Runs)
}

pub(crate) fn get() -> FunctionDef {
    function::<Pick, RunDetail>(GET)
        .kind(Kind::Get)
        .level(Level::Admin)
        .unowned()
        .key("id")
        .ui(ObjectScreen::new("import.run.get.title"))
        .handler(|call: Call<Pick>| async move {
            let model = row::Entity::find_by_id(call.params().id.to_string())
                .one(call.db())
                .await?
                .ok_or_else(|| KeelError::not_found("keel.error.not_found").field("id"))?;
            let tally = tally_of(&model)?;
            let texts = call.require::<dyn Texts>()?;
            let error = error_text(texts.as_ref(), call.principal().lang.as_str(), &model);
            let label = source::Entity::find_by_id(model.source_id.as_str())
                .one(call.db())
                .await?
                .map_or_else(|| model.source_id.clone(), |found| found.label);
            Ok(RunDetail {
                kind: kind_of(&model)?,
                state: state_of(&model)?,
                id: model.id,
                source: label,
                started_at: model.started_at,
                finished_at: model.finished_at,
                started_by: model.started_by,
                planned: tally.planned,
                applied: tally.applied,
                failed: tally.failed,
                left: tally.left,
                error,
            })
        })
}
