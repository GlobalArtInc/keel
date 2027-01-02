use std::fs::OpenOptions;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::process::Output;

use nix::fcntl::OFlag;
use serde::Deserialize;
use serde_json::{Value, json};

use self::address::LOCALHOST;
use self::journal::{
    Block, DATABASE, END, Journal, MISSING, NOT_OURS, REFUSED, ROW, TAKEN, USER, account,
};
use super::locks::{Claim, Held, Locks};
use super::turns::Object;
use super::{Call, Dest, seal};
use crate::policy::Policy;
use crate::process;
use crate::protocol::{ERROR_EXEC_FAILED, ERROR_EXISTS, ERROR_NOT_FOUND, ERROR_POLICY, Failure};

mod address;
mod definer;
mod journal;
mod loader;
pub(crate) mod server;

const CLIENT: &str = "mariadb";
const DUMP: &str = "mariadb-dump";
const DUMPS_ROOT: &str = "dumps";
const CHARSET: &str = "--default-character-set=utf8mb4";
const CLIENT_FLAGS: [&str; 4] = ["--sandbox", "--binary-mode", "--skip-force", CHARSET];
const SKIP_COMMENTS: &str = "--skip-comments";
const USES_ANOTHER: &str = "usesAnotherDatabase";
const HOST: &str = LOCALHOST;
const NAME_LIMIT: usize = 64;
const PASSWORD_LIMIT: usize = 256;
const NATIVE_HASH: usize = 40;
const ED25519_HASH: usize = 43;
const REDACTED: &str = "***";
const REDACTED_LENGTH: usize = 4;
const WITHHELD: &str = "the client failed; its message is withheld, since a password this short cannot be masked in it";
const ECHO: &str = "--------------";
const ERROR_LINE: &str = "ERROR ";
const SESSION: &str = "SET SESSION sql_mode = 'STRICT_TRANS_TABLES,ERROR_FOR_DIVISION_BY_ZERO,NO_AUTO_CREATE_USER,NO_ENGINE_SUBSTITUTION';";
const RESERVED: [&str; 9] = [
    "mysql",
    "information_schema",
    "performance_schema",
    "sys",
    "keel_agent",
    "root",
    "mariadb.sys",
    "debian-sys-maint",
    "PUBLIC",
];
const READ: [&str; 2] = ["SELECT", "SHOW VIEW"];
const WRITE: [&str; 6] = [
    "INSERT",
    "UPDATE",
    "DELETE",
    "LOCK TABLES",
    "CREATE TEMPORARY TABLES",
    "EXECUTE",
];
const CHANGE: [&str; 10] = [
    "CREATE",
    "ALTER",
    "DROP",
    "INDEX",
    "REFERENCES",
    "CREATE VIEW",
    "CREATE ROUTINE",
    "ALTER ROUTINE",
    "EVENT",
    "TRIGGER",
];

#[derive(Deserialize)]
#[serde(tag = "statement", deny_unknown_fields)]
pub(super) enum Statement {
    #[serde(rename = "database.create")]
    DatabaseCreate { database: String },
    #[serde(rename = "database.drop")]
    DatabaseDrop { database: String },
    #[serde(rename = "database.list")]
    DatabaseList {},
    #[serde(rename = "user.create")]
    UserCreate {
        user: String,
        password: String,
        #[serde(default)]
        hosts: Option<Vec<String>>,
    },
    #[serde(rename = "user.restore")]
    UserRestore {
        user: String,
        method: Method,
        secret: String,
        #[serde(default)]
        hosts: Option<Vec<String>>,
    },
    #[serde(rename = "user.password")]
    UserPassword { user: String, password: String },
    #[serde(rename = "user.drop")]
    UserDrop { user: String },
    #[serde(rename = "user.lock")]
    UserLock { user: String },
    #[serde(rename = "user.unlock")]
    UserUnlock { user: String },
    #[serde(rename = "user.list")]
    UserList {},
    #[serde(rename = "user.secrets")]
    UserSecrets {},
    #[serde(rename = "grant")]
    Grant { user: String, database: String },
    #[serde(rename = "revoke")]
    Revoke { user: String, database: String },
    #[serde(rename = "privileges.set")]
    PrivilegesSet {
        user: String,
        database: String,
        read: bool,
        write: bool,
        change: bool,
        hosts: Vec<String>,
    },
    #[serde(rename = "dump")]
    Dump { database: String, dest: Dest },
    #[serde(rename = "import")]
    Import { database: String, source: Dest },
}

impl Statement {
    fn object(&self, scope: &Scope<'_>) -> Result<Option<Object>, Failure> {
        let database = match self {
            Self::DatabaseCreate { database } | Self::DatabaseDrop { database } => {
                let database = scope.name(database)?;
                client(scope.call)?;
                database
            }
            Self::Dump { database, dest } => {
                let database = scope.name(database)?;
                dumps_root(dest)?;
                entry(scope.call, DUMP)?;
                scope.call.resolve(dest)?;
                database
            }
            Self::Import { database, source } => {
                let database = scope.name(database)?;
                dumps_root(source)?;
                client(scope.call)?;
                scope.call.resolve(source)?;
                database
            }
            _ => return Ok(None),
        };
        Ok(Some(Object::MariadbDatabase(database.to_owned())))
    }
}

#[derive(Clone, Copy, Deserialize)]
pub(super) enum Method {
    #[serde(rename = "mysql_native_password")]
    Native,
    #[serde(rename = "ed25519")]
    Ed25519,
}

impl Method {
    const ALL: [Self; 2] = [Self::Native, Self::Ed25519];

    fn plugin(self) -> &'static str {
        match self {
            Self::Native => "mysql_native_password",
            Self::Ed25519 => "ed25519",
        }
    }

    fn takes(self, secret: &str) -> bool {
        match self {
            Self::Native => secret.strip_prefix('*').is_some_and(|digest| {
                digest.len() == NATIVE_HASH
                    && digest
                        .bytes()
                        .all(|b| b.is_ascii_digit() || (b'A'..=b'F').contains(&b))
            }),
            Self::Ed25519 => {
                secret.len() == ED25519_HASH
                    && secret
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'/')
            }
        }
    }
}

