use std::fs::{self, File, OpenOptions};
use std::io::{self, Read};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::Output;
use std::time::Duration;

use nix::fcntl::OFlag;
use serde::Deserialize;
use serde_json::{Value, json};

use self::script::{HELD, SWEEP, Staging};
use super::{Call, Dest, exec, seal};
use crate::policy::Policy;
use crate::process::{self, Input};
use crate::protocol::{ERROR_NO_SPACE, ERROR_NOT_FOUND, ERROR_UNAVAILABLE, Failure};
use crate::software;

mod script;

const PROGRAM: &str = "postgresql";
const LIMIT: &str = "mariadb-dump";
const DUMPS_ROOT: &str = "dumps";
const KEEPER: &str = "keel-panel-pg";
const AS_KEEPER: [&str; 3] = [
    "--reuid=keel-panel-pg",
    "--regid=keel-panel-pg",
    "--init-groups",
];
const AS_NOBODY: [&str; 3] = ["--reuid=nobody", "--regid=nogroup", "--clear-groups"];
const PSQL: &str = "psql";
const PG_DUMP: &str = "pg_dump";
const PG_RESTORE: &str = "pg_restore";
const PSQL_FLAGS: [&str; 5] = [
    "--no-psqlrc",
    "--quiet",
    "--tuples-only",
    "--no-align",
    "--set=ON_ERROR_STOP=1",
];
const DUMP_FLAGS: [&str; 4] = [
    "--format=custom",
    "--compress=0",
    "--no-privileges",
    "--lock-wait-timeout=30000",
];
const RESTORE_FLAGS: [&str; 4] = [
    "--format=custom",
    "--exit-on-error",
    "--no-owner",
    "--no-privileges",
];
const SESSION: &str =
    "-c role=none -c search_path=pg_catalog -c local_preload_libraries= -c statement_timeout=0";
