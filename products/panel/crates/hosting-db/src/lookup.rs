use std::collections::HashMap;

use keel::prelude::*;
use keel::sdk::sea_orm::{ColumnTrait, Condition, EntityTrait, QueryFilter, QueryOrder};
use keel_dbclient::api::Rights;

use crate::api::{Databases, PostgresAccess, PostgresBar, PostgresDatabase, local_postgres};
use crate::database::{self, STATE_ACTIVE};
use crate::place::plain_database;
use crate::server::LOCAL;
use crate::{grant, login};

pub(crate) struct Lookup;

impl Lookup {
    async fn held(
        db: &Db,
        account: &Id,
        user: &Id,
        servers: Condition,
    ) -> Result<Vec<database::Model>> {
        Ok(database::Entity::find()
            .filter(database::Column::AccountId.eq(account.to_string()))
            .filter(database::Column::UserId.eq(user.to_string()))
            .filter(database::Column::State.eq(STATE_ACTIVE))
            .filter(servers)
            .order_by_asc(database::Column::Name)
            .all(db)
            .await?)
    }
}

fn names(rows: Vec<database::Model>) -> Vec<String> {
    rows.into_iter().map(|row| row.name).collect()
}

fn barred(row: &database::Model) -> Option<PostgresBar> {
    if !plain_database(&row.name) {
        Some(PostgresBar::Name)
    } else if !database::owns_itself(row) {
        Some(PostgresBar::Owner)
    } else {
        None
    }
}

fn described(
    rows: Vec<database::Model>,
    grants: Vec<grant::Model>,
    logins: Vec<login::Model>,
) -> Vec<PostgresDatabase> {
    let logins: HashMap<String, String> = logins
        .into_iter()
        .filter(login::usable)
        .map(|row| (row.id, row.name))
        .collect();
    let mut access: HashMap<String, Vec<PostgresAccess>> = HashMap::new();
    for row in grants {
        let rights = row.rights();
        if rights == Rights::NONE {
            continue;
        }
        if let Some(login) = logins.get(&row.database_user_id) {
            access
                .entry(row.database_id)
                .or_default()
                .push(PostgresAccess {
                    login: login.clone(),
                    write: rights.write,
                });
        }
    }
    rows.into_iter()
        .map(|row| {
            let mut access = access.remove(&row.id).unwrap_or_default();
            access.sort_by(|a, b| a.login.cmp(&b.login));
            PostgresDatabase {
                barred: barred(&row),
                name: row.name,
                access,
            }
        })
        .collect()
}

#[async_trait]
impl Databases for Lookup {
    async fn of_user(&self, db: &Db, account: &Id, user: &Id) -> Result<Vec<String>> {
        let local = Condition::all().add(database::Column::ServerId.eq(LOCAL));
        Ok(names(Self::held(db, account, user, local).await?))
    }

    async fn postgres_of_user(
        &self,
        db: &Db,
        account: &Id,
        user: &Id,
    ) -> Result<Vec<PostgresDatabase>> {
        let Some(server) = local_postgres(db).await? else {
            return Ok(Vec::new());
        };
        let here = Condition::all().add(database::Column::ServerId.eq(server.to_string()));
        let rows = Self::held(db, account, user, here).await?;
        let grants = grant::Entity::find()
            .filter(grant::Column::DatabaseId.is_in(rows.iter().map(|row| row.id.as_str())))
            .filter(grant::Column::State.eq(grant::STATE_ACTIVE))
            .all(db)
            .await?;
        let logins = login::Entity::find()
            .filter(login::Column::Id.is_in(grants.iter().map(|row| row.database_user_id.as_str())))
            .all(db)
            .await?;
        Ok(described(rows, grants, logins))
    }

    async fn elsewhere(&self, db: &Db, account: &Id, user: &Id) -> Result<Vec<String>> {
        let mut others = Condition::all().add(database::Column::ServerId.ne(LOCAL));
        if let Some(server) = local_postgres(db).await? {
            others = others.add(database::Column::ServerId.ne(server.to_string()));
        }
        Ok(names(Self::held(db, account, user, others).await?))
    }
}

#[cfg(test)]
mod tests {
    use keel::sdk::chrono::Utc;

    use super::*;
    use crate::database::ORIGIN_CREATED;

    fn base(id: &str, name: &str, owner: Option<&str>) -> database::Model {
        let now = Utc::now();
        database::Model {
            id: id.to_owned(),
            account_id: "a1".to_owned(),
            user_id: "u1".to_owned(),
            server_id: "s1".to_owned(),
            name: name.to_owned(),
            owner_role: owner.map(str::to_owned),
            encoding: None,
            size_bytes: None,
            size_at: None,
            origin: ORIGIN_CREATED.to_owned(),
            state: STATE_ACTIVE.to_owned(),
            error: None,
            detail: None,
            on_host: None,
            created_at: now,
            updated_at: now,
        }
    }

    fn role(id: &str, state: &str) -> login::Model {
        let now = Utc::now();
        login::Model {
            id: id.to_owned(),
            account_id: "a1".to_owned(),
            user_id: "u1".to_owned(),
            server_id: "s1".to_owned(),
            name: format!("{id}_name"),
            hosts: Vec::new(),
            origin: ORIGIN_CREATED.to_owned(),
            state: state.to_owned(),
            error: None,
            detail: None,
            on_host: None,
            behind: false,
            created_at: now,
            updated_at: now,
        }
    }

    fn right(login: &str, read: bool, change: bool) -> grant::Model {
        grant::Model {
            database_user_id: login.to_owned(),
            database_id: "d1".to_owned(),
            can_read: read,
            can_write: false,
            can_change: change,
            state: grant::STATE_ACTIVE.to_owned(),
            error: None,
            detail: None,
        }
    }

    #[test]
    fn a_postgres_database_names_the_access_a_restore_gives_back() {
        let found = described(
            vec![base("d1", "shop", Some("shop_owner"))],
            vec![
                right("writer", false, true),
                right("reader", true, false),
                right("none", false, false),
                right("failed", true, false),
            ],
            vec![
                role("writer", login::STATE_SUSPENDED),
                role("reader", login::STATE_ACTIVE),
                role("none", login::STATE_ACTIVE),
                role("failed", login::STATE_ERROR),
            ],
        );
        let access = |login: &str, write| PostgresAccess {
            login: login.to_owned(),
            write,
        };
        assert_eq!(
            found,
            [PostgresDatabase {
                name: "shop".to_owned(),
                barred: None,
                access: vec![access("reader_name", false), access("writer_name", true)],
            }]
        );
    }

    #[test]
    fn a_database_is_barred_by_a_name_the_panel_would_not_give_or_by_another_owner() {
        let barred = |name: &str, owner: Option<&str>| {
            described(vec![base("d1", name, owner)], Vec::new(), Vec::new())[0].barred
        };
        assert_eq!(barred("shop", Some("shop_owner")), None);
        assert_eq!(barred("shop", Some("alice")), Some(PostgresBar::Owner));
        for name in ["1shop", "pg_shop", "keel"] {
            let owner = format!("{name}_owner");
            assert_eq!(
                barred(name, Some(&owner)),
                Some(PostgresBar::Name),
                "{name}"
            );
        }
    }
}
