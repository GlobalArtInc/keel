use keel::prelude::*;
use keel::sdk::sea_orm::{ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter, QuerySelect};
use keel_dbclient::api::ClientHost;

use crate::component::engine_off;
use crate::names::bare_name;
use crate::road::Engine;
use crate::server::{self, LOCAL, VIA_NETWORK};
use crate::servers::{self, Own};
use crate::{database, login};

const UNKNOWN: &str = "hosting.database.error.server";
const ENGINE_OFF: &str = "hosting.database.error.engine_off";
pub(crate) const ENGINE_ABSENT: &str = "hosting.database.error.engine_absent";
const RESERVED: &str = "hosting.database.error.reserved";
const OWNER_ROLE: &str = "hosting.database.error.owner_role";
const NO_HOSTS: &str = "hosting.database.error.no_hosts";
const HOSTLESS: &str = "hosting.database.error.hostless";
const HOST: &str = "hosting.database.error.host";
const HOSTS_MAX: usize = 32;
const LOCALHOST: &str = "localhost";
const ANYWHERE: &str = "%";
const OWNER_SUFFIX: &str = "_owner";
const SYSTEM_PREFIX: &str = "pg_";
const PG_DATABASE_MAX: usize = 57;
const PG_LOGIN_MAX: usize = 63;
const MARIADB_DATABASE_MAX: usize = 64;
const MARIADB_LOGIN_MAX: usize = 32;
const PG_DATABASES: [&str; 4] = ["postgres", "template0", "template1", "keel"];
const PG_ROLES: [&str; 2] = ["postgres", "keel"];
const MARIADB_DATABASES: [&str; 5] = [
    "mysql",
    "information_schema",
    "performance_schema",
    "sys",
    "keel_agent",
];
const MARIADB_LOGINS: [&str; 4] = ["root", "mariadb.sys", "mysql", "debian-sys-maint"];
const MARIADB_DEFINER: &str = "keel.definer.";

pub(crate) fn plain_database(name: &str) -> bool {
    bare_name(name, PG_DATABASE_MAX)
        && !name.starts_with(SYSTEM_PREFIX)
        && !PG_DATABASES.contains(&name)
}

pub(crate) struct Place {
    pub(crate) row: server::Model,
    pub(crate) engine: Engine,
}

impl Place {
    pub(crate) async fn held<P>(call: &Call<P>, id: &str) -> Result<Self> {
        let db = call.tx()?;
        let row = server::Entity::find_by_id(id)
            .lock_shared()
            .one(db)
            .await?
            .ok_or_else(|| {
                if id == LOCAL {
                    KeelError::conflict(ENGINE_ABSENT).field("server")
                } else {
                    KeelError::validation(UNKNOWN)
                        .field("server")
                        .param("server", id)
                }
            })?;
        server::refuse_leaving(&row).map_err(|refused| refused.field("server"))?;
        refuse_resting(call, db, &row).await?;
        Self::of(row)
    }

    pub(crate) fn of(row: server::Model) -> Result<Self> {
        let engine = Engine::of(&row.kind).ok_or_else(|| {
            KeelError::internal(UNKNOWN)
                .field("server")
                .param("server", row.id.as_str())
        })?;
        Ok(Self { row, engine })
    }

    pub(crate) fn remote(&self) -> bool {
        self.row.via == VIA_NETWORK
    }

    pub(crate) fn database_max(&self, local: usize) -> usize {
        match (self.remote(), self.engine) {
            (false, _) => local,
            (true, Engine::Postgresql) => PG_DATABASE_MAX,
            (true, Engine::Mariadb) => MARIADB_DATABASE_MAX,
        }
    }

    pub(crate) fn login_max(&self, local: usize) -> usize {
        match (self.remote(), self.engine) {
            (false, _) => local,
            (true, Engine::Postgresql) => PG_LOGIN_MAX,
            (true, Engine::Mariadb) => MARIADB_LOGIN_MAX,
        }
    }

    pub(crate) fn owner_role(&self, database: &str) -> Option<String> {
        if self.remote() {
            self.engine.owner_role(database)
        } else {
            None
        }
    }

    pub(crate) async fn refuse_database<C: ConnectionTrait>(
        &self,
        db: &C,
        name: &str,
    ) -> Result<()> {
        if !self.remote() {
            return Ok(());
        }
        let owned_by_a_system_role =
            self.engine == Engine::Postgresql && name.starts_with(SYSTEM_PREFIX);
        if owned_by_a_system_role || self.reserved_database(&servers::own(db).await?, name) {
            return Err(reserved_name(name));
        }
        let Some(role) = self.owner_role(name) else {
            return Ok(());
        };
        if self.role_taken(db, &role).await? {
            return Err(KeelError::conflict(OWNER_ROLE)
                .field("name")
                .param("name", name)
                .param("role", role));
        }
        Ok(())
    }

    pub(crate) async fn refuse_login<C: ConnectionTrait>(&self, db: &C, name: &str) -> Result<()> {
        if !self.remote() {
            return Ok(());
        }
        if self.reserved_login(&servers::own(db).await?, name) {
            return Err(reserved_name(name));
        }
        if self.engine == Engine::Postgresql && self.owner_of_a_row(db, name).await? {
            return Err(KeelError::conflict(OWNER_ROLE)
                .field("name")
                .param("name", name)
                .param("role", name));
        }
        Ok(())
    }

