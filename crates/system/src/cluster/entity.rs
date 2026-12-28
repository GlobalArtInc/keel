pub mod state {
    use keel_sdk::sea_orm;
    use keel_sdk::sea_orm::entity::prelude::*;

    pub const ID: i16 = 1;

    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "cluster_state")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i16,
        pub term: i64,
        pub restored_at: Option<DateTimeUtc>,
        pub replaced_by: Option<i64>,
        pub settled: bool,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}
}

pub mod authority {
    use std::fmt;

    use keel_sdk::sea_orm;
    use keel_sdk::sea_orm::entity::prelude::*;

    pub const CURRENT: &str = "current";

    #[derive(Clone, PartialEq, Eq, DeriveValueType)]
    pub struct Sealed(pub String);

    impl fmt::Debug for Sealed {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("Sealed(***)")
        }
    }

    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "cluster_authority")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: String,
        pub state: String,
        #[sea_orm(column_type = "Text")]
        pub certificate: String,
        #[sea_orm(column_type = "Text")]
        pub key_enc: Sealed,
        pub fingerprint: String,
        pub created_at: DateTimeUtc,
        pub retired_at: Option<DateTimeUtc>,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn the_debug_form_of_an_authority_does_not_carry_its_key() {
            let row = Model {
                id: "01J".to_owned(),
                state: CURRENT.to_owned(),
                certificate: "PEM".to_owned(),
                key_enc: Sealed("the sealed key".to_owned()),
                fingerprint: "00".to_owned(),
                created_at: DateTimeUtc::UNIX_EPOCH,
                retired_at: None,
            };
            for shown in [
                format!("{row:?}"),
                format!("{:?}", ActiveModel::from(row.clone())),
            ] {
                assert!(shown.contains("Sealed(***)"), "{shown}");
                assert!(!shown.contains("the sealed key"), "{shown}");
            }
        }
    }
}

pub mod node {
    use keel_sdk::sea_orm;
    use keel_sdk::sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "cluster_node")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: String,
        pub name: String,
        pub kind: String,
        pub state: String,
        pub mode: String,
        pub mode_until: Option<DateTimeUtc>,
        pub mode_reason: Option<String>,
        pub mode_by: Option<String>,
        pub mode_at: Option<DateTimeUtc>,
        pub doubt: Option<String>,
        pub doubt_at: Option<DateTimeUtc>,
        pub created_at: DateTimeUtc,
        pub created_by: Option<String>,
        pub approved_at: Option<DateTimeUtc>,
        pub approved_by: Option<String>,
        pub revoked_at: Option<DateTimeUtc>,
        pub revoked_by: Option<String>,
        pub removed_at: Option<DateTimeUtc>,
        pub removed_as: Option<String>,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}
}

pub mod admission {
    use keel_sdk::sea_orm;
    use keel_sdk::sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "cluster_admission")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: String,
        pub node_id: String,
        pub key_hash: Option<String>,
        pub public_key: Option<String>,
        pub fingerprint: Option<String>,
        #[sea_orm(column_type = "JsonBinary")]
        pub facts_json: Option<Json>,
        pub addr: Option<String>,
        pub products: Vec<String>,
        pub keep: bool,
        pub expires_at: DateTimeUtc,
        pub created_at: DateTimeUtc,
        pub created_by: Option<String>,
        pub decided_at: Option<DateTimeUtc>,
        pub decided_by: Option<String>,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}
}

pub mod link {
    use keel_sdk::sea_orm;
    use keel_sdk::sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "cluster_link")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub node_id: String,
        pub run: Option<String>,
        pub boot_id: Option<String>,
        pub agent: Option<String>,
        pub seen_at: Option<DateTimeUtc>,
        pub lost_at: Option<DateTimeUtc>,
        pub reason: Option<String>,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}
}

pub mod certificate {
    use keel_sdk::sea_orm;
    use keel_sdk::sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "cluster_certificate")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub fingerprint: String,
        pub node_id: String,
        pub authority_id: String,
        #[sea_orm(column_type = "Text")]
        pub certificate: String,
        pub not_after: DateTimeUtc,
        pub issued_at: DateTimeUtc,
        pub used_at: Option<DateTimeUtc>,
        pub ended_at: Option<DateTimeUtc>,
        pub ended_as: Option<String>,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}
}
