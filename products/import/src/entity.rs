pub(crate) mod source {
    use keel::sdk::sea_orm;
    use keel::sdk::sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "import_source")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: String,
        pub source_key: String,
        pub flavour: String,
        pub label: String,
        pub created_at: DateTimeUtc,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}
}

pub(crate) mod snapshot {
    use keel::sdk::schemars::JsonSchema;
    use keel::sdk::sea_orm;
    use keel::sdk::sea_orm::entity::prelude::*;
    use keel::sdk::serde::Serialize;

    pub(crate) const READY: &str = "ready";

    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel, Serialize, JsonSchema)]
    #[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
    #[schemars(
        crate = "keel::sdk::schemars",
        rename = "ImportSnapshot",
        rename_all = "camelCase"
    )]
    #[sea_orm(table_name = "import_snapshot")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: String,
        #[serde(skip)]
        #[schemars(skip)]
        pub source_id: String,
        pub file: String,
        pub sha256: String,
        pub size: i64,
        pub read_at: Option<DateTimeUtc>,
        pub parts: Vec<String>,
        pub options: Json,
        pub state: String,
        pub error: Option<String>,
        pub error_params: Option<Json>,
        pub counts: Json,
        pub created_at: DateTimeUtc,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}
}

pub(crate) mod plan {
    use keel::sdk::sea_orm;
    use keel::sdk::sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "import_plan")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: String,
        pub source_id: String,
        pub object_id: String,
        pub position: String,
        pub kind: String,
        pub name: String,
        pub planned_name: Option<String>,
        pub records: Option<i32>,
        pub choice: Option<String>,
        pub action: Option<String>,
        pub severity: Option<String>,
        pub changes: Json,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}
}
