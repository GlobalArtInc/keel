use std::fmt;
use std::path::PathBuf;

use keel_sdk::async_trait::async_trait;
use keel_sdk::{Result, Secret};
use zeroize::Zeroizing;

mod dump;
mod readable;
mod restore;

pub use crate::name::ClientHost;
pub use dump::{DbDumps, Dumped, Watch};
pub use readable::{Closed, Lack, LargeObjects, Readable, Remedy};
pub use restore::{DbReturns, Provider, Return, Returned, Shape, Withdrawn};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ServerKind {
    Postgresql,
    Mariadb,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Flavor {
    Postgresql,
    Mariadb,
    Mysql,
}

#[derive(Clone)]
pub struct Password(Zeroizing<String>);

impl Password {
    pub fn new(value: impl Into<String>) -> Self {
        Self(Zeroizing::new(value.into()))
    }

    pub(crate) fn expose(&self) -> &str {
        &self.0
    }
}

impl From<Secret> for Password {
    fn from(secret: Secret) -> Self {
        Self::new(secret.into_inner())
    }
}

impl fmt::Debug for Password {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Password(***)")
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Tls {
    Verify { ca: Option<String> },
    Off,
}

#[derive(Clone, Debug)]
pub struct Server {
    pub kind: ServerKind,
    pub host: String,
    pub port: u16,
    pub socket: Option<PathBuf>,
    pub login: String,
    pub password: Password,
    pub maintenance_db: String,
    pub tls: Tls,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rights {
    pub read: bool,
    pub write: bool,
    pub change: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Tier {
    None,
    Read,
    Write,
    Change,
}

impl Rights {
    pub const NONE: Rights = Rights {
        read: false,
        write: false,
        change: false,
    };

    pub(crate) fn tier(self) -> Tier {
        if self.change {
            Tier::Change
        } else if self.write {
            Tier::Write
        } else if self.read {
            Tier::Read
        } else {
            Tier::None
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Probe {
    pub flavor: Flavor,
    pub version: String,
    pub major: u32,
    pub minor: u32,
    pub login: String,
    pub create_databases: bool,
    pub create_logins: bool,
    pub superuser: bool,
    pub minimum: &'static str,
    pub supported: bool,
    pub public_schema_open: bool,
    pub identity: Option<String>,
    pub agent_journal: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Database {
    pub name: String,
    pub owner: Option<String>,
    pub encoding: Option<String>,
    pub size_bytes: Option<u64>,
    pub accepts_connections: bool,
    pub reserved: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Login {
    pub name: String,
    pub hosts: Vec<String>,
    pub can_login: bool,
    pub superuser: bool,
    pub reserved: bool,
    pub member: Option<bool>,
    pub alterable: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Size {
    pub database: String,
    pub bytes: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Owned {
    pub database: Option<String>,
    pub kind: String,
    pub count: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Dropped {
    pub existed: bool,
    pub owner_dropped: bool,
    pub owner_left: Option<String>,
}

#[derive(Clone, Debug)]
pub struct NewLogin {
    pub name: String,
    pub password: Password,
    pub hosts: Vec<ClientHost>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Access {
    pub database: String,
    pub login: String,
    pub rights: Rights,
    pub hosts: Vec<ClientHost>,
}

#[async_trait]
pub trait DbClient: Send + Sync {
    async fn probe(&self, server: &Server) -> Result<Probe>;
    async fn databases(&self, server: &Server) -> Result<Vec<Database>>;
    async fn logins(&self, server: &Server) -> Result<Vec<Login>>;
    async fn sizes(&self, server: &Server) -> Result<Vec<Size>>;
    async fn readable(&self, server: &Server, database: &str) -> Result<Readable>;
    async fn create_database(&self, server: &Server, name: &str) -> Result<()>;
    async fn drop_database(
        &self,
        server: &Server,
        name: &str,
        owner: Option<&str>,
    ) -> Result<Dropped>;
    async fn create_login(&self, server: &Server, login: &NewLogin) -> Result<()>;
    async fn set_password(&self, server: &Server, login: &str, password: &Password) -> Result<()>;
    async fn lock_login(&self, server: &Server, login: &str) -> Result<()>;
    async fn unlock_login(&self, server: &Server, login: &str) -> Result<()>;
    async fn drop_login(&self, server: &Server, login: &str) -> Result<()>;
    async fn owned_by(&self, server: &Server, login: &str) -> Result<Vec<Owned>>;
    async fn set_access(&self, server: &Server, access: &Access) -> Result<()>;
    async fn set_hosts(&self, server: &Server, login: &str, hosts: &[ClientHost]) -> Result<()>;

    async fn revoke_access(&self, server: &Server, database: &str, login: &str) -> Result<()> {
        let access = Access {
            database: database.to_owned(),
            login: login.to_owned(),
            rights: Rights::NONE,
            hosts: Vec::new(),
        };
        self.set_access(server, &access).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_password_never_shows_in_debug_output_of_itself_or_of_a_server() {
        let server = Server {
            kind: ServerKind::Postgresql,
            host: "db.internal".to_owned(),
            port: 5432,
            socket: None,
            login: "keel_panel".to_owned(),
            password: Password::new("hunter2-very-secret"),
            maintenance_db: "postgres".to_owned(),
            tls: Tls::Off,
        };
        let login = NewLogin {
            name: "shop".to_owned(),
            password: Password::from(Secret::new("hunter2-very-secret")),
            hosts: Vec::new(),
        };
        for printed in [
            format!("{server:?}"),
            format!("{server:#?}"),
            format!("{login:?}"),
        ] {
            assert!(!printed.contains("hunter2"), "{printed}");
            assert!(printed.contains("Password(***)"), "{printed}");
        }
        assert_eq!(server.password.expose(), "hunter2-very-secret");
    }

    #[test]
    fn the_strongest_flag_sets_the_tier() {
        let tier = |read, write, change| {
            Rights {
                read,
                write,
                change,
            }
            .tier()
        };
        assert_eq!(Rights::NONE.tier(), Tier::None);
        assert_eq!(tier(true, false, false), Tier::Read);
        assert_eq!(tier(false, true, false), Tier::Write);
        assert_eq!(tier(true, true, false), Tier::Write);
        assert_eq!(tier(false, false, true), Tier::Change);
        assert_eq!(tier(true, true, true), Tier::Change);
    }
}
