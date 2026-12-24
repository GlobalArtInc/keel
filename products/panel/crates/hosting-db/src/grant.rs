use keel::sdk::sea_orm;
use keel::sdk::sea_orm::entity::prelude::*;
use keel_dbclient::api::Rights;

pub(crate) const STATE_PENDING: &str = "pending";
pub(crate) const STATE_ACTIVE: &str = "active";
pub(crate) const STATE_ERROR: &str = "error";

#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "hosting_database_grant")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub database_user_id: String,
    #[sea_orm(primary_key, auto_increment = false)]
    pub database_id: String,
    pub can_read: bool,
    pub can_write: bool,
    pub can_change: bool,
    pub state: String,
    pub error: Option<String>,
    pub detail: Option<String>,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}

impl Model {
    pub(crate) fn rights(&self) -> Rights {
        completed(Rights {
            read: self.can_read,
            write: self.can_write,
            change: self.can_change,
        })
    }
}

pub(crate) fn completed(rights: Rights) -> Rights {
    let write = rights.write || rights.change;
    Rights {
        read: rights.read || write,
        write,
        change: rights.change,
    }
}

pub(crate) const ALL: Rights = Rights {
    read: true,
    write: true,
    change: true,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn change_brings_write_and_write_brings_read() {
        let rights = |read, write, change| Rights {
            read,
            write,
            change,
        };
        assert_eq!(completed(rights(false, false, true)), ALL);
        assert_eq!(
            completed(rights(false, true, false)),
            rights(true, true, false)
        );
        assert_eq!(
            completed(rights(true, false, false)),
            rights(true, false, false)
        );
        assert_eq!(completed(Rights::NONE), Rights::NONE);
    }
}
