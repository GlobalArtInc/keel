use std::sync::OnceLock;

use keel::prelude::*;
use keel::sdk::sea_orm::{DatabaseConnection, EntityTrait};
use keel::sdk::system::SecretCipher;
use keel::sdk::tokio::sync::{OwnedSemaphorePermit, Semaphore};
use keel_dbclient::api::{Access, ClientHost, DbClient, NewLogin, Owned, Password, Rights, Server};
use keel_host::api::{HostExecutor, Origin};

use crate::kept::Former;
use crate::server::{self, KIND_MARIADB, KIND_POSTGRESQL, VIA_AGENT};
use crate::servers;
use crate::sizes::SIZES_WAIT;
use crate::survey::{self, bounded};

const OP: &str = "mariadb.exec";
const STORED: &str = "hosting.database.server.error.stored";
const GONE: &str = "hosting.database.error.server_gone";
const LANES: &str = "hosting.database.error.lanes";
const HOST_EXISTS: &str = "host.error.exists";
pub(crate) const HOST_POLICY: &str = "host.error.policy";
const HOST_GONE: &str = "host.error.not_found";
const CLIENT_TAKEN: &str = "dbclient.error.exists";
const CLIENT_GONE: &str = "dbclient.error.not_found";
const NOTHING_MADE: [&str; 14] = [
    "dbclient.error.auth",
    "dbclient.error.busy",
    "dbclient.error.client_host",
    "dbclient.error.connect",
    "dbclient.error.denied",
    "dbclient.error.environment",
    "dbclient.error.host",
    "dbclient.error.name",
    CLIENT_GONE,
    "dbclient.error.password",
    "dbclient.error.public_address",
    "dbclient.error.reserved",
    "dbclient.error.rights_left",
    "dbclient.error.unsupported",
];
const DETAIL: &str = "detail";
const OWNER_SUFFIX: &str = "_owner";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Engine {
    Mariadb,
    Postgresql,
}

impl Engine {
    pub(crate) fn of(kind: &str) -> Option<Self> {
        match kind {
            KIND_MARIADB => Some(Self::Mariadb),
            KIND_POSTGRESQL => Some(Self::Postgresql),
            _ => None,
        }
    }

