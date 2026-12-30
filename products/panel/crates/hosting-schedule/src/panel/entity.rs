pub(crate) mod task {
    use keel::sdk::Owned;
    use keel::sdk::sea_orm;
    use keel::sdk::sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "hosting_schedule_task")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: String,
        pub account_id: String,
        pub user_id: String,
        pub name: String,
        pub kind: String,
        pub command: String,
        pub schedule: String,
        pub timezone: String,
        pub run_seconds: i64,
        pub enabled: bool,
        pub tell: bool,
        pub tell_after: i32,
        pub confirmed: bool,
        pub failures: i32,
        pub last_run_id: Option<String>,
        pub state: String,
        pub error: Option<String>,
        pub created_at: DateTimeUtc,
        pub updated_at: DateTimeUtc,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}

    impl Owned for Entity {
        fn account_column() -> Self::Column {
            Column::AccountId
        }
    }
}

pub(crate) mod run {
    use keel::sdk::Owned;
    use keel::sdk::sea_orm;
    use keel::sdk::sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "hosting_schedule_run")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: String,
        pub task_id: String,
        pub account_id: String,
        pub planned_at: DateTimeUtc,
        pub started_at: Option<DateTimeUtc>,
        pub finished_at: Option<DateTimeUtc>,
        pub outcome: String,
        pub reason: Option<String>,
        pub exit_code: Option<i32>,
        pub signal: Option<i32>,
        pub manual: bool,
        pub overlapped: bool,
        pub output: Option<String>,
        pub output_cut: bool,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}

    impl Owned for Entity {
        fn account_column() -> Self::Column {
            Column::AccountId
        }
    }
}
