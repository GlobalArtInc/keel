pub(crate) const ACTIVE: &str = "active";
pub(crate) const WAITING: &str = "waiting";
pub(crate) const ERROR: &str = "error";
pub(crate) const LEAVING: &str = "leaving";

pub(crate) mod publication {
    use keel::sdk::sea_orm;
    use keel::sdk::sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "containers_publication")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: String,
        pub server_id: String,
        pub container: Option<String>,
        pub container_id: Option<String>,
        pub stack_id: Option<String>,
        pub service: Option<String>,
        pub port: i32,
        pub domain: String,
        pub site_id: String,
        pub account_id: String,
        pub user_id: String,
        pub target: String,
        pub state: String,
        pub reason: Option<String>,
        pub gone_at: Option<DateTimeUtc>,
        pub created_at: DateTimeUtc,
        pub updated_at: DateTimeUtc,
    }

    impl Model {
        pub(crate) fn origin(&self) -> String {
            super::origin(&self.id)
        }

        pub(crate) fn is_leaving(&self) -> bool {
            self.state == super::LEAVING
        }
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}
}

pub(crate) mod held_port {
    use keel::sdk::sea_orm;
    use keel::sdk::sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "containers_publication_port")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub server_id: String,
        #[sea_orm(primary_key, auto_increment = false)]
        pub port: i32,
        #[sea_orm(primary_key, auto_increment = false)]
        pub site_id: String,
        pub container: String,
        pub domain: String,
        pub until: DateTimeUtc,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}
}

pub(crate) fn origin(publication: &str) -> String {
    format!("containers:{publication}")
}
