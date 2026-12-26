pub(crate) mod repository {
    use keel::sdk::sea_orm;
    use keel::sdk::sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "kube_chart_repository")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: String,
        pub name: String,
        pub kind: String,
        pub url: String,
        pub login: Option<String>,
        pub password_sealed: Option<String>,
        pub etag: Option<String>,
        pub state: String,
        pub error: Option<String>,
        pub charts: i32,
        pub is_cut: bool,
        pub queued_at: Option<DateTimeUtc>,
        pub read_at: Option<DateTimeUtc>,
        pub tried_at: Option<DateTimeUtc>,
        pub failures: i32,
        pub created_at: DateTimeUtc,
        pub updated_at: DateTimeUtc,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}
}

pub(crate) mod chart {
    use keel::sdk::sea_orm;
    use keel::sdk::sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "kube_chart")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: String,
        pub repository_id: String,
        pub name: String,
        pub version: String,
        pub app_version: Option<String>,
        pub description: Option<String>,
        pub home: Option<String>,
        pub kube_version: Option<String>,
        pub deprecated: bool,
        #[sea_orm(column_type = "JsonBinary")]
        pub versions: Json,
        pub versions_cut: bool,
        pub changed_at: Option<DateTimeUtc>,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}
}

pub(crate) mod listed {
    use keel::sdk::sea_orm;
    use keel::sdk::sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "kube_chart")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: String,
        pub repository_id: String,
        pub name: String,
        pub version: String,
        pub app_version: Option<String>,
        pub description: Option<String>,
        pub deprecated: bool,
        pub changed_at: Option<DateTimeUtc>,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}
}
