pub(crate) mod change;
pub(crate) mod keep;
pub(crate) mod login;

use keel::prelude::*;
use keel::sdk::sea_orm::EntityTrait;

use crate::entity::registry;
use change::{CHECK, CREATE, DELETE, ID_MAX, UPDATE, missing};

const LIST: &str = "containers.registry.list";
const GET: &str = "containers.registry.get";
const READ: &str = "containers.registry.read";

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", deny_unknown_fields)]
#[schemars(crate = "keel::sdk::schemars")]
struct RegistryPick {
    #[schemars(length(min = 1, max = ID_MAX))]
    id: String,
}

struct Listing;

#[async_trait]
impl ListSource for Listing {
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
            .column(Column::new("error", ColumnType::Text).message())
            .action(
                Action::new("create", ActionRole::New)
                    .screen(CREATE)
                    .icon("plus"),
            )
            .action(
                Action::new("edit", ActionRole::Edit)
                    .screen(UPDATE)
                    .default(),
            )
            .action(
                Action::new("check", ActionRole::Button)
                    .function(CHECK)
                    .params([("id", "$id")])
                    .icon("plug"),
            )
            .action(
                Action::new("delete", ActionRole::Delete)
                    .function(DELETE)
                    .confirm_with(ConfirmDetails {
                        destructive: true,
                        items: Some("name".to_owned()),
                        input: Some(ConfirmInput::Count),
                        ..ConfirmDetails::default()
                    }),
            )
            .row_actions(["edit", "check", "delete"])
            .empty("containers.registry.empty", Some("create"))
            .invalidate_on(["containers.registry.*"]))
        .default_sort("name", SortDir::Asc)
        .source(Listing)
}

pub(crate) fn get() -> FunctionDef {
    function::<RegistryPick, registry::Model>(GET)
        .kind(Kind::Get)
        .access(Level::Admin, READ)
        .unowned()
        .handler(|call: Call<RegistryPick>| async move {
            registry::Entity::find_by_id(call.params().id.as_str())
                .one(call.db())
                .await?
                .ok_or_else(missing)
        })
}