enum SignIn<'a> {
    Password(&'a str),
    Former(Method, &'a str),
}

impl SignIn<'_> {
    fn clause(&self) -> Result<String, Failure> {
        match self {
            Self::Password(password) => Ok(format!("IDENTIFIED BY {}", password_of(password)?)),
            Self::Former(method, secret) if method.takes(secret) => Ok(format!(
                "IDENTIFIED VIA {} USING {}",
                method.plugin(),
                literal(secret)
            )),
            Self::Former(method, _) => Err(Failure::args(format!(
                "the secret is not a string the method {} stores",
                method.plugin()
            ))),
        }
    }

    fn secret(&self) -> &str {
        match self {
            Self::Password(secret) | Self::Former(_, secret) => secret,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Privileges {
    read: bool,
    write: bool,
    change: bool,
}

impl Privileges {
    fn granted(self) -> Vec<&'static str> {
        [
            (self.read, &READ[..]),
            (self.write, &WRITE[..]),
            (self.change, &CHANGE[..]),
        ]
        .into_iter()
        .filter(|(on, _)| *on)
        .flat_map(|(_, privileges)| privileges.iter().copied())
        .collect()
    }
}

#[derive(Clone, Copy)]
enum Mode<'a> {
    Strict(&'a str),
    Bare,
}

pub(super) fn copies(args: &Value) -> bool {
    matches!(
        args.get("statement").and_then(Value::as_str),
        Some("dump" | "import")
    )
}

pub(super) fn claim(
    call: &Call<'_>,
    locks: &Locks,
    statement: &Statement,
) -> Result<Claim, Failure> {
    let scope = Scope::of(call)?;
    Ok(match (statement, statement.object(&scope)?) {
        (_, None) => locks.host(),
        (Statement::Dump { .. } | Statement::Import { .. }, Some(object)) => locks.copy(object),
        (_, Some(object)) => locks.host_and(object),
    })
}

pub(super) fn exec(
    call: &Call<'_>,
    held: &mut Held,
    statement: Statement,
) -> Result<Value, Failure> {
    let scope = Scope::of(call)?;
    statement.object(&scope)?;
    match statement {
        Statement::DatabaseCreate { database } => scope.create_database(&database),
        Statement::DatabaseDrop { database } => scope.drop_database(&database),
        Statement::DatabaseList {} => scope.databases(),
        Statement::UserCreate {
            user,
            password,
            hosts,
        } => scope.create_user(&user, &SignIn::Password(&password), hosts.as_deref()),
        Statement::UserRestore {
            user,
            method,
            secret,
            hosts,
        } => scope.create_user(&user, &SignIn::Former(method, &secret), hosts.as_deref()),
        Statement::UserPassword { user, password } => scope.password(&user, &password),
        Statement::UserDrop { user } => scope.drop_user(&user),
        Statement::UserLock { user } => scope.lock(&user, "LOCK"),
        Statement::UserUnlock { user } => scope.lock(&user, "UNLOCK"),
        Statement::UserList {} => scope.users(),
        Statement::UserSecrets {} => scope.secrets(),
        Statement::Grant { user, database } => scope.grant(&user, &database),
        Statement::Revoke { user, database } => scope.revoke(&user, &database),
        Statement::PrivilegesSet {
            user,
            database,
            read,
            write,
            change,
            hosts,
        } => scope.privileges(
            &user,
            &database,
            Privileges {
                read,
                write,
                change,
            },
            &hosts,
        ),
        Statement::Dump { database, dest } => {
            let database = scope.reachable(&database)?;
            held.release_host();
            dump(call, database, &dest)
        }
        Statement::Import { database, source } => {
            let database = scope.reachable(&database)?;
            held.release_host();
            import(call, database, &source)
        }
    }
}

struct Scope<'a> {
    call: &'a Call<'a>,
    mode: Mode<'a>,
    journal: Journal<'a>,
}

impl<'a> Scope<'a> {
    fn of(call: &'a Call<'a>) -> Result<Self, Failure> {
        let (mode, prefix) = if call.bare() {
            (Mode::Bare, call.product.user_prefix.as_deref())
        } else {
            let prefix = call.user_prefix()?;
            (Mode::Strict(prefix), Some(prefix))
        };
        Ok(Self {
            call,
            mode,
            journal: Journal::new(call.product_id, prefix),
        })
    }

    fn bare(&self) -> bool {
        matches!(self.mode, Mode::Bare)
    }

    fn name<'v>(&self, value: &'v str) -> Result<&'v str, Failure> {
        match self.mode {
            Mode::Strict(prefix) => name_of(value, prefix),
            Mode::Bare => bare_name_of(self.call, value),
        }
    }

    fn addresses(&self, values: Option<&[String]>) -> Result<Vec<String>, Failure> {
        let hosts = match values {
            Some(values) => address::addresses(values)?,
            None => vec![HOST.to_owned()],
        };
        if !self.bare() && hosts != [HOST] {
            return Err(Failure::policy(format!(
                "a login of the product {} has the address {HOST} alone until its section names its accounts bare",
                self.call.product_id
            )));
        }
        Ok(hosts)
    }

    fn not_ours(&self, what: &str) -> String {
        format!(
            "{what} is not one the agent made for the product {}",
            self.call.product_id
        )
    }

    fn create_database(&self, value: &str) -> Result<Value, Failure> {
        let name = self.name(value)?;
        let mut block = Block::default();
        if self.bare() {
            block
                .refuse(
                    &Journal::database_exists(name),
                    TAKEN,
                    &format!("the database {name} exists"),
                )
                .refuse(
                    &Journal::database_named(name),
                    NOT_OURS,
                    &format!("privileges of the server already name the database {name}"),
                );
        }
        block
            .then(format!(
                "CREATE DATABASE {} CHARACTER SET utf8mb4 COLLATE utf8mb4_unicode_ci;",
                identifier(name)
            ))
            .then(self.journal.claim(DATABASE, name, ""));
        self.apply(&block, None)
    }

    fn drop_database(&self, value: &str) -> Result<Value, Failure> {
        let name = self.name(value)?;
        let mut block = Block::default();
        if self.bare() {
            block
                .refuse(
                    &format!(
                        "NOT {} AND NOT {}",
                        Journal::known(DATABASE, name),
                        Journal::database_exists(name)
                    ),
                    MISSING,
                    &format!("the database {name} is not on the server"),
                )
                .refuse(
                    &self.journal.not_owned(DATABASE, name, ""),
                    NOT_OURS,
                    &self.not_ours(&format!("the database {name}")),
                );
        }
        block
            .then(self.journal.take_rights(&escaped(name), None))
            .then(format!("DROP DATABASE IF EXISTS {};", identifier(name)))
            .then(format!("DROP USER IF EXISTS {};", loader::definer(name)))
            .then(self.journal.release(DATABASE, name, None));
        self.apply(&block, None)
    }

    fn reachable<'v>(&self, value: &'v str) -> Result<&'v str, Failure> {
        let name = self.name(value)?;
        if self.bare() {
            let mut block = Block::default();
            block.refuse(
                &self.journal.not_owned(DATABASE, name, ""),
                NOT_OURS,
                &self.not_ours(&format!("the database {name}")),
            );
            self.apply(&block, None)?;
        }
        Ok(name)
    }

    fn create_user(
        &self,
        user: &str,
        sign_in: &SignIn<'_>,
        hosts: Option<&[String]>,
    ) -> Result<Value, Failure> {
        let name = self.name(user)?;
        let hosts = self.addresses(hosts)?;
        let identified = sign_in.clause()?;
        let mut block = Block::default();
        if self.bare() {
            block
                .refuse(
                    &Journal::login_exists(name),
                    TAKEN,
                    &format!("the login {name} exists"),
                )
                .refuse(
                    &Journal::login_named(name),
                    NOT_OURS,
                    &format!("privileges of the server already name the login {name}"),
                )
                .then(self.journal.release(USER, name, None));
        }
        block.then(format!(
            "CREATE USER {};",
            hosts
                .iter()
                .map(|host| format!("{} {identified}", account(name, host)))
                .collect::<Vec<_>>()
                .join(", ")
        ));
        for host in &hosts {
            block.then(self.journal.claim(USER, name, host));
        }
        self.apply(&block, Some(sign_in.secret()))
    }

    fn password(&self, user: &str, password: &str) -> Result<Value, Failure> {
        let name = self.name(user)?;
        let secret = password_of(password)?;
        if !self.bare() {
            return run(
                self.call,
                &format!("ALTER USER {} IDENTIFIED BY {secret};", account(name, HOST)),
                Some(password),
            );
        }
        let hosts = self.hosts_of(name)?;
        let mut block = self.on_live_hosts(name, &hosts);
        block.then(format!(
            "ALTER USER IF EXISTS {};",
            hosts
                .iter()
                .map(|host| format!("{} IDENTIFIED BY {secret}", account(name, host)))
                .collect::<Vec<_>>()
                .join(", ")
        ));
        self.apply(&block, Some(password))
    }

    fn lock(&self, user: &str, state: &str) -> Result<Value, Failure> {
        let name = self.name(user)?;
        if !self.bare() {
            return run(
                self.call,
                &format!("ALTER USER {} ACCOUNT {state};", account(name, HOST)),
                None,
            );
        }
        let hosts = self.hosts_of(name)?;
        let mut block = self.on_live_hosts(name, &hosts);
        block.then(format!(
            "ALTER USER IF EXISTS {} ACCOUNT {state};",
            accounts(name, &hosts)
        ));
        self.apply(&block, None)
    }

    fn drop_user(&self, user: &str) -> Result<Value, Failure> {
        let name = self.name(user)?;
        let mut block = Block::default();
        if self.bare() {
            let hosts = self.hosts_held(name)?;
            if hosts.is_empty() {
                block
                    .refuse(
                        &format!(
                            "NOT {} AND NOT {}",
                            Journal::known(USER, name),
                            Journal::login_exists(name)
                        ),
                        MISSING,
                        &format!("the login {name} is not on the server"),
                    )
                    .refuse(
                        "TRUE",
                        NOT_OURS,
                        &self.not_ours(&format!("the login {name}")),
                    );
                return self.apply(&block, None);
            }
            block = self.on_hosts(name, &hosts);
            block
                .then(format!("DROP USER IF EXISTS {};", accounts(name, &hosts)))
                .then(self.journal.release(USER, name, Some(&hosts)));
        } else {
            let hosts = [HOST.to_owned()];
            block
                .then(format!("DROP USER IF EXISTS {};", account(name, HOST)))
                .then(self.journal.release(USER, name, Some(&hosts)));
        }
        self.apply(&block, None)
    }

    fn grant(&self, user: &str, database: &str) -> Result<Value, Failure> {
        let name = self.name(user)?;
        let db = self.name(database)?;
        let statement = format!(
            "GRANT ALL PRIVILEGES ON {}.* TO {};",
            identifier(&escaped(db)),
            account(name, HOST)
        );
        if !self.bare() {
            return run(self.call, &statement, None);
        }
        let mut block = self.on_pair(name, db);
        block
            .refuse(
                &self.journal.foreign_login(name),
                NOT_OURS,
                &format!("the login {name} shares its name with accounts or privileges the agent did not make"),
            )
            .then(statement);
        self.apply(&block, None)
    }

    fn revoke(&self, user: &str, database: &str) -> Result<Value, Failure> {
        let name = self.name(user)?;
        let db = self.name(database)?;
        let scope = escaped(db);
        if !self.bare() {
            let on = identifier(&scope);
            let login = account(name, HOST);
            return run(
                self.call,
                &format!(
                    "GRANT SELECT ON {on}.* TO {login};\nREVOKE ALL PRIVILEGES ON {on}.* FROM {login};"
                ),
                None,
            );
        }
        let mut block = Block::default();
        block
            .refuse(
                &self.journal.not_owned(DATABASE, db, ""),
                NOT_OURS,
                &self.not_ours(&format!("the database {db}")),
            )
            .refuse(
                &self.journal.login_not_owned(name),
                NOT_OURS,
                &self.not_ours(&format!("the login {name}")),
            )
            .then(self.journal.take_rights(&scope, Some(name)));
        self.apply(&block, None)
    }

    fn privileges(
        &self,
        user: &str,
        database: &str,
        privileges: Privileges,
        hosts: &[String],
    ) -> Result<Value, Failure> {
        let name = self.name(user)?;
        let db = self.name(database)?;
        let hosts = self.addresses(Some(hosts))?;
        let current = self.hosts_of(name)?;
        let mut block = self.on_hosts(name, &current);
        block
            .refuse(
                &self.journal.not_owned(DATABASE, db, ""),
                NOT_OURS,
                &self.not_ours(&format!("the database {db}")),
            )
            .refuse(
                &self.journal.foreign_login(name),
                NOT_OURS,
                &format!("the login {name} shares its name with accounts or privileges the agent did not make"),
            );
        let added = hosts
            .iter()
            .filter(|host| !current.contains(host))
            .cloned()
            .collect::<Vec<_>>();
        let removed = current
            .iter()
            .filter(|host| !hosts.contains(host))
            .cloned()
            .collect::<Vec<_>>();
        if !added.is_empty() {
            Journal::copy_credentials(&mut block, name, &current);
            for host in &added {
                block
                    .then(Journal::create_copy(name, host))
                    .then(self.journal.claim(USER, name, host));
            }
        }
        let scope = identifier(&escaped(db));
        let granted = privileges.granted();
        for host in &hosts {
            let login = account(name, host);
            block
                .then(format!("GRANT SELECT ON {scope}.* TO {login};"))
                .then(format!("REVOKE GRANT OPTION ON {scope}.* FROM {login};"))
                .then(format!("REVOKE ALL PRIVILEGES ON {scope}.* FROM {login};"));
            if !granted.is_empty() {
                block.then(format!(
                    "GRANT {} ON {scope}.* TO {login};",
                    granted.join(", ")
                ));
            }
        }
        if !removed.is_empty() {
            block
                .then(format!("DROP USER IF EXISTS {};", accounts(name, &removed)))
                .then(self.journal.release(USER, name, Some(&removed)));
        }
        if privileges.change {
            block.then(loader::reader(db, name, &hosts));
        }
        self.apply(&block, None)
    }

    fn databases(&self) -> Result<Value, Failure> {
        let output = self.read(&self.journal.databases_read())?;
        let mut databases = Vec::new();
        let mut unassigned = Vec::new();
        for row in rows(&output, 3)? {
            let name = unhex(&row[1])?;
            let bytes = row[2].parse::<u64>().map_err(|_| unreadable())?;
            match row[0].as_str() {
                "unassigned" => unassigned.push(json!({ "name": name, "bytes": bytes })),
                DATABASE => {
                    databases.push(json!({ "name": name, "bytes": bytes, "present": true }));
                }
                "missing" => {
                    databases.push(json!({ "name": name, "bytes": bytes, "present": false }));
                }
                _ => return Err(unreadable()),
            }
        }
        Ok(json!({ "databases": databases, "unassigned": unassigned }))
    }

    fn users(&self) -> Result<Value, Failure> {
        let output = self.read(&self.journal.users_read())?;
        let mut users: Vec<(String, Vec<Value>)> = Vec::new();
        for row in rows(&output, 3)? {
            let name = unhex(&row[0])?;
            let host = unhex(&row[1])?;
            let present = match row[2].as_str() {
                "1" => true,
                "0" => false,
                _ => return Err(unreadable()),
            };
            let entry = json!({ "host": host, "present": present });
            match users.last_mut() {
                Some((last, hosts)) if *last == name => hosts.push(entry),
                _ => users.push((name, vec![entry])),
            }
        }
        Ok(json!({
            "users": users
                .into_iter()
                .map(|(name, hosts)| json!({ "name": name, "hosts": hosts }))
                .collect::<Vec<_>>()
        }))
    }

    fn secrets(&self) -> Result<Value, Failure> {
        let host = (!self.bare()).then_some(HOST);
        let output = self
            .read(&self.journal.secrets_read(host))
            .map_err(|failure| without_rows(&failure))?;
        let mut users = Vec::new();
        let mut last = None;
        for row in rows(&output, 4)? {
            let name = unhex(&row[0])?;
            if self.name(&name).is_err() || last.as_ref() == Some(&name) {
                continue;
            }
            let plugin = unhex(&row[1])?;
            let secret = unhex(&row[2])?;
            let several = match row[3].as_str() {
                "0" => false,
                "1" => true,
                _ => return Err(unreadable()),
            };
            let method = Method::ALL
                .into_iter()
                .find(|method| !several && method.plugin() == plugin && method.takes(&secret));
            users.push(match method {
                Some(method) => {
                    json!({ "name": name, "method": method.plugin(), "secret": secret })
                }
                None => json!({ "name": name }),
            });
            last = Some(name);
        }
        Ok(json!({ "users": users }))
    }

    fn hosts_of(&self, name: &str) -> Result<Vec<String>, Failure> {
        let hosts = self.hosts_held(name)?;
        if hosts.is_empty() {
            return Err(Failure::policy(self.not_ours(&format!("the login {name}"))));
        }
        Ok(hosts)
    }

    fn hosts_held(&self, name: &str) -> Result<Vec<String>, Failure> {
        let output = self.read(&self.journal.hosts_read(name))?;
        let mut hosts = Vec::new();
        for row in rows(&output, 1)? {
            let host = unhex(&row[0])?;
            if !address::valid(&host) {
                return Err(Failure::new(
                    ERROR_EXEC_FAILED,
                    format!(
                        "the journal holds the address {host} of the login {name}, which the agent does not accept"
                    ),
                ));
            }
            hosts.push(host);
        }
        Ok(hosts)
    }

    fn on_hosts(&self, name: &str, hosts: &[String]) -> Block {
        let mut block = Block::default();
        block.refuse(
            &self.journal.hosts_changed(name, hosts),
            NOT_OURS,
            &format!("the addresses of the login {name} changed while the agent read them"),
        );
        block
    }

    fn on_live_hosts(&self, name: &str, hosts: &[String]) -> Block {
        let mut block = self.on_hosts(name, hosts);
        block.refuse(
            &Journal::login_absent(name, hosts),
            MISSING,
            &format!(
                "the login {name} has no account on the server at any address the journal holds"
            ),
        );
        block
    }

    fn on_pair(&self, name: &str, db: &str) -> Block {
        let mut block = Block::default();
        block
            .refuse(
                &self.journal.not_owned(DATABASE, db, ""),
                NOT_OURS,
                &self.not_ours(&format!("the database {db}")),
            )
            .refuse(
                &self.journal.not_owned(USER, name, HOST),
                NOT_OURS,
                &self.not_ours(&format!("the login {name}@{HOST}")),
            );
        block
    }

    fn apply(&self, block: &Block, secret: Option<&str>) -> Result<Value, Failure> {
        feed(self.call, &self.journal.script(Some(block), &[]), secret)?;
        Ok(json!({}))
    }

    fn read(&self, query: &str) -> Result<Output, Failure> {
        feed(
            self.call,
            &self.journal.script(None, &[query.to_owned()]),
            None,
        )
    }
}