const KEEPER_SESSION: &str = "-c role=none -c search_path=pg_catalog -c local_preload_libraries= -c statement_timeout=0 -c lock_timeout=0 -c log_statement=none -c log_min_error_statement=panic -c log_min_duration_statement=-1";
const SOCKET: &str = ".s.PGSQL.";
const LOOPBACK: &str = "127.0.0.1";
const MAINTENANCE: &str = "postgres";
const RESERVED: [&str; 4] = ["postgres", "template0", "template1", "keel"];
const SYSTEM_PREFIX: &str = "pg_";
const DATABASE_LIMIT: usize = 57;
const LOGIN_LIMIT: usize = 63;
const ACCESS_LIMIT: usize = 1000;
const RANDOM: &str = "/dev/urandom";
const SECRET_BYTES: usize = 32;
const REDACTED: &str = "***";
const DETAIL_LIMIT: usize = 2000;
const ROOM: u64 = 2;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Dump {
    database: String,
    dest: Dest,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Import {
    database: String,
    source: Dest,
    #[serde(default)]
    access: Vec<Access>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Access {
    login: String,
    write: bool,
}

struct Held {
    oid: u32,
    data: PathBuf,
}

struct Cluster<'p> {
    policy: &'p Policy,
    port: u16,
    limit: Duration,
}

pub(super) fn dump(call: &Call<'_>, args: Dump) -> Result<Value, Failure> {
    let cluster = Cluster::open(call.policy)?;
    let database = database_name(&args.database)?;
    dumps_root(&args.dest)?;
    cluster.sweep();
    cluster.held(database)?;
    let bytes = exec::capture_with(call, &args.dest, true, |file| cluster.dump(database, file))?;
    Ok(json!({ "bytes": bytes }))
}

pub(super) fn import(call: &Call<'_>, args: Import) -> Result<Value, Failure> {
    let cluster = Cluster::open(call.policy)?;
    let database = database_name(&args.database)?;
    logins(&args.access)?;
    dumps_root(&args.source)?;
    let path = call.resolve(&args.source)?;
    let mut file = OpenOptions::new()
        .read(true)
        .custom_flags(OFlag::O_NOFOLLOW.bits())
        .open(&path)
        .map_err(|error| Failure::io(path.display(), &error))?;
    seal::verify(&path, &mut file)?;
    let size = file
        .metadata()
        .map_err(|error| Failure::io(path.display(), &error))?
        .len();
    cluster.sweep();
    let held = cluster.held(database)?;
    room(&held.data, size)?;
    let staging = Staging::new(database, held.oid, secret()?);
    let restored = cluster.restore(&staging, file, &args.access);
    cluster.sweep();
    restored.map_err(|failure| conceal(failure, staging.secret()))?;
    Ok(json!({}))
}

impl<'p> Cluster<'p> {
    fn open(policy: &'p Policy) -> Result<Self, Failure> {
        software::permitted(policy, PROGRAM)?;
        Ok(Self {
            policy,
            port: port(&policy.tools().postgresql_socket)?,
            limit: policy.timeout(LIMIT),
        })
    }

    fn held(&self, database: &str) -> Result<Held, Failure> {
        let answer = self.keeper(&format!("{HELD}{};\n", script::literal(database)))?;
        let row = answer.trim_end_matches('\n');
        if row.is_empty() {
            return Err(Failure::new(
                ERROR_NOT_FOUND,
                format!("there is no PostgreSQL database {database}"),
            ));
        }
        let mut fields = row.splitn(3, '|');
        let (Some(oid), Some(own), Some(data)) = (
            fields.next().and_then(|oid| oid.parse().ok()),
            fields.next(),
            fields.next(),
        ) else {
            return Err(Failure::new(
                ERROR_UNAVAILABLE,
                format!(
                    "the PostgreSQL cluster described the database {database} in a form the agent does not know"
                ),
            ));
        };
        if own != "t" {
            return Err(Failure::policy(format!(
                "the PostgreSQL database {database} does not belong to {database}_owner, an unprivileged role that cannot log in"
            )));
        }
        Ok(Held {
            oid,
            data: PathBuf::from(data),
        })
    }

    fn dump(&self, database: &str, file: File) -> Result<(), Failure> {
        let mut args = owned(&DUMP_FLAGS);
        args.extend(self.address(&self.socket(), KEEPER, database));
        self.client(
            &AS_KEEPER,
            PG_DUMP,
            args,
            &[("PGOPTIONS", SESSION)],
            Input::Bytes(Vec::new()),
            Some(file),
        )
        .map(drop)
    }

    fn restore(&self, staging: &Staging, file: File, access: &[Access]) -> Result<(), Failure> {
        self.keeper(&staging.create())?;
        let mut args = owned(&RESTORE_FLAGS);
        args.push(format!("--role={}", staging.owner()));
        self.stranger(staging, PG_RESTORE, args, Input::File(file))?;
        if !access.is_empty() {
            let logins: Vec<(&str, bool)> = access
                .iter()
                .map(|entry| (entry.login.as_str(), entry.write))
                .collect();
            self.stranger(
                staging,
                PSQL,
                owned(&PSQL_FLAGS),
                Input::Bytes(staging.grant(&logins).into_bytes()),
            )?;
        }
        self.keeper(&staging.swap()).map(drop)
    }

    fn sweep(&self) {
        if let Err(failure) = self.keeper(SWEEP) {
            tracing::warn!(
                key = %failure.key,
                detail = %failure.detail,
                "the working copies of a PostgreSQL restore stay behind; the next dump or import removes them"
            );
        }
    }

    fn keeper(&self, script: &str) -> Result<String, Failure> {
        let mut args = owned(&PSQL_FLAGS);
        args.extend(self.address(&self.socket(), KEEPER, MAINTENANCE));
        self.client(
            &AS_KEEPER,
            PSQL,
            args,
            &[("PGOPTIONS", KEEPER_SESSION), ("PGCLIENTENCODING", "UTF8")],
            Input::Bytes(script.as_bytes().to_vec()),
            None,
        )
        .map(|output| process::stdout(&output))
    }

    fn stranger(
        &self,
        staging: &Staging,
        program: &str,
        mut args: Vec<String>,
        input: Input,
    ) -> Result<(), Failure> {
        args.extend(self.address(LOOPBACK, staging.name(), staging.name()));
        self.client(
            &AS_NOBODY,
            program,
            args,
            &[
                ("PGOPTIONS", SESSION),
                ("PGPASSWORD", staging.secret()),
                ("PGREQUIREAUTH", "scram-sha-256"),
                ("PGSSLMODE", "disable"),
                ("PGGSSENCMODE", "disable"),
            ],
            input,
            None,
        )
        .map(drop)
    }

    fn client(
        &self,
        identity: &[&str],
        program: &str,
        args: Vec<String>,
        env: &[(&str, &str)],
        input: Input,
        out: Option<File>,
    ) -> Result<Output, Failure> {
        let tools = self.policy.tools();
        let mut argv = owned(identity);
        argv.extend(owned(&["--no-new-privs", "--"]));
        argv.push(tools.postgresql_bin.join(program).display().to_string());
        argv.extend(args);
        process::piped(&tools.setpriv, &argv, env, input, out, self.limit)
            .map_err(|failure| Failure::new(&failure.key, format!("{program}: {}", failure.detail)))
            .and_then(|output| process::checked(Path::new(program), output))
            .map_err(short)
    }

    fn socket(&self) -> String {
        self.policy.tools().postgresql_socket.display().to_string()
    }

    fn address(&self, host: &str, user: &str, database: &str) -> [String; 5] {
        [
            format!("--host={host}"),
            format!("--port={}", self.port),
            format!("--username={user}"),
            "--no-password".to_owned(),
            format!("--dbname={database}"),
        ]
    }
}

fn port(socket: &Path) -> Result<u16, Failure> {
    let unavailable = |detail: String| Failure::new(ERROR_UNAVAILABLE, detail);
    let silent = || {
        unavailable(format!(
            "the PostgreSQL cluster of the accounts does not run: {} holds no socket",
            socket.display()
        ))
    };
    let entries = fs::read_dir(socket).map_err(|error| {
        if error.kind() == io::ErrorKind::NotFound {
            silent()
        } else {
            Failure::io(socket.display(), &error)
        }
    })?;
    let mut ports = Vec::new();
    for entry in entries {
        let name = entry
            .map_err(|error| Failure::io(socket.display(), &error))?
            .file_name();
        ports.extend(
            name.to_str()
                .and_then(|name| name.strip_prefix(SOCKET))
                .and_then(|port| port.parse::<u16>().ok()),
        );
    }
    match ports.as_slice() {
        [] => Err(silent()),
        [port] => Ok(*port),
        _ => Err(unavailable(format!(
            "{} holds the sockets of several PostgreSQL ports, and only one cluster serves the accounts",
            socket.display()
        ))),
    }
}

fn room(data: &Path, dump: u64) -> Result<(), Failure> {
    let vfs = rustix::fs::statvfs(data)
        .map_err(|error| Failure::io(data.display(), &io::Error::from(error)))?;
    let free = vfs.f_bavail.saturating_mul(vfs.f_frsize);
    let needed = dump.saturating_mul(ROOM);
    if free < needed {
        return Err(Failure::new(
            ERROR_NO_SPACE,
            format!(
                "the database is restored next to the one in use, which needs {needed} bytes in {}, and {free} are free",
                data.display()
            ),
        ));
    }
    Ok(())
}

fn secret() -> Result<String, Failure> {
    let mut random = [0_u8; SECRET_BYTES];
    File::open(RANDOM)
        .and_then(|mut source| source.read_exact(&mut random))
        .map_err(|error| Failure::io(RANDOM, &error))?;
    Ok(random.iter().map(|byte| format!("{byte:02x}")).collect())
}

fn dumps_root(dest: &Dest) -> Result<(), Failure> {
    if dest.root == DUMPS_ROOT {
        Ok(())
    } else {
        Err(Failure::policy(format!(
            "a dump of a database lies in the root {DUMPS_ROOT}, not in {}",
            dest.root
        )))
    }
}

fn database_name(value: &str) -> Result<&str, Failure> {
    let mut bytes = value.bytes();
    let plain = value.len() <= DATABASE_LIMIT
        && bytes.next().is_some_and(|first| first.is_ascii_lowercase())
        && bytes.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-');
    if plain && !value.starts_with(SYSTEM_PREFIX) && !RESERVED.contains(&value) {
        Ok(value)
    } else {
        Err(Failure::policy(format!(
            "the name {value:?} is not the name of a PostgreSQL database of an account"
        )))
    }
}

fn logins(access: &[Access]) -> Result<(), Failure> {
    if access.len() > ACCESS_LIMIT {
        return Err(Failure::args(format!(
            "access names more than {ACCESS_LIMIT} logins"
        )));
    }
    match access.iter().find(|entry| {
        entry.login.is_empty()
            || entry.login.len() > LOGIN_LIMIT
            || entry.login.chars().any(char::is_control)
    }) {
        Some(entry) => Err(Failure::args(format!(
            "{:?} is not the name of a PostgreSQL login",
            entry.login
        ))),
        None => Ok(()),
    }
}

fn owned(flags: &[&str]) -> Vec<String> {
    flags.iter().map(|flag| (*flag).to_owned()).collect()
}

fn short(failure: Failure) -> Failure {
    match failure.detail.char_indices().nth(DETAIL_LIMIT) {
        Some((end, _)) => Failure::new(&failure.key, &failure.detail[..end]),
        None => failure,
    }
}

fn conceal(failure: Failure, secret: &str) -> Failure {
    Failure::new(&failure.key, failure.detail.replace(secret, REDACTED))
}

#[cfg(test)]
mod live;
#[cfg(test)]
mod tests;
