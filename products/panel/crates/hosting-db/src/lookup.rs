use std::collections::HashMap;
use std::sync::OnceLock;

use keel::prelude::*;
use keel::sdk::sea_orm::{ColumnTrait, Condition, EntityTrait, QueryFilter, QueryOrder};
use keel_dbclient::api::Rights;
use keel_host::api::Origin;

use crate::api::{
    Databases, Failed, FailedKind, PostgresAccess, PostgresBar, PostgresDatabase, local_postgres,
};
use crate::database::{self, STATE_ACTIVE};
use crate::host::{Effects, Errand};
use crate::place::plain_database;
use crate::server::LOCAL;
use crate::{grant, login};

const DETACHED: &str = "hosting.database.error.detached";

#[derive(Default)]
pub(crate) struct Lookup {
    effects: OnceLock<Effects>,
}

impl Lookup {
    pub(crate) fn attach(&self, ctx: &Context) -> Result<()> {
        let effects = Effects::at_start(ctx)?;
        if self.effects.set(effects).is_err() {
            tracing::warn!("the databases were attached twice; the first services stand");
        }
        Ok(())
    }

    fn attached(&self) -> Result<&Effects> {
        self.effects
            .get()
            .ok_or_else(|| KeelError::internal(DETACHED))
    }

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

fn failed_login(row: login::Model) -> Failed {
    let needs_password = row.on_host != Some(true) && row.kept_secret_enc.is_none();
    Failed {
        id: row.id,
        name: row.name,
        kind: if needs_password {
            FailedKind::LoginWithoutPassword
        } else {
            FailedKind::Login
        },
        changed_at: row.updated_at,
    }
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

fn moved(
    restored: &PostgresDatabase,
    grants: &[grant::Model],
    logins: Vec<login::Model>,
) -> Vec<(login::Model, Rights)> {
    logins
        .into_iter()
        .filter_map(|login| {
            let given = restored
                .access
                .iter()
                .find(|access| access.login == login.name)
                .map(|access| access.write);
            let row = grants.iter().find(|row| row.database_user_id == login.id);
            let rights = row.map_or(Rights::NONE, grant::Model::rights);
            let wanted = (rights != Rights::NONE).then_some(rights.write);
            let settled = row.is_none_or(|row| row.state == grant::STATE_ACTIVE);
            (wanted != given || !settled).then_some((login, rights))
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

    async fn catch_up_postgres(
        &self,
        db: &Db,
        origin: &Origin,
        account: &Id,
        user: &Id,
        restored: &PostgresDatabase,
    ) -> Result<()> {
        let Some(server) = local_postgres(db).await? else {
            return Ok(());
        };
        let server = server.to_string();
        let here = Condition::all()
            .add(database::Column::ServerId.eq(server.as_str()))
            .add(database::Column::Name.eq(restored.name.as_str()));
        let Some(row) = Self::held(db, account, user, here).await?.pop() else {
            return Ok(());
        };
        let grants = grant::Entity::find()
            .filter(grant::Column::DatabaseId.eq(row.id.as_str()))
            .all(db)
            .await?;
        let logins = login::Entity::find()
            .filter(login::Column::AccountId.eq(row.account_id.as_str()))
            .filter(login::Column::ServerId.eq(server.as_str()))
            .filter(
                Condition::any()
                    .add(
                        login::Column::Id
                            .is_in(grants.iter().map(|row| row.database_user_id.as_str())),
                    )
                    .add(
                        login::Column::Name
                            .is_in(restored.access.iter().map(|access| access.login.as_str())),
                    ),
            )
            .all(db)
            .await?;
        let effects = self.attached()?;
        let errand = Errand::by(db.clone(), origin.clone());
        let mut first = None;
        for (login, rights) in moved(restored, &grants, logins) {
            let ready = if rights == Rights::NONE {
                login::sheds_rights
            } else {
                login::usable
            };
            if let Err(error) = effects
                .send_right_for(&errand, &login.id, &row.id, ready, None)
                .await
            {
                first.get_or_insert(error);
            }
        }
        first.map_or(Ok(()), Err)
    }

    async fn compare(&self, db: &Db, origin: &Origin) -> Result<()> {
        let effects = self.attached()?;
        if effects.paused() {
            return Ok(());
        }
        let errand = Errand::by(db.clone(), origin.clone());
        let databases = effects.check_undumped(&errand).await;
        effects.check_uncompared(&errand).await?;
        databases
    }

    async fn failed(&self, db: &Db, user: &Id) -> Result<Vec<Failed>> {
        let user = user.to_string();
        let databases = database::Entity::find()
            .filter(database::Column::UserId.eq(user.as_str()))
            .filter(database::Column::ServerId.eq(LOCAL))
            .filter(database::Column::State.eq(database::STATE_ERROR))
            .order_by_asc(database::Column::Name)
            .all(db)
            .await?;
        let logins = login::Entity::find()
            .filter(login::Column::UserId.eq(user))
            .filter(login::Column::ServerId.eq(LOCAL))
            .filter(login::Column::State.eq(login::STATE_ERROR))
            .order_by_asc(login::Column::Name)
            .all(db)
            .await?;
        let mut failed: Vec<Failed> = databases
            .into_iter()
            .map(|row| Failed {
                id: row.id,
                name: row.name,
                kind: FailedKind::Database,
                changed_at: row.updated_at,
            })
            .collect();
        failed.extend(logins.into_iter().map(failed_login));
        Ok(failed)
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
            undumped: false,
            leaving: false,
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
            uncompared: false,
            kept_method: None,
            kept_secret_enc: None,
            leaving: false,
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
    fn rights_given_changed_taken_or_still_on_their_way_during_a_restore_are_sent_again() {
        let restored = PostgresDatabase {
            name: "shop".to_owned(),
            barred: None,
            access: ["same_name", "raised_name", "taken_name", "waiting_name"]
                .map(|login| PostgresAccess {
                    login: login.to_owned(),
                    write: false,
                })
                .to_vec(),
        };
        let waiting = grant::Model {
            state: grant::STATE_PENDING.to_owned(),
            ..right("waiting", true, false)
        };
        let grants = [
            right("same", true, false),
            right("raised", true, true),
            right("new", true, false),
            waiting,
        ];
        let logins = ["same", "raised", "taken", "new", "waiting"]
            .map(|id| role(id, STATE_ACTIVE))
            .to_vec();
        let sent: Vec<(String, bool, bool)> = moved(&restored, &grants, logins)
            .into_iter()
            .map(|(login, rights)| (login.id, rights.read, rights.write))
            .collect();
        assert_eq!(
            sent,
            [
                ("raised".to_owned(), true, true),
                ("taken".to_owned(), false, false),
                ("new".to_owned(), true, false),
                ("waiting".to_owned(), true, false),
            ]
        );
    }

    #[test]
    fn a_failed_login_needs_a_password_only_when_it_is_not_there_and_none_is_kept() {
        let kind = |on_host, kept: Option<&str>| {
            failed_login(login::Model {
                on_host,
                kept_secret_enc: kept.map(str::to_owned),
                ..role("shop", login::STATE_ERROR)
            })
            .kind
        };
        assert_eq!(kind(Some(false), None), FailedKind::LoginWithoutPassword);
        assert_eq!(kind(None, None), FailedKind::LoginWithoutPassword);
        assert_eq!(kind(Some(false), Some("sealed")), FailedKind::Login);
        assert_eq!(kind(Some(true), None), FailedKind::Login);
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