fn accounts(name: &str, hosts: &[String]) -> String {
    hosts
        .iter()
        .map(|host| account(name, host))
        .collect::<Vec<_>>()
        .join(", ")
}

fn rows(output: &Output, width: usize) -> Result<Vec<Vec<String>>, Failure> {
    let text = process::stdout(output);
    let mut rows = Vec::new();
    let mut ended = false;
    for line in text.lines() {
        let mut fields = line.split('\t');
        match fields.next() {
            Some(ROW) if !ended => {
                let row = fields.map(str::to_owned).collect::<Vec<_>>();
                if row.len() != width {
                    return Err(unreadable());
                }
                rows.push(row);
            }
            Some(END) if fields.next().is_none() => ended = true,
            _ => {}
        }
    }
    if ended { Ok(rows) } else { Err(unreadable()) }
}

fn without_rows(failure: &Failure) -> Failure {
    let told = failure
        .detail
        .lines()
        .filter(|line| !line.contains(ROW))
        .collect::<Vec<_>>();
    Failure::new(&failure.key, told.join("\n"))
}

fn unreadable() -> Failure {
    Failure::new(
        ERROR_EXEC_FAILED,
        "the client answered in a form the agent does not read: the policy entry mariadb must print tab-separated rows, as --batch does",
    )
}

fn unhex(value: &str) -> Result<String, Failure> {
    if !value.len().is_multiple_of(2) {
        return Err(unreadable());
    }
    let bytes = (0..value.len())
        .step_by(2)
        .map(|at| {
            value
                .get(at..at + 2)
                .and_then(|pair| u8::from_str_radix(pair, 16).ok())
        })
        .collect::<Option<Vec<u8>>>()
        .ok_or_else(unreadable)?;
    String::from_utf8(bytes).map_err(|_| unreadable())
}

fn dumps_root(dump: &Dest) -> Result<(), Failure> {
    if dump.root == DUMPS_ROOT {
        Ok(())
    } else {
        Err(Failure::policy(format!(
            "a dump of a database lies in the root {DUMPS_ROOT}, not in {}",
            dump.root
        )))
    }
}

fn run(call: &Call<'_>, statement: &str, secret: Option<&str>) -> Result<Value, Failure> {
    feed(call, &format!("{SESSION}\n{statement}\n"), secret)?;
    Ok(json!({}))
}

fn feed(call: &Call<'_>, script: &str, secret: Option<&str>) -> Result<Output, Failure> {
    let (program, args) = client(call)?;
    process::feed(
        program,
        &args,
        script.as_bytes(),
        call.policy.timeout(CLIENT),
    )
    .map_err(|failure| redact(failure, secret))
}

fn dump(call: &Call<'_>, database: &str, dest: &Dest) -> Result<Value, Failure> {
    let (program, base) = entry(call, DUMP)?;
    let mut args = pinned(base, &[SKIP_COMMENTS, CHARSET]);
    args.push(database.to_owned());
    let bytes = super::exec::capture(call, dest, program, &args, true, call.policy.timeout(DUMP))?;
    Ok(json!({ "bytes": bytes }))
}

fn import(call: &Call<'_>, database: &str, source: &Dest) -> Result<Value, Failure> {
    dumps_root(source)?;
    let path = call.resolve(source)?;
    let mut file = OpenOptions::new()
        .read(true)
        .custom_flags(OFlag::O_NOFOLLOW.bits())
        .open(&path)
        .map_err(|error| Failure::io(path.display(), &error))?;
    seal::verify(&path, &mut file)?;
    let users = loader::import(call, database, file)?;
    Ok(if users.is_empty() {
        json!({})
    } else {
        json!({ USES_ANOTHER: users })
    })
}

