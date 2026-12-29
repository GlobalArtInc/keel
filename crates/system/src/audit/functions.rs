use keel_sdk::prelude::*;
use keel_sdk::sea_orm::sea_query::extension::postgres::PgBinOper;
use keel_sdk::sea_orm::sea_query::{Condition, Expr};
use keel_sdk::sea_orm::{ColumnTrait, EntityTrait, QueryFilter};
use keel_sdk::system::call_with;
use keel_sdk::types::{Filter, FilterOp, FilterValue};

use super::entity::call;
use super::sink::{STATUS_COMMITTED, STATUS_FAILED};

pub const PERMISSION_READ: &str = "audit.read";
const NODES: &str = "nodes";

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde")]
#[schemars(crate = "keel_sdk::schemars")]
pub struct Pick {
    pub id: Id,
}

pub fn list() -> FunctionDef {
    function::<ListQuery, Page<call::Model>>("audit.list")
        .kind(Kind::List)
        .access(Level::User, PERMISSION_READ)
        .owned::<call::Entity>()
        .ui(List::new("audit.list.title")
            .search(["function", "principalLogin", "requestId", "via"])
            .column(Column::new("at", ColumnType::Datetime).sortable())
            .column(
                Column::new("function", ColumnType::Link)
                    .to("audit.get", [("id", "$id")])
                    .sortable()
                    .primary(),
            )
            .column(Column::new("principalLogin", ColumnType::Text).sortable())
            .column(Column::new("subject", ColumnType::Text))
            .column(
                Column::new("status", ColumnType::Status)
                    .sortable()
                    .map([
                        (STATUS_COMMITTED, Tone::Success),
                        (STATUS_FAILED, Tone::Danger),
                    ])
                    .filter_options([STATUS_COMMITTED, STATUS_FAILED]),
            )
            .column(Column::new("errorKey", ColumnType::Text))
            .column(Column::new("ip", ColumnType::Text))
            .column(Column::new("via", ColumnType::Text))
            .column(Column::new("actorLogin", ColumnType::Text))
            .column(Column::new("principalId", ColumnType::Text))
            .column(Column::new("elapsedMs", ColumnType::Number).sortable())
            .column(Column::new("requestId", ColumnType::Text))
            .column(Column::new(NODES, ColumnType::Tags).level(Level::Admin))
            .empty("audit.empty", None))
        .default_sort("at", SortDir::Desc)
        .source(Trail)
}

struct Trail;

#[async_trait]
impl ListSource for Trail {
    type Row = call::Model;

    async fn fetch(&self, call: &Call<ListQuery>, spec: &ListSpec) -> Result<Page<call::Model>> {
        let mut select = call.account_scope().apply(call::Entity::find());
        let mut query = call.params().clone();
        for (index, filter) in query.filters.iter_mut().enumerate() {
            if filter.key == NODES {
                select = select.filter(on_nodes(filter, index)?);
                *filter = every_row();
            }
        }
        fetch_page(select, &call_with(call, query), spec).await
    }
}

fn on_nodes(filter: &Filter, index: usize) -> Result<Condition> {
    let ids = match &filter.value {
        FilterValue::One(id) => vec![id.clone()],
        FilterValue::Many(ids) => ids.clone(),
    };
    let named = Expr::col(call::Column::Nodes.as_column_ref()).binary(PgBinOper::Overlap, ids);
    match filter.op {
        FilterOp::Eq => Ok(Condition::all().add(named).add(Expr::cust("nodes <> '{}'"))),
        FilterOp::Ne => Ok(Condition::all().add(named).not()),
        _ => Err(KeelError::validation("keel.error.list.list_value_op")
            .field(format!("filters[{index}].op"))
            .param("field", NODES)),
    }
}

fn every_row() -> Filter {
    Filter {
        key: "id".to_owned(),
        op: FilterOp::Ne,
        value: FilterValue::One(String::new()),
    }
}

pub fn get() -> FunctionDef {
    function::<Pick, call::Model>("audit.get")
        .kind(Kind::Get)
        .access(Level::User, PERMISSION_READ)
        .owned::<call::Entity>()
        .handler(|call: Call<Pick>| async move {
            call::Entity::find_by_id(call.params().id.to_string())
                .one(call.db())
                .await?
                .ok_or_else(|| KeelError::not_found("keel.error.not_found"))
        })
}