    pub(crate) fn owner_role(self, database: &str) -> Option<String> {
        match self {
            Self::Postgresql => Some(format!("{database}{OWNER_SUFFIX}")),
            Self::Mariadb => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Verdict {
    Taken,
    Refused,
    Unknown,
}

#[derive(Serialize)]
#[serde(crate = "keel::sdk::serde", tag = "statement")]
enum Statement<'a> {
    #[serde(rename = "database.create")]
    DatabaseCreate { database: &'a str },
    #[serde(rename = "database.drop")]
    DatabaseDrop { database: &'a str },
    #[serde(rename = "user.create")]
    UserCreate {
        user: &'a str,
        password: &'a str,
        hosts: &'a [String],
    },
    #[serde(rename = "user.restore")]
    UserRestore {
        user: &'a str,
        method: &'a str,
        secret: &'a str,
        hosts: &'a [String],
    },
    #[serde(rename = "user.password")]
    UserPassword { user: &'a str, password: &'a str },
    #[serde(rename = "user.drop")]
    UserDrop { user: &'a str },
    #[serde(rename = "user.lock")]
    UserLock { user: &'a str },
    #[serde(rename = "user.unlock")]
    UserUnlock { user: &'a str },
    #[serde(rename = "revoke")]
    Revoke { user: &'a str, database: &'a str },
    #[serde(rename = "privileges.set")]
    PrivilegesSet {
        user: &'a str,
        database: &'a str,
        read: bool,
        write: bool,
        change: bool,
        hosts: &'a [String],
    },
}

enum Way {
    Agent {
        host: Arc<dyn HostExecutor>,
        origin: Origin,
    },
    Network {
        client: Arc<dyn DbClient>,
        target: Box<Server>,
    },
}

pub(crate) struct Road {
    pub(crate) server: String,
    pub(crate) engine: Engine,
    pub(crate) on_this_host: bool,
    way: Way,
}

pub(crate) struct Ways {
    pub(crate) host: Arc<dyn HostExecutor>,
    pub(crate) client: Arc<dyn DbClient>,
    pub(crate) cipher: Arc<dyn SecretCipher>,
}

impl Ways {
    pub(crate) fn of<P>(call: &Call<P>) -> Result<Self> {
        Ok(Self {
            host: call.require::<dyn HostExecutor>()?,
            client: call.require::<dyn DbClient>()?,
            cipher: call.require::<dyn SecretCipher>()?,
        })
    }

    pub(crate) fn at_start(ctx: &Context) -> Result<Self> {
        Ok(Self {
            host: ctx.require::<dyn HostExecutor>()?,
            client: ctx.require::<dyn DbClient>()?,
            cipher: ctx.require::<dyn SecretCipher>()?,
        })
    }

    pub(crate) async fn road(&self, db: &Db, server_id: &str, origin: Origin) -> Result<Road> {
        let row = server::Entity::find_by_id(server_id)
            .one(db)
            .await?
            .ok_or_else(|| KeelError::internal(GONE).param("server", server_id))?;
        self.road_of(&row, origin)
    }

    pub(crate) fn road_of(&self, row: &server::Model, origin: Origin) -> Result<Road> {
        let engine = Engine::of(&row.kind).ok_or_else(|| stored(row, "kind"))?;
        let way = if row.via == VIA_AGENT {
            Way::Agent {
                host: Arc::clone(&self.host),
                origin,
            }
        } else {
            Way::Network {
                client: Arc::clone(&self.client),
                target: Box::new(servers::target(row, self.cipher.as_ref())?),
            }
        };
        Ok(Road {
            server: row.id.clone(),
            engine,
            on_this_host: server::on_this_host(row),
            way,
        })
    }
}

fn stored(row: &server::Model, field: &str) -> KeelError {
    KeelError::internal(STORED)
        .param("server", row.id.as_str())
        .param("field", field)
}

impl Road {
    pub(crate) fn networked(&self) -> bool {
        matches!(self.way, Way::Network { .. })
    }

    pub(crate) fn verdict(&self, error: &KeelError, bare: bool) -> Verdict {
        let key = error.key();
        match &self.way {
            Way::Agent { .. } => match key {
                HOST_EXISTS => Verdict::Taken,
                HOST_POLICY if bare => Verdict::Taken,
                HOST_POLICY => Verdict::Refused,
                _ => Verdict::Unknown,
            },
            Way::Network { .. } => client_verdict(key),
        }
    }

    pub(crate) fn found(&self, error: &KeelError) -> bool {
        error.key()
            == match self.way {
                Way::Agent { .. } => HOST_EXISTS,
                Way::Network { .. } => CLIENT_TAKEN,
            }
    }

    pub(crate) fn detail_of(&self, error: &KeelError) -> Option<String> {
        match self.way {
            Way::Agent { .. } => None,
            Way::Network { .. } => error
                .params()
                .get(DETAIL)
                .and_then(Value::as_str)
                .map(str::to_owned),
        }
    }

    async fn run(&self, statement: &Statement<'_>) -> Result<()> {
        let Way::Agent { host, origin } = &self.way else {
            return Err(KeelError::internal(STORED).param("server", self.server.as_str()));
        };
        let _: Value = host.on(origin.clone()).op(OP, statement).await?;
        Ok(())
    }

    async fn run_drop(&self, name: &str, statement: &Statement<'_>) -> Result<()> {
        match self.run(statement).await {
            Err(missing) if missing.key() == HOST_GONE => {
                tracing::info!(
                    name,
                    server = self.server.as_str(),
                    "what was being dropped was no longer on this server"
                );
                Ok(())
            }
            dropped => dropped,
        }
    }

    pub(crate) async fn create_database(&self, name: &str) -> Result<()> {
        match &self.way {
            Way::Agent { .. } => {
                self.run(&Statement::DatabaseCreate { database: name })
                    .await
            }
            Way::Network { client, target } => client.create_database(target, name).await,
        }
    }

    pub(crate) async fn holds_database(&self, name: &str, owner: Option<&str>) -> Result<bool> {
        match &self.way {
            Way::Agent { .. } => Ok(true),
            Way::Network { client, target } => {
                Ok(client.databases(target).await?.iter().any(|found| {
                    found.name == name
                        && owner.is_none_or(|owner| found.owner.as_deref() == Some(owner))
                }))
            }
        }
    }

    pub(crate) async fn holds_login(&self, name: &str) -> Result<bool> {
        match &self.way {
            Way::Agent { host, origin } => {
                let listed = survey::agent_logins(host.as_ref(), origin.clone());
                Ok(bounded(SIZES_WAIT, listed).await?.holds(name))
            }
            Way::Network { client, target } => Ok(client
                .logins(target)
                .await?
                .iter()
                .any(|login| login.name == name)),
        }
    }

    pub(crate) async fn drop_database(
        &self,
        name: &str,
        owner: Option<&str>,
        grantees: &[String],
    ) -> Result<()> {
        match &self.way {
            Way::Agent { .. } => {
                for user in grantees {
                    let revoke = Statement::Revoke {
                        user,
                        database: name,
                    };
                    if let Err(failure) = self.run(&revoke).await {
                        tracing::warn!(
                            login = user.as_str(),
                            database = name,
                            error = failure.key(),
                            "a right on a database being dropped was not taken back first"
                        );
                    }
                }
                self.run_drop(name, &Statement::DatabaseDrop { database: name })
                    .await
            }
            Way::Network { client, target } => {
                let dropped = client.drop_database(target, name, owner).await?;
                if let Some(left) = dropped.owner_left {
                    tracing::warn!(
                        database = name,
                        server = self.server.as_str(),
                        left = left.as_str(),
                        "the owner role of a dropped database stays on the server"
                    );
                }
                Ok(())
            }
        }
    }

    pub(crate) async fn create_login(
        &self,
        name: &str,
        password: &Secret,
        hosts: &[String],
    ) -> Result<()> {
        match &self.way {
            Way::Agent { .. } => {
                self.run(&Statement::UserCreate {
                    user: name,
                    password: password.expose(),
                    hosts,
                })
                .await
            }
            Way::Network { client, target } => {
                let login = NewLogin {
                    name: name.to_owned(),
                    password: Password::new(password.expose()),
                    hosts: self.client_hosts(hosts)?,
                };
                client.create_login(target, &login).await
            }
        }
    }

    pub(crate) async fn restore_login(
        &self,
        name: &str,
        former: &Former,
        hosts: &[String],
    ) -> Result<()> {
        self.run(&Statement::UserRestore {
            user: name,
            method: &former.method,
            secret: former.secret.expose(),
            hosts,
        })
        .await
    }

    pub(crate) async fn set_password(&self, name: &str, password: &Secret) -> Result<()> {
        match &self.way {
            Way::Agent { .. } => {
                self.run(&Statement::UserPassword {
                    user: name,
                    password: password.expose(),
                })
                .await
            }
            Way::Network { client, target } => {
                client
                    .set_password(target, name, &Password::new(password.expose()))
                    .await
            }
        }
    }

    pub(crate) async fn lock(&self, name: &str) -> Result<()> {
        match &self.way {
            Way::Agent { .. } => self.run(&Statement::UserLock { user: name }).await,
            Way::Network { client, target } => client.lock_login(target, name).await,
        }
    }

    pub(crate) async fn unlock(&self, name: &str) -> Result<()> {
        match &self.way {
            Way::Agent { .. } => self.run(&Statement::UserUnlock { user: name }).await,
            Way::Network { client, target } => client.unlock_login(target, name).await,
        }
    }

    pub(crate) async fn drop_login(&self, name: &str, databases: &[String]) -> Result<()> {
        match &self.way {
            Way::Agent { .. } => {
                self.run_drop(name, &Statement::UserDrop { user: name })
                    .await
            }
            Way::Network { client, target } => {
                if self.engine == Engine::Postgresql {
                    for database in databases {
                        if let Err(failure) = client.revoke_access(target, database, name).await {
                            tracing::warn!(
                                login = name,
                                database = database.as_str(),
                                error = failure.key(),
                                detail = ?failure.params().get(DETAIL),
                                "a right of a login being dropped was not taken back first"
                            );
                        }
                    }
                }
                match client.drop_login(target, name).await {
                    Err(missing) if gone(&missing) => {
                        if self.holds_login(name).await? {
                            return Err(missing);
                        }
                        tracing::info!(
                            login = name,
                            server = self.server.as_str(),
                            "a login being dropped was no longer on its server"
                        );
                        Ok(())
                    }
                    dropped => dropped,
                }
            }
        }
    }

    pub(crate) async fn owned_by(&self, name: &str) -> Result<Vec<Owned>> {
        match &self.way {
            Way::Agent { .. } => Ok(Vec::new()),
            Way::Network { client, target } => client.owned_by(target, name).await,
        }
    }

    pub(crate) async fn set_access(
        &self,
        login: &str,
        database: &str,
        rights: Rights,
        hosts: &[String],
    ) -> Result<()> {
        match &self.way {
            Way::Agent { .. } => {
                self.run(&Statement::PrivilegesSet {
                    user: login,
                    database,
                    read: rights.read,
                    write: rights.write,
                    change: rights.change,
                    hosts,
                })
                .await
            }
            Way::Network { client, target } => {
                let access = Access {
                    database: database.to_owned(),
                    login: login.to_owned(),
                    rights,
                    hosts: self.client_hosts(hosts)?,
                };
                client.set_access(target, &access).await
            }
        }
    }

    pub(crate) async fn take_access(
        &self,
        login: &str,
        database: &str,
        hosts: &[String],
    ) -> Result<()> {
        match self.set_access(login, database, Rights::NONE, hosts).await {
            Err(missing) if gone(&missing) => {
                if self.holds_database(database, None).await? && self.holds_login(login).await? {
                    return Err(missing);
                }
                tracing::info!(
                    login,
                    database,
                    server = self.server.as_str(),
                    "a right being taken away was gone from its server with its database or its login"
                );
                Ok(())
            }
            taken => taken,
        }
    }

    pub(crate) fn moves_hosts_alone(&self) -> bool {
        self.networked() && self.engine == Engine::Mariadb
    }

    pub(crate) async fn hosts_on_server(&self, login: &str) -> Result<Option<Vec<String>>> {
        match &self.way {
            Way::Network { client, target } if self.engine == Engine::Mariadb => Ok(client
                .logins(target)
                .await?
                .into_iter()
                .find(|found| found.name == login)
                .map(|found| found.hosts)),
            _ => Ok(None),
        }
    }

    pub(crate) async fn set_hosts(&self, login: &str, hosts: &[String]) -> Result<()> {
        match &self.way {
            Way::Network { client, target } if self.engine == Engine::Mariadb => {
                client
                    .set_hosts(target, login, &self.client_hosts(hosts)?)
                    .await
            }
            _ => Ok(()),
        }
    }

    fn client_hosts(&self, hosts: &[String]) -> Result<Vec<ClientHost>> {
        match self.engine {
            Engine::Postgresql => Ok(Vec::new()),
            Engine::Mariadb => hosts.iter().map(|host| ClientHost::kept(host)).collect(),
        }
    }
}

pub(crate) fn gone(error: &KeelError) -> bool {
    error.key() == CLIENT_GONE
}

fn client_verdict(key: &str) -> Verdict {
    if key == CLIENT_TAKEN {
        Verdict::Taken
    } else if NOTHING_MADE.contains(&key) {
        Verdict::Refused
    } else {
        Verdict::Unknown
    }
}

#[derive(Default)]
pub(crate) struct Lanes {
    permits: OnceLock<Arc<Semaphore>>,
}

impl Lanes {
    pub(crate) async fn enter(&self, road: &Road, db: &Db) -> Result<Option<OwnedSemaphorePermit>> {
        if !road.networked() {
            return Ok(None);
        }
        let permits = self
            .permits
            .get_or_init(|| Arc::new(Semaphore::new(share(db.connection()))));
        Arc::clone(permits)
            .acquire_owned()
            .await
            .map(Some)
            .map_err(|_| KeelError::internal(LANES))
    }
}

fn share(connection: Option<&DatabaseConnection>) -> usize {
    let size = match connection {
        Some(connection @ DatabaseConnection::SqlxPostgresPoolConnection(_)) => connection
            .get_postgres_connection_pool()
            .options()
            .get_max_connections(),
        _ => 1,
    };
    lanes_for(size)
}

fn lanes_for(pool: u32) -> usize {
    usize::try_from(pool.saturating_sub(1) / 2)
        .unwrap_or(1)
        .max(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_network_hook_takes_less_than_half_of_the_pool() {
        assert_eq!(share(None), 1);
        for (pool, lanes) in [(20_u32, 9_usize), (10, 4), (4, 1), (3, 1), (1, 1)] {
            assert_eq!(lanes_for(pool), lanes, "{pool}");
        }
    }

    #[test]
    fn a_creation_the_server_never_took_is_refused_and_a_broken_one_is_unknown() {
        for (key, verdict) in [
            ("dbclient.error.exists", Verdict::Taken),
            ("dbclient.error.busy", Verdict::Refused),
            ("dbclient.error.auth", Verdict::Refused),
            ("dbclient.error.connect", Verdict::Refused),
            ("dbclient.error.lost", Verdict::Unknown),
            ("dbclient.error.timeout", Verdict::Unknown),
            ("dbclient.error.tls", Verdict::Unknown),
            ("dbclient.error.server", Verdict::Unknown),
            ("dbclient.error.internal", Verdict::Unknown),
        ] {
            assert_eq!(client_verdict(key), verdict, "{key}");
        }
    }

    #[test]
    fn an_owner_role_is_made_for_a_postgresql_database_alone() {
        assert_eq!(
            Engine::Postgresql.owner_role("shop").as_deref(),
            Some("shop_owner")
        );
        assert_eq!(Engine::Mariadb.owner_role("shop"), None);
    }
}