fn client<'a>(call: &'a Call<'_>) -> Result<(&'a Path, Vec<String>), Failure> {
    let (program, base) = entry(call, CLIENT)?;
    Ok((program, pinned(base, &CLIENT_FLAGS)))
}

fn pinned(base: &[String], flags: &[&str]) -> Vec<String> {
    let mut args = base.to_vec();
    for flag in flags {
        if !args.iter().any(|arg| arg == flag) {
            args.push((*flag).to_owned());
        }
    }
    args
}

fn entry<'a>(call: &'a Call<'_>, name: &str) -> Result<(&'a Path, &'a [String]), Failure> {
    command(call.policy, name)
}

fn command<'p>(policy: &'p Policy, name: &str) -> Result<(&'p Path, &'p [String]), Failure> {
    let argv = policy
        .exec(name)
        .ok_or_else(|| Failure::policy(format!("{name} is not an entry of exec_allow")))?;
    let (program, rest) = argv
        .split_first()
        .ok_or_else(|| Failure::policy(format!("the entry {name} has no binary")))?;
    Ok((Path::new(program), rest))
}

fn name_of<'a>(value: &'a str, prefix: &str) -> Result<&'a str, Failure> {
    if valid_name(value, prefix) {
        Ok(value)
    } else {
        Err(Failure::policy(format!(
            "the name {value} is not a database or database user name under the prefix {prefix}"
        )))
    }
}

fn valid_name(value: &str, prefix: &str) -> bool {
    value.len() > prefix.len()
        && value.len() <= NAME_LIMIT
        && value.starts_with(prefix)
        && value
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
}

fn bare_name_of<'a>(call: &Call<'_>, value: &'a str) -> Result<&'a str, Failure> {
    if !valid_bare_name(value) {
        return Err(Failure::policy(format!(
            "the name {value} is not a database or database user name: 1 to {NAME_LIMIT} lowercase letters, digits, _ or -, not starting with -"
        )));
    }
    if let Some(reserved) = RESERVED
        .iter()
        .find(|reserved| reserved.eq_ignore_ascii_case(value))
    {
        return Err(Failure::policy(format!(
            "the name {value} is reserved: {reserved} belongs to the server or to the agent"
        )));
    }
    if let Some((other, prefix)) = call
        .policy
        .user_prefixes()
        .find(|(other, prefix)| *other != call.product_id && value.starts_with(prefix))
    {
        return Err(Failure::policy(format!(
            "the name {value} starts with {prefix}, the prefix of the product {other}"
        )));
    }
    Ok(value)
}

fn valid_bare_name(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= NAME_LIMIT
        && !value.starts_with('-')
        && value
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
}

fn escaped(name: &str) -> String {
    name.replace('_', "\\_")
}

fn password_of(value: &str) -> Result<String, Failure> {
    if value.is_empty() || value.len() > PASSWORD_LIMIT || value.chars().any(char::is_control) {
        return Err(Failure::args(format!(
            "a password is 1 to {PASSWORD_LIMIT} bytes without control characters"
        )));
    }
    Ok(literal(value))
}

fn identifier(value: &str) -> String {
    format!("`{}`", value.replace('`', "``"))
}

fn literal(value: &str) -> String {
    let mut quoted = String::with_capacity(value.len() + 2);
    quoted.push('\'');
    for c in value.chars() {
        match c {
            '\\' => quoted.push_str("\\\\"),
            '\'' => quoted.push_str("\\'"),
            '"' => quoted.push_str("\\\""),
            '\0' => quoted.push_str("\\0"),
            '\n' => quoted.push_str("\\n"),
            '\r' => quoted.push_str("\\r"),
            '\u{1a}' => quoted.push_str("\\Z"),
            other => quoted.push(other),
        }
    }
    quoted.push('\'');
    quoted
}

fn unechoed(detail: &str) -> impl Iterator<Item = &str> {
    let from = detail
        .lines()
        .position(|line| line == ECHO)
        .unwrap_or(usize::MAX);
    let to = detail
        .lines()
        .enumerate()
        .filter(|(at, line)| *at > from && line.starts_with(ERROR_LINE))
        .last()
        .map_or(usize::MAX, |(at, _)| at);
    detail
        .lines()
        .enumerate()
        .filter(move |(at, _)| *at < from || *at >= to)
        .map(|(_, line)| line)
}

fn redact(failure: Failure, secret: Option<&str>) -> Failure {
    let lines = unechoed(&failure.detail).map(|line| match secret {
        Some(_) => line.split_once(" near ").map_or(line, |(head, _)| head),
        None => line,
    });
    let mut detail = lines.collect::<Vec<_>>().join("\n");
    let masked = secret.filter(|secret| secret.chars().count() >= REDACTED_LENGTH);
    if let Some(secret) = masked {
        detail = detail
            .replace(&literal(secret), REDACTED)
            .replace(secret, REDACTED);
    }
    for (state, key) in [
        (NOT_OURS, ERROR_POLICY),
        (TAKEN, ERROR_EXISTS),
        (MISSING, ERROR_NOT_FOUND),
        (REFUSED, ERROR_EXEC_FAILED),
    ] {
        let marker = format!("({state}) at line ");
        if let Some(message) = detail
            .lines()
            .filter(|line| line.starts_with(ERROR_LINE))
            .find_map(|line| line.split_once(&marker))
            .and_then(|(_, rest)| rest.split_once(": "))
            .map(|(_, message)| message.to_owned())
        {
            return Failure::new(key, message);
        }
    }
    if secret.is_some() && masked.is_none() {
        return Failure::new(&failure.key, WITHHELD);
    }
    Failure::new(&failure.key, detail)
}

#[cfg(test)]
fn exec_held(call: &Call<'_>, statement: Statement) -> Result<Value, Failure> {
    let claim = claim(call, &Locks::default(), &statement)?;
    let mut held = super::locks::held(&claim, call.policy.timeout(CLIENT))?;
    exec(call, &mut held, statement)
}

#[cfg(test)]
mod fuzz;