    pub(crate) fn own_database(&self, own: &Own, name: &str) -> bool {
        own.may_be(&self.row) && own.database == name
    }

    pub(crate) fn own_role(&self, own: &Own, name: &str) -> bool {
        own.may_be(&self.row) && own.role == name
    }

    pub(crate) fn reserved_database(&self, own: &Own, name: &str) -> bool {
        let kept = match self.engine {
            Engine::Postgresql => {
                PG_DATABASES.contains(&name) || self.row.maintenance_db.as_deref() == Some(name)
            }
            Engine::Mariadb => MARIADB_DATABASES.contains(&name),
        };
        self.remote() && (kept || self.own_database(own, name))
    }

    pub(crate) fn only_maintenance(&self, own: &Own, name: &str) -> bool {
        self.row.maintenance_db.as_deref() == Some(name)
            && !PG_DATABASES.contains(&name)
            && !self.own_database(own, name)
    }

    pub(crate) fn reserved_login(&self, own: &Own, name: &str) -> bool {
        let kept = match self.engine {
            Engine::Postgresql => PG_ROLES.contains(&name) || name.starts_with(SYSTEM_PREFIX),
            Engine::Mariadb => MARIADB_LOGINS.contains(&name) || name.starts_with(MARIADB_DEFINER),
        };
        self.remote()
            && (kept || self.row.login.as_deref() == Some(name) || self.own_role(own, name))
    }

    async fn role_taken<C: ConnectionTrait>(&self, db: &C, role: &str) -> Result<bool> {
        Ok(login::Entity::find()
            .filter(login::Column::ServerId.eq(self.row.id.as_str()))
            .filter(login::Column::Name.eq(role))
            .one(db)
            .await?
            .is_some())
    }

    async fn owner_of_a_row<C: ConnectionTrait>(&self, db: &C, name: &str) -> Result<bool> {
        let by_role = database::Entity::find()
            .filter(database::Column::ServerId.eq(self.row.id.as_str()))
            .filter(database::Column::OwnerRole.eq(name))
            .one(db)
            .await?
            .is_some();
        let by_name = match name.strip_suffix(OWNER_SUFFIX) {
            Some(base) if !base.is_empty() => database::Entity::find()
                .filter(database::Column::ServerId.eq(self.row.id.as_str()))
                .filter(database::Column::Name.eq(base))
                .one(db)
                .await?
                .is_some(),
            _ => false,
        };
        Ok(by_role || by_name)
    }

    pub(crate) fn hosts(&self, given: Option<&[String]>) -> Result<Vec<String>> {
        if self.engine == Engine::Postgresql {
            return match given {
                Some(hosts) if !hosts.is_empty() => {
                    Err(KeelError::validation(HOSTLESS).field("hosts"))
                }
                _ => Ok(Vec::new()),
            };
        }
        let hosts: Vec<String> = match given {
            Some(hosts) if !hosts.is_empty() => {
                hosts.iter().map(|host| host.trim().to_owned()).collect()
            }
            Some(_) => return Err(KeelError::validation(NO_HOSTS).field("hosts")),
            None if self.remote() => self
                .row
                .default_hosts
                .iter()
                .filter(|host| host.as_str() != ANYWHERE)
                .cloned()
                .collect(),
            None => vec![LOCALHOST.to_owned()],
        };
        if hosts.is_empty() {
            return Err(KeelError::validation(NO_HOSTS).field("hosts"));
        }
        checked_hosts(hosts)
    }
}

pub(crate) async fn refuse_resting<P>(call: &Call<P>, db: &Db, row: &server::Model) -> Result<()> {
    let parts = call.require::<dyn Components>()?;
    match engine_off(parts.as_ref(), db, row).await? {
        Some(name) => Err(KeelError::conflict(ENGINE_OFF)
            .field("server")
            .param("name", name)),
        None => Ok(()),
    }
}

pub(crate) fn checked_hosts(hosts: Vec<String>) -> Result<Vec<String>> {
    if hosts.len() > HOSTS_MAX {
        return Err(KeelError::validation(HOST)
            .field("hosts")
            .param("max", HOSTS_MAX));
    }
    let mut seen: Vec<String> = Vec::with_capacity(hosts.len());
    for host in hosts {
        let parsed = ClientHost::parse(&host).map_err(|_| {
            KeelError::validation(HOST)
                .field("hosts")
                .param("host", host.as_str())
                .param("max", HOSTS_MAX)
        })?;
        let host = parsed.as_str().to_owned();
        if !seen.contains(&host) {
            seen.push(host);
        }
    }
    seen.sort();
    Ok(seen)
}

fn reserved_name(name: &str) -> KeelError {
    KeelError::validation(RESERVED)
        .field("name")
        .param("name", name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_are_parsed_once_each_and_sorted() {
        assert_eq!(
            checked_hosts(vec![
                "10.0.0.1".into(),
                "localhost".into(),
                "10.0.0.1".into()
            ])
            .expect("hosts"),
            ["10.0.0.1", "localhost"]
        );
        for wrong in ["a b", "10.0.0.256"] {
            let refused =
                checked_hosts(vec!["localhost".into(), wrong.into()]).expect_err("not an address");
            assert_eq!(refused.key(), HOST, "{wrong}");
            assert_eq!(refused.to_call_error().fields[0].path, "hosts", "{wrong}");
        }
        assert!(checked_hosts(vec!["h".into(); HOSTS_MAX + 1]).is_err());
    }
}
