use keel::prelude::*;
use keel::sdk::sea_orm::EntityTrait;

use crate::entity::registry;

const LIST: &str = "containers.registry.list";
const READ: &str = "containers.registry.read";

struct Registries;

#[async_trait]
impl ListSource for Registries {
    type Row = registry::Model;

    async fn fetch(
        &self,
        call: &Call<ListQuery>,
        spec: &ListSpec,
    ) -> Result<Page<registry::Model>> {
        fetch_page(registry::Entity::find(), call, spec).await
    }
}

pub(crate) fn list() -> FunctionDef {
    function::<ListQuery, Page<registry::Model>>(LIST)
        .kind(Kind::List)
        .access(Level::Admin, READ)
        .unowned()
        .ui(List::new("containers.registry.list.title")
            .search(["name", "host"])
            .column(Column::new("name", ColumnType::Text).sortable().primary())
            .column(Column::new("host", ColumnType::Text).sortable())
            .column(Column::new("login", ColumnType::Text).sortable())
            .empty("containers.registry.empty", None)
            .invalidate_on(["containers.registry.*"]))
        .default_sort("name", SortDir::Asc)
        .source(Registries)
}