#[cfg(test)]
mod live;

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::policy::Policy;
    use crate::protocol::ERROR_ARGS;
    use crate::stub::write_tool;

    fn exec(call: &Call<'_>, statement: Statement) -> Result<Value, Failure> {
        exec_held(call, statement)
    }

    #[test]
    fn names_carry_the_prefix_and_only_the_characters_that_need_no_quoting() {
        assert!(valid_name("hp_alice_wp", "hp_"));
        assert!(valid_name("hp_a-1_x", "hp_"));
        assert!(valid_name(&format!("hp_{}", "a".repeat(61)), "hp_"));
        assert!(!valid_name(&format!("hp_{}", "a".repeat(62)), "hp_"));
        assert!(!valid_name("hp_", "hp_"));
        assert!(!valid_name("mysql", "hp_"));
        assert!(!valid_name("hp_A", "hp_"));
        assert!(!valid_name("hp_a`b", "hp_"));
        assert!(!valid_name("hp_a'b", "hp_"));
        assert!(!valid_name("hp_a b", "hp_"));
        assert!(!valid_name("hp_a.b", "hp_"));
        assert!(!valid_name("hp_a;b", "hp_"));
    }

    #[test]
    fn identifiers_are_quoted_in_backticks_and_values_as_escaped_literals() {
        assert_eq!(identifier("hp_a"), "`hp_a`");
        assert_eq!(identifier("a`b"), "`a``b`");
        assert_eq!(literal("plain"), "'plain'");
        assert_eq!(
            literal("it's \"a\" \\ ;\n\r\0\u{1a}"),
            "'it\\'s \\\"a\\\" \\\\ ;\\n\\r\\0\\Z'"
        );
        assert_eq!(account("hp_alice_app", HOST), "'hp_alice_app'@'localhost'");
        assert_eq!(
            account("alice", "10.0.0.0/255.255.255.0"),
            "'alice'@'10.0.0.0/255.255.255.0'"
        );
        assert_eq!(identifier(&escaped("hp_a_b_c")), "`hp\\_a\\_b\\_c`");
    }

    #[test]
    fn the_client_reads_every_statement_as_utf8mb4_and_a_dump_carries_no_comment() {
        let policy = |args: &[&str]| args.iter().map(|arg| (*arg).to_owned()).collect::<Vec<_>>();
        assert_eq!(
            pinned(&policy(&["--batch"]), &CLIENT_FLAGS),
            [
                "--batch",
                "--sandbox",
                "--binary-mode",
                "--skip-force",
                CHARSET
            ]
        );
        assert_eq!(
            pinned(
                &policy(&[
                    "--default-character-set=gbk",
                    "--binary-mode=0",
                    "--sandbox",
                    "--force"
                ]),
                &CLIENT_FLAGS
            ),
            [
                "--default-character-set=gbk",
                "--binary-mode=0",
                "--sandbox",
                "--force",
                "--binary-mode",
                "--skip-force",
                CHARSET
            ]
        );
        assert_eq!(
            pinned(
                &policy(&["--single-transaction", CHARSET]),
                &[SKIP_COMMENTS, CHARSET]
            ),
            ["--single-transaction", CHARSET, SKIP_COMMENTS]
        );
    }

    #[test]
    fn a_password_has_no_control_characters_and_a_bounded_length() {
        assert_eq!(password_of("s3cr'et").unwrap(), "'s3cr\\'et'");
        assert!(password_of("").is_err());
        assert!(password_of("line\nbreak").is_err());
        assert!(password_of(&"a".repeat(PASSWORD_LIMIT + 1)).is_err());
    }

    #[test]
    fn a_failure_of_a_statement_with_a_password_never_carries_it() {
        let failure = Failure::new(
            "host.error.exec_failed",
            "ERROR 1064 (42000) at line 2: You have an error near 'IDENTIFIED BY 'it\\'s'' at line 1\nit's again",
        );
        let redacted = redact(failure, Some("it's"));
        assert_eq!(
            redacted.detail,
            "ERROR 1064 (42000) at line 2: You have an error\n*** again"
        );
        let kept = redact(Failure::new("host.error.exec_failed", "near 'x'"), None);
        assert_eq!(kept.detail, "near 'x'");
        let short = redact(
            Failure::new(
                "host.error.exec_failed",
                "ERROR 1396 (HY000) at line 3: Operation ALTER USER failed for 'abc'@'localhost'",
            ),
            Some("abc"),
        );
        assert_eq!(
            (short.key.as_str(), short.detail.as_str()),
            ("host.error.exec_failed", WITHHELD)
        );
        let ours = redact(
            Failure::new(
                ERROR_EXEC_FAILED,
                "ERROR 1644 (KA001) at line 9: the login a is not one the agent made",
            ),
            Some("a"),
        );
        assert_eq!(
            (ours.key.as_str(), ours.detail.as_str()),
            (ERROR_POLICY, "the login a is not one the agent made")
        );
    }

    pub(super) const BARE: &str = "policy:\n  uid_range: { from: 100000, to: 100009 }\n  products:\n    panel: { user_prefix: hp_, names: bare }\n    demo: { user_prefix: kd_ }\n";

    pub(super) fn policy(text: &str) -> Policy {
        Policy::parse(text).unwrap()
    }

    pub(super) fn with_call<T>(
        policy: &Policy,
        product: &str,
        body: impl FnOnce(&Call<'_>) -> T,
    ) -> T {
        let compiled = BTreeMap::new();
        let call = Call {
            policy,
            admitted: 0,
            templates: Path::new("/nonexistent"),
            compiled: &compiled,
            product: policy.product(product).unwrap(),
            naming: policy.naming(product).unwrap(),
            product_id: product,
            jobs: &crate::ops::jobs::Table::default(),
            accounts_seen: Default::default(),
        };
        body(&call)
    }

    struct Client {
        dir: tempfile::TempDir,
    }

    impl Client {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path().display().to_string();
            write_tool(
                &dir.path().join("mariadb"),
                &format!(
                    "#!/bin/sh\ninput=$(cat)\nprintf '=== %s\\n%s\\n' \"$*\" \"$input\" >> {root}/calls\nif [ -e {root}/fail ]; then cat {root}/fail >&2; rm -f {root}/fail; exit 1; fi\nif [ -e {root}/answer ]; then cat {root}/answer; fi\n"
                ),
            );
            Self { dir }
        }

        fn policy(&self, products: &str) -> Policy {
            policy(&format!(
                "policy:\n  uid_range: {{ from: 100000, to: 100009 }}\n  exec_allow: [{{ mariadb: [{}, --batch] }}]\n  products:\n{products}",
                self.dir.path().join("mariadb").display()
            ))
        }

        fn answer(&self, rows: &[&str]) {
            let mut text = String::from("k\th\n");
            for row in rows {
                text.push_str(&format!("{}\t{row}\n", journal::ROW));
            }
            text.push_str(&format!("{}\n", journal::END));
            std::fs::write(self.dir.path().join("answer"), text).unwrap();
        }

        fn fail(&self, text: &str) {
            std::fs::write(self.dir.path().join("fail"), text).unwrap();
        }

        fn calls(&self) -> Vec<String> {
            std::fs::read_to_string(self.dir.path().join("calls"))
                .unwrap_or_default()
                .split("=== ")
                .skip(1)
                .map(str::to_owned)
                .collect()
        }
    }

    const PANEL_BARE: &str =
        "    panel: { user_prefix: hp_, names: bare }\n    demo: { user_prefix: kd_ }\n";
    const PANEL_STRICT: &str = "    panel: { user_prefix: hp_ }\n";

    fn statement(value: Value) -> Statement {
        serde_json::from_value(value).unwrap()
    }

    fn hex(text: &str) -> String {
        text.bytes().map(|b| format!("{b:02X}")).collect()
    }

    const NATIVE: &str = "*6BB4837EB74329105EE4568DDA7DC67ED2CA2AD9";
    const ED25519: &str = "ZIgUREUg5PVgQ6LskhXmO+eZLS0nC8be6HPjYWR4YJY";

    fn block_of(call: &str) -> &str {
        let start = call.rfind("BEGIN NOT ATOMIC").unwrap();
        &call[start..call[start..].find("END//").map(|end| start + end).unwrap()]
    }

    #[test]
    fn a_bare_name_takes_the_characters_that_need_no_quoting_and_no_name_of_the_server() {
        let policy = policy(BARE);
        with_call(&policy, "panel", |call| {
            for name in [
                "shop",
                "a",
                "1st",
                "_x",
                "hp_old_wp",
                "my-site_2",
                &"a".repeat(64),
            ] {
                assert!(bare_name_of(call, name).is_ok(), "{name}");
            }
            for name in [
                "",
                "-x",
                "--force",
                "Shop",
                "a.b",
                "a b",
                "a`b",
                "a'b",
                &"a".repeat(65),
                "mysql",
                "information_schema",
                "performance_schema",
                "sys",
                "keel_agent",
                "root",
                "debian-sys-maint",
                "public",
                "keel.definer.shop",
                "kd_site",
            ] {
                assert!(bare_name_of(call, name).is_err(), "{name}");
            }
        });
    }

    #[test]
    fn the_three_flags_grant_their_own_privileges_and_together_their_union() {
        let all = [READ.as_slice(), &WRITE, &CHANGE].concat();
        for bits in 0..8u8 {
            let privileges = Privileges {
                read: bits & 1 != 0,
                write: bits & 2 != 0,
                change: bits & 4 != 0,
            };
            let expected = all
                .iter()
                .copied()
                .filter(|p| {
                    (privileges.read && READ.contains(p))
                        || (privileges.write && WRITE.contains(p))
                        || (privileges.change && CHANGE.contains(p))
                })
                .collect::<Vec<_>>();
            assert_eq!(privileges.granted(), expected, "{privileges:?}");
        }
        assert!(
            Privileges {
                read: false,
                write: false,
                change: false
            }
            .granted()
            .is_empty()
        );
        assert!(!all.contains(&"GRANT OPTION") && !all.contains(&"ALL PRIVILEGES"));
    }

    #[test]
    fn our_refusals_inside_the_server_answer_policy_and_exists_without_the_echoed_script() {
        let echoed = "--------------\nBEGIN NOT ATOMIC\nALTER USER 'a'@'localhost' IDENTIFIED BY 'it\\'s';\nEND\n--------------\n\nERROR 1644 (KA001) at line 9: the login a is not one the agent made for the product panel";
        let refused = redact(Failure::new(ERROR_EXEC_FAILED, echoed), Some("it's"));
        assert_eq!(refused.key, ERROR_POLICY);
        assert_eq!(
            refused.detail,
            "the login a is not one the agent made for the product panel"
        );
        let taken = redact(
            Failure::new(
                ERROR_EXEC_FAILED,
                "ERROR 1644 (KA002) at line 7: the database shop exists",
            ),
            None,
        );
        assert_eq!(
            (taken.key.as_str(), taken.detail.as_str()),
            (ERROR_EXISTS, "the database shop exists")
        );
        let missing = redact(
            Failure::new(
                ERROR_EXEC_FAILED,
                "ERROR 1644 (KA003) at line 7: the login a has no account",
            ),
            None,
        );
        assert_eq!(
            (missing.key.as_str(), missing.detail.as_str()),
            (ERROR_NOT_FOUND, "the login a has no account")
        );
        let other = redact(
            Failure::new(
                ERROR_EXEC_FAILED,
                "--------------\nCREATE USER 'a'@'localhost' IDENTIFIED BY 'it\\'s'\n--------------\nERROR 1396 (HY000) at line 3: Operation CREATE USER failed",
            ),
            Some("it's"),
        );
        assert_eq!(other.key, ERROR_EXEC_FAILED);
        assert_eq!(
            other.detail,
            "ERROR 1396 (HY000) at line 3: Operation CREATE USER failed"
        );
    }

    #[test]
    fn a_login_that_may_change_a_restored_database_sees_the_text_of_its_routines() {
        let client = Client::new();
        let policy = client.policy(PANEL_BARE);
        with_call(&policy, "panel", |call| {
            client.answer(&[&hex("localhost")]);
            for change in [true, false] {
                exec(call, statement(json!({ "statement": "privileges.set", "user": "alice", "database": "my_shop", "read": true, "write": true, "change": change, "hosts": ["localhost", "%"] }))).unwrap();
            }
            let calls = client.calls();
            let opens = "AND EXISTS (SELECT 1 FROM `mysql`.`global_priv` WHERE `User` = 'keel.definer.my_shop' AND `Host` = 'localhost') THEN\nFOR r IN (SELECT x.`User` AS `u`, x.`Host` AS `h` FROM `mysql`.`db` x JOIN `mysql`.`global_priv` g ON g.`User` = x.`User` AND g.`Host` = x.`Host` WHERE x.`Db` = 'my\\\\_shop' AND x.`Alter_routine_priv` = 'Y' AND x.`Host` <> '' AND x.`User` = 'alice' AND x.`Host` IN ('localhost', '%')) DO\nEXECUTE IMMEDIATE CONCAT('GRANT SHOW CREATE ROUTINE ON `my\\\\_shop`.* TO ', QUOTE(r.`u`), '@', QUOTE(r.`h`));\nEND FOR;\nEND IF;\n";
            assert!(block_of(&calls[1]).ends_with(opens), "{}", calls[1]);
            assert!(!calls[3].contains("SHOW CREATE ROUTINE"), "{}", calls[3]);
        });
    }

    #[test]
    fn the_statement_the_client_echoes_is_left_out_and_the_whole_error_stays() {
        let line = ECHO;
        for (printed, told) in [
            (
                format!(
                    "{line}\nCREATE PROCEDURE p()\n{line}\nSELECT 1\n{line}\n\nERROR 1044 (42000) at line 3: denied"
                ),
                "ERROR 1044 (42000) at line 3: denied".to_owned(),
            ),
            (
                format!(
                    "{line}\nINSERT INTO t VALUES (1)\n{line}\n\nERROR 1062 (23000) at line 3: Duplicate entry 'a\n{line}\nb' for key 'k'"
                ),
                format!("ERROR 1062 (23000) at line 3: Duplicate entry 'a\n{line}\nb' for key 'k'"),
            ),
            (
                format!("a warning\n{line}\nSELECT 'a row'\n{line}\n"),
                "a warning".to_owned(),
            ),
            (
                "ERROR 2002 (HY000): no server".to_owned(),
                "ERROR 2002 (HY000): no server".to_owned(),
            ),
        ] {
            let left = unechoed(&printed).collect::<Vec<_>>().join("\n");
            assert_eq!(left, told, "{printed}");
        }
    }

    #[test]
    fn a_strict_section_sends_the_statements_it_sent_before_and_journals_creates_and_drops() {
        let client = Client::new();
        let policy = client.policy(PANEL_STRICT);
        with_call(&policy, "panel", |call| {
            for args in [
                json!({ "statement": "user.password", "user": "hp_a_app", "password": "pw" }),
                json!({ "statement": "user.lock", "user": "hp_a_app" }),
                json!({ "statement": "user.unlock", "user": "hp_a_app" }),
                json!({ "statement": "grant", "user": "hp_a_app", "database": "hp_a_wp" }),
                json!({ "statement": "revoke", "user": "hp_a_app", "database": "hp_a_wp" }),
            ] {
                exec(call, statement(args)).unwrap();
            }
            let calls = client.calls();
            let old = [
                "ALTER USER 'hp_a_app'@'localhost' IDENTIFIED BY 'pw';",
                "ALTER USER 'hp_a_app'@'localhost' ACCOUNT LOCK;",
                "ALTER USER 'hp_a_app'@'localhost' ACCOUNT UNLOCK;",
                "GRANT ALL PRIVILEGES ON `hp\\_a\\_wp`.* TO 'hp_a_app'@'localhost';",
                "GRANT SELECT ON `hp\\_a\\_wp`.* TO 'hp_a_app'@'localhost';\nREVOKE ALL PRIVILEGES ON `hp\\_a\\_wp`.* FROM 'hp_a_app'@'localhost';",
            ];
            assert_eq!(calls.len(), old.len());
            for (call, statement) in calls.iter().zip(old) {
                assert_eq!(
                    call,
                    &format!(
                        "--batch --sandbox --binary-mode --skip-force --default-character-set=utf8mb4\n{SESSION}\n{statement}\n"
                    )
                );
            }
            for (args, line, journal) in [
                (
                    json!({ "statement": "database.create", "database": "hp_a_wp" }),
                    "CREATE DATABASE `hp_a_wp` CHARACTER SET utf8mb4 COLLATE utf8mb4_unicode_ci;",
                    "REPLACE INTO `keel_agent`.`owned` (`kind`, `name`, `host`, `product`) VALUES ('database', 'hp_a_wp', '', 'panel');",
                ),
                (
                    json!({ "statement": "user.create", "user": "hp_a_app", "password": "pw" }),
                    "CREATE USER 'hp_a_app'@'localhost' IDENTIFIED BY 'pw';",
                    "REPLACE INTO `keel_agent`.`owned` (`kind`, `name`, `host`, `product`) VALUES ('user', 'hp_a_app', 'localhost', 'panel');",
                ),
                (
                    json!({ "statement": "user.restore", "user": "hp_a_app", "method": "mysql_native_password", "secret": NATIVE }),
                    "CREATE USER 'hp_a_app'@'localhost' IDENTIFIED VIA mysql_native_password USING '*6BB4837EB74329105EE4568DDA7DC67ED2CA2AD9';",
                    "REPLACE INTO `keel_agent`.`owned` (`kind`, `name`, `host`, `product`) VALUES ('user', 'hp_a_app', 'localhost', 'panel');",
                ),
                (
                    json!({ "statement": "user.drop", "user": "hp_a_app" }),
                    "DROP USER IF EXISTS 'hp_a_app'@'localhost';",
                    "DELETE FROM `keel_agent`.`owned` WHERE `kind` = 'user' AND `name` = 'hp_a_app' AND `host` IN ('localhost');",
                ),
                (
                    json!({ "statement": "database.drop", "database": "hp_a_wp" }),
                    "FOR r IN (SELECT o.`name` AS `u`, o.`host` AS `h` FROM `keel_agent`.`owned` o WHERE o.`kind` = 'user' AND o.`product` = 'panel') DO\nIF EXISTS (SELECT 1 FROM `mysql`.`db` x WHERE x.`User` = r.`u` AND x.`Host` = r.`h` AND x.`Db` = 'hp\\\\_a\\\\_wp') THEN\nEXECUTE IMMEDIATE CONCAT('GRANT SELECT ON `hp\\\\_a\\\\_wp`.* TO ', QUOTE(r.`u`), '@', QUOTE(r.`h`));\nEXECUTE IMMEDIATE CONCAT('REVOKE GRANT OPTION ON `hp\\\\_a\\\\_wp`.* FROM ', QUOTE(r.`u`), '@', QUOTE(r.`h`));\nEXECUTE IMMEDIATE CONCAT('REVOKE ALL PRIVILEGES ON `hp\\\\_a\\\\_wp`.* FROM ', QUOTE(r.`u`), '@', QUOTE(r.`h`));\nEND IF;\nEND FOR;\nDROP DATABASE IF EXISTS `hp_a_wp`;\nDROP USER IF EXISTS 'keel.definer.hp_a_wp'@'localhost';",
                    "DELETE FROM `keel_agent`.`owned` WHERE `kind` = 'database' AND `name` = 'hp_a_wp';",
                ),
            ] {
                exec(call, statement(args)).unwrap();
                let calls = client.calls();
                let sent = calls.last().unwrap();
                assert!(sent.contains("INSERT INTO `keel_agent`.`seeded` (`product`, `prefix`) VALUES ('panel', 'hp_');"), "{sent}");
                assert!(sent.contains("LIKE 'hp\\\\__%'"), "{sent}");
                assert!(
                    sent.contains(
                        "AND (CAST(JSON_VALUE(`Priv`, '$.access') AS UNSIGNED) | 1024) = 1024;"
                    ),
                    "{sent}"
                );
                assert_eq!(
                    block_of(sent),
                    format!("BEGIN NOT ATOMIC\n{line}\n{journal}\n")
                );
            }
            let before = client.calls().len();
            for args in [
                json!({ "statement": "user.create", "user": "hp_a_app", "password": "pw", "hosts": ["%"] }),
                json!({ "statement": "user.create", "user": "hp_a_app", "password": "pw", "hosts": ["localhost", "10.0.0.7"] }),
                json!({ "statement": "user.restore", "user": "hp_a_app", "method": "ed25519", "secret": ED25519, "hosts": ["%"] }),
                json!({ "statement": "user.restore", "user": "a_app", "method": "ed25519", "secret": ED25519 }),
                json!({ "statement": "privileges.set", "user": "hp_a_app", "database": "hp_a_wp", "read": true, "write": false, "change": false, "hosts": ["%"] }),
                json!({ "statement": "database.create", "database": "shop" }),
            ] {
                let refused = exec(call, statement(args.clone())).unwrap_err();
                assert_eq!(refused.key, ERROR_POLICY, "{args}");
            }
            assert_eq!(client.calls().len(), before);
        });
    }

    #[test]
    fn a_bare_name_the_rules_refuse_reaches_no_client() {
        let client = Client::new();
        let policy = client.policy(PANEL_BARE);
        with_call(&policy, "panel", |call| {
            for (args, key) in [
                (
                    json!({ "statement": "database.create", "database": "mysql" }),
                    ERROR_POLICY,
                ),
                (
                    json!({ "statement": "database.create", "database": "KEEL_AGENT" }),
                    ERROR_POLICY,
                ),
                (
                    json!({ "statement": "database.drop", "database": "-x" }),
                    ERROR_POLICY,
                ),
                (
                    json!({ "statement": "user.create", "user": "public", "password": "pw" }),
                    ERROR_POLICY,
                ),
                (
                    json!({ "statement": "user.create", "user": "keel.definer.shop", "password": "pw" }),
                    ERROR_POLICY,
                ),
                (
                    json!({ "statement": "user.unlock", "user": "keel.definer.shop" }),
                    ERROR_POLICY,
                ),
                (
                    json!({ "statement": "user.create", "user": "kd_x", "password": "pw" }),
                    ERROR_POLICY,
                ),
                (
                    json!({ "statement": "user.create", "user": "alice", "password": "pw", "hosts": ["10.0.0.%"] }),
                    ERROR_ARGS,
                ),
                (
                    json!({ "statement": "user.create", "user": "alice", "password": "pw", "hosts": [] }),
                    ERROR_ARGS,
                ),
                (
                    json!({ "statement": "privileges.set", "user": "alice", "database": "shop", "read": true, "write": false, "change": false, "hosts": ["localhost", "localhost"] }),
                    ERROR_ARGS,
                ),
                (
                    json!({ "statement": "dump", "database": "root", "dest": { "root": "dumps", "name": "x.sql" } }),
                    ERROR_POLICY,
                ),
                (
                    json!({ "statement": "import", "database": "shop", "source": { "root": "notes", "name": "x.sql" } }),
                    ERROR_POLICY,
                ),
            ] {
                let refused = exec(call, statement(args.clone())).unwrap_err();
                assert_eq!(refused.key, key, "{args}");
            }
            assert!(client.calls().is_empty(), "{:?}", client.calls());
        });
    }

    #[test]
    fn a_bare_statement_checks_the_journal_in_the_same_block_before_it_acts() {
        let client = Client::new();
        let policy = client.policy(PANEL_BARE);
        with_call(&policy, "panel", |call| {
            exec(
                call,
                statement(json!({ "statement": "database.drop", "database": "shop" })),
            )
            .unwrap();
            exec(
                call,
                statement(json!({ "statement": "grant", "user": "alice", "database": "shop" })),
            )
            .unwrap();
            exec(
                call,
                statement(json!({ "statement": "database.create", "database": "shop" })),
            )
            .unwrap();
            exec(call, statement(json!({ "statement": "user.create", "user": "alice", "password": "pw", "hosts": ["localhost", "%"] }))).unwrap();
            exec(
                call,
                statement(json!({ "statement": "revoke", "user": "alice", "database": "shop" })),
            )
            .unwrap();
            let calls = client.calls();
            assert_eq!(calls.len(), 5);
            let drop = block_of(&calls[0]);
            let check = drop.find("IF NOT EXISTS (SELECT 1 FROM `keel_agent`.`owned` WHERE `kind` = 'database' AND `name` = 'shop' AND `host` = '' AND `product` = 'panel') THEN SIGNAL SQLSTATE 'KA001'").unwrap();
            assert!(check < drop.find("DROP DATABASE IF EXISTS `shop`;").unwrap());
            let absent = drop.find("IF NOT EXISTS (SELECT 1 FROM `keel_agent`.`owned` WHERE `kind` = 'database' AND `name` = 'shop') AND NOT EXISTS (SELECT 1 FROM `information_schema`.`SCHEMATA` WHERE BINARY `SCHEMA_NAME` = BINARY 'shop') THEN SIGNAL SQLSTATE 'KA003'").unwrap();
            assert!(absent < check);
            assert!(drop.contains("DROP USER IF EXISTS 'keel.definer.shop'@'localhost';"));
            assert!(drop.contains("REVOKE ALL PRIVILEGES ON `shop`.* FROM "));
            let grant = block_of(&calls[1]);
            let action = grant
                .find("GRANT ALL PRIVILEGES ON `shop`.* TO 'alice'@'localhost';")
                .unwrap();
            for check in [
                "`kind` = 'database' AND `name` = 'shop'",
                "`kind` = 'user' AND `name` = 'alice' AND `host` = 'localhost'",
                "FROM `mysql`.`global_priv` x WHERE x.`User` = 'alice' AND NOT EXISTS",
            ] {
                assert!(grant.find(check).unwrap() < action, "{check}");
            }
            let create = block_of(&calls[2]);
            assert!(
                create.find("SIGNAL SQLSTATE 'KA002'").unwrap()
                    < create.find("CREATE DATABASE `shop`").unwrap()
            );
            assert!(create.contains("WHERE 'shop' LIKE x.`Db`"));
            assert!(!create.contains("IF NOT EXISTS `shop`"));
            let user = block_of(&calls[3]);
            assert!(user.contains("CREATE USER 'alice'@'localhost' IDENTIFIED BY 'pw', 'alice'@'%' IDENTIFIED BY 'pw';"));
            assert!(user.contains("VALUES ('user', 'alice', '%', 'panel');"));
            assert!(
                user.find("SIGNAL SQLSTATE 'KA002'").unwrap() < user.find("CREATE USER").unwrap()
            );
            let revoke = block_of(&calls[4]);
            let action = revoke
                .find("FROM `keel_agent`.`owned` o WHERE o.`kind` = 'user' AND o.`product` = 'panel' AND o.`name` = 'alice') DO")
                .unwrap();
            for check in [
                "`kind` = 'database' AND `name` = 'shop' AND `host` = '' AND `product` = 'panel') THEN SIGNAL SQLSTATE 'KA001'",
                "`kind` = 'user' AND `name` = 'alice' AND `product` = 'panel') THEN SIGNAL SQLSTATE 'KA001'",
            ] {
                assert!(revoke.find(check).unwrap() < action, "{check}");
            }
            assert!(revoke.contains("REVOKE ALL PRIVILEGES ON `shop`.* FROM "));
            assert!(!revoke.contains("localhost"));
        });
    }

    #[test]
    fn a_login_statement_reads_its_addresses_and_acts_only_if_the_journal_still_holds_them() {
        let client = Client::new();
        let policy = client.policy(PANEL_BARE);
        with_call(&policy, "panel", |call| {
            client.answer(&[&hex("10.0.0.7"), &hex("localhost")]);
            exec(
                call,
                statement(
                    json!({ "statement": "user.password", "user": "alice", "password": "it's" }),
                ),
            )
            .unwrap();
            exec(call, statement(json!({ "statement": "privileges.set", "user": "alice", "database": "shop", "read": true, "write": true, "change": false, "hosts": ["localhost", "%"] }))).unwrap();
            let calls = client.calls();
            assert_eq!(calls.len(), 4);
            assert!(calls[0].contains("SELECT 'keel-row' AS `k`, HEX(`host`) AS `h` FROM `keel_agent`.`owned` WHERE `kind` = 'user' AND `name` = 'alice' AND `product` = 'panel'"));
            let password = block_of(&calls[1]);
            let action = password.find("ALTER USER IF EXISTS 'alice'@'10.0.0.7' IDENTIFIED BY 'it\\'s', 'alice'@'localhost' IDENTIFIED BY 'it\\'s';").unwrap();
            assert!(password.find("<> 2 OR").unwrap() < action);
            assert!(password.find("NOT EXISTS (SELECT 1 FROM `mysql`.`global_priv` WHERE `User` = 'alice' AND `Host` IN ('10.0.0.7', 'localhost')) THEN SIGNAL SQLSTATE 'KA003'").unwrap() < action);
            let set = block_of(&calls[3]);
            let first = [
                "`host` IN ('10.0.0.7', 'localhost')",
                "`kind` = 'database' AND `name` = 'shop'",
                "x.`User` = 'alice' AND NOT EXISTS",
            ]
            .iter()
            .map(|check| set.find(check).unwrap())
            .max()
            .unwrap();
            let copy = set
                .find("EXECUTE IMMEDIATE CONCAT('CREATE USER ', QUOTE('alice'), '@', QUOTE('%')")
                .unwrap();
            assert!(first < copy);
            for (check, setting) in [
                (
                    "IFNULL(JSON_VALUE(v_priv, '$.ssl_type'), 0) = 1",
                    "REQUIRE SSL",
                ),
                (
                    "IFNULL(JSON_VALUE(v_priv, '$.x509_subject'), '') <> ''",
                    "REQUIRE SUBJECT",
                ),
                (
                    "IFNULL(JSON_VALUE(v_priv, '$.max_statement_time'), 0) <> 0",
                    "MAX_STATEMENT_TIME",
                ),
            ] {
                let refusal = format!(
                    "IF {check} THEN SIGNAL SQLSTATE 'KA001' SET MESSAGE_TEXT = 'the login alice has {setting}, which the agent does not copy to a new address'; END IF;"
                );
                assert!(set.find(&refusal).unwrap() < copy, "{refusal}");
            }
            assert!(!set.contains("QUOTE('localhost'), ' IDENTIFIED VIA"));
            assert!(set.contains("REVOKE GRANT OPTION ON `shop`.* FROM 'alice'@'%';"));
            assert!(set.contains("GRANT SELECT, SHOW VIEW, INSERT, UPDATE, DELETE, LOCK TABLES, CREATE TEMPORARY TABLES, EXECUTE ON `shop`.* TO 'alice'@'localhost';"));
            assert!(set.contains("DROP USER IF EXISTS 'alice'@'10.0.0.7';"));
            assert!(set.contains("AND `host` IN ('10.0.0.7');"));
            assert!(set.find("DROP USER").unwrap() > set.rfind("GRANT SELECT, SHOW VIEW").unwrap());
            client.answer(&[]);
            let refused = exec(
                call,
                statement(json!({ "statement": "user.lock", "user": "bob" })),
            )
            .unwrap_err();
            assert_eq!(refused.key, ERROR_POLICY);
            assert_eq!(client.calls().len(), 5);
            exec(
                call,
                statement(json!({ "statement": "user.drop", "user": "bob" })),
            )
            .unwrap();
            let calls = client.calls();
            assert_eq!(calls.len(), 7);
            let drop = block_of(&calls[6]);
            let absent = drop.find("WHERE `kind` = 'user' AND `name` = 'bob') AND NOT EXISTS (SELECT 1 FROM `mysql`.`global_priv` WHERE `User` = 'bob') THEN SIGNAL SQLSTATE 'KA003'").unwrap();
            assert!(absent < drop.find("IF TRUE THEN SIGNAL SQLSTATE 'KA001'").unwrap());
            assert!(!drop.contains("DROP USER"));
            std::fs::remove_file(client.dir.path().join("answer")).unwrap();
            let unread = exec(
                call,
                statement(json!({ "statement": "user.lock", "user": "bob" })),
            )
            .unwrap_err();
            assert_eq!(unread.key, ERROR_EXEC_FAILED);
        });
    }

    #[test]
    fn a_password_never_leaves_in_a_failure_of_a_bare_statement() {
        let client = Client::new();
        let policy = client.policy(PANEL_BARE);
        with_call(&policy, "panel", |call| {
            client.fail("--------------\nCREATE USER 'alice'@'localhost' IDENTIFIED BY 'se\\'cret'\n--------------\nERROR 1396 (HY000) at line 9: Operation CREATE USER failed for 'alice'@'localhost' near 'se\\'cret'");
            let failed = exec(
                call,
                statement(
                    json!({ "statement": "user.create", "user": "alice", "password": "se'cret" }),
                ),
            )
            .unwrap_err();
            assert_eq!(failed.key, ERROR_EXEC_FAILED);
            assert!(!failed.detail.contains("cret"), "{}", failed.detail);
            let sent = client.calls().concat();
            assert!(!sent.lines().next().unwrap().contains("cret"));
        });
    }

    #[test]
    fn the_lists_read_hex_rows_and_end_on_the_marker() {
        let client = Client::new();
        let policy = client.policy(PANEL_BARE);
        with_call(&policy, "panel", |call| {
            client.answer(&[
                &format!("database\t{}\t2048", hex("shop")),
                &format!("missing\t{}\t0", hex("gone")),
                &format!("unassigned\t{}\t10", hex("Legacy DB")),
            ]);
            let listed = exec(call, statement(json!({ "statement": "database.list" }))).unwrap();
            assert_eq!(
                listed,
                json!({
                    "databases": [
                        { "name": "shop", "bytes": 2048, "present": true },
                        { "name": "gone", "bytes": 0, "present": false }
                    ],
                    "unassigned": [{ "name": "Legacy DB", "bytes": 10 }]
                })
            );
            let sent = client.calls().concat();
            assert!(sent.contains("LOWER(s.`SCHEMA_NAME`) NOT IN ('mysql', 'information_schema', 'performance_schema', 'sys', 'keel_agent', 'root', 'mariadb.sys', 'debian-sys-maint', 'public')"));
            client.answer(&[
                &format!("{}\t{}\t1", hex("alice"), hex("%")),
                &format!("{}\t{}\t0", hex("alice"), hex("localhost")),
                &format!("{}\t{}\t1", hex("bob"), hex("localhost")),
            ]);
            let listed = exec(call, statement(json!({ "statement": "user.list" }))).unwrap();
            assert_eq!(
                listed,
                json!({ "users": [
                    { "name": "alice", "hosts": [{ "host": "%", "present": true }, { "host": "localhost", "present": false }] },
                    { "name": "bob", "hosts": [{ "host": "localhost", "present": true }] }
                ] })
            );
            client.answer(&[&format!("{}\tzz\t1", hex("alice"))]);
            assert!(exec(call, statement(json!({ "statement": "user.list" }))).is_err());
            client.answer(&[&format!("{}\t1", hex("alice"))]);
            assert!(exec(call, statement(json!({ "statement": "user.list" }))).is_err());
        });
    }

    #[test]
    fn a_login_with_its_former_password_is_made_where_a_new_one_would_be_and_never_over_another() {
        let client = Client::new();
        let policy = client.policy(PANEL_BARE);
        with_call(&policy, "panel", |call| {
            for args in [
                json!({ "statement": "user.create", "user": "alice", "password": "pw", "hosts": ["localhost", "%"] }),
                json!({ "statement": "user.restore", "user": "alice", "method": "ed25519", "secret": ED25519, "hosts": ["localhost", "%"] }),
            ] {
                exec(call, statement(args)).unwrap();
            }
            let calls = client.calls();
            let former = format!("IDENTIFIED VIA ed25519 USING '{ED25519}'");
            assert_eq!(
                block_of(&calls[0]).replace("IDENTIFIED BY 'pw'", &former),
                block_of(&calls[1])
            );
            for (args, key) in [
                (
                    json!({ "statement": "user.restore", "user": "kd_x", "method": "ed25519", "secret": ED25519 }),
                    ERROR_POLICY,
                ),
                (
                    json!({ "statement": "user.restore", "user": "keel.definer.shop", "method": "ed25519", "secret": ED25519 }),
                    ERROR_POLICY,
                ),
                (
                    json!({ "statement": "user.restore", "user": "alice", "method": "ed25519", "secret": ED25519, "hosts": ["'%"] }),
                    ERROR_ARGS,
                ),
                (
                    json!({ "statement": "user.restore", "user": "alice", "method": "ed25519", "secret": NATIVE }),
                    ERROR_ARGS,
                ),
            ] {
                let refused = exec(call, statement(args.clone())).unwrap_err();
                assert_eq!(refused.key, key, "{args}");
                assert!(!refused.detail.contains(NATIVE), "{}", refused.detail);
            }
            assert_eq!(client.calls().len(), calls.len());
            client.fail(&format!("--------------\nCREATE USER 'alice'@'localhost' IDENTIFIED VIA mysql_native_password USING '{NATIVE}'\n--------------\nERROR 1372 (HY000) at line 9: Password hash {NATIVE} is refused"));
            let failed = exec(
                call,
                statement(json!({ "statement": "user.restore", "user": "alice", "method": "mysql_native_password", "secret": NATIVE })),
            )
            .unwrap_err();
            assert_eq!(
                (failed.key.as_str(), failed.detail.as_str()),
                (
                    ERROR_EXEC_FAILED,
                    "ERROR 1372 (HY000) at line 9: Password hash *** is refused"
                )
            );
        });
    }

    #[test]
    fn only_the_strings_of_the_two_known_methods_are_taken() {
        for (method, secret) in [
            (Method::Native, NATIVE.to_lowercase()),
            (Method::Native, NATIVE[1..].to_owned()),
            (Method::Native, NATIVE[..40].to_owned()),
            (Method::Native, format!("{NATIVE}'")),
            (Method::Native, String::new()),
            (Method::Ed25519, NATIVE.to_owned()),
            (Method::Ed25519, format!("{ED25519}=")),
            (Method::Ed25519, format!("{}'", &ED25519[..42])),
            (Method::Ed25519, ED25519[..42].to_owned()),
        ] {
            let refused = SignIn::Former(method, &secret).clause().unwrap_err();
            assert_eq!(refused.key, ERROR_ARGS, "{secret}");
            assert!(
                secret.is_empty() || !refused.detail.contains(&secret),
                "{}",
                refused.detail
            );
        }
        for method in ["unix_socket", "MYSQL_NATIVE_PASSWORD", "ed25519 USING ''"] {
            let args = json!({ "statement": "user.restore", "user": "alice", "method": method, "secret": NATIVE });
            assert!(
                serde_json::from_value::<Statement>(args).is_err(),
                "{method}"
            );
        }
    }

    #[test]
    fn the_secrets_name_the_logins_of_the_journal_and_carry_only_strings_the_agent_takes_back() {
        let client = Client::new();
        let row = |name: &str, method: &str, secret: &str, several: u8| {
            format!("{}\t{}\t{}\t{several}", hex(name), hex(method), hex(secret))
        };
        let native = "mysql_native_password";
        let bare = client.policy(PANEL_BARE);
        with_call(&bare, "panel", |call| {
            let rows = [
                row("alice", "ed25519", ED25519, 0),
                row("alice", native, NATIVE, 0),
                row("bob", native, NATIVE, 0),
                row("both", native, NATIVE, 1),
                row("empty", native, "", 0),
                row("kd_theirs", native, NATIVE, 0),
                row("keel.definer.shop", native, NATIVE, 0),
                row("root", native, NATIVE, 0),
                row("socket", "unix_socket", "", 0),
            ];
            client.answer(&rows.each_ref().map(String::as_str));
            let answer = exec(call, statement(json!({ "statement": "user.secrets" }))).unwrap();
            assert_eq!(
                answer,
                json!({ "users": [
                    { "name": "alice", "method": "ed25519", "secret": ED25519 },
                    { "name": "bob", "method": native, "secret": NATIVE },
                    { "name": "both" },
                    { "name": "empty" },
                    { "name": "socket" }
                ] })
            );
            let sent = client.calls().concat();
            assert!(
                sent.contains(
                    "WHERE o.`kind` = 'user' AND o.`product` = 'panel' ORDER BY o.`name`, o.`host`;"
                ),
                "{sent}"
            );
            client.answer(&[&format!("{}\t{}", hex("alice"), hex(native))]);
            assert!(exec(call, statement(json!({ "statement": "user.secrets" }))).is_err());
            client.fail(&format!(
                "ERROR 2013 (HY000) at line 9: Lost connection\n{}\t{}",
                journal::ROW,
                row("alice", native, NATIVE, 0)
            ));
            let cut = exec(call, statement(json!({ "statement": "user.secrets" }))).unwrap_err();
            assert_eq!(cut.detail, "ERROR 2013 (HY000) at line 9: Lost connection");
        });
        let strict = client.policy(PANEL_STRICT);
        with_call(&strict, "panel", |call| {
            client.answer(&[
                &row("alice", native, NATIVE, 0),
                &row("hp_a_app", native, NATIVE, 0),
            ]);
            let answer = exec(call, statement(json!({ "statement": "user.secrets" }))).unwrap();
            assert_eq!(
                answer,
                json!({ "users": [{ "name": "hp_a_app", "method": native, "secret": NATIVE }] })
            );
            let calls = client.calls();
            let sent = calls.last().unwrap();
            assert!(sent.contains("AND o.`product` = 'panel' AND o.`host` = 'localhost' ORDER BY o.`name`, o.`host`;"), "{sent}");
        });
    }
}
