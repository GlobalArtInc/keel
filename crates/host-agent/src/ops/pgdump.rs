use std::collections::BTreeSet;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::Output;
use std::sync::{Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

use nix::fcntl::OFlag;
use serde::Deserialize;
use serde_json::{Value, json};

use self::script::{HELD, Staging, VERSION};
use super::{Call, Dest, exec, parse, seal};
use crate::policy::Policy;
use crate::process::{self, Input};
use crate::protocol::{
    ERROR_BUSY, ERROR_EXEC_FAILED, ERROR_NO_SPACE, ERROR_NOT_FOUND, ERROR_TIMEOUT,
    ERROR_UNAVAILABLE, ERROR_UNSUPPORTED, Failure, Request,
};
use crate::software;

mod script;

const OP_DUMP: &str = "host.postgres.dump";
const OP_IMPORT: &str = "host.postgres.import";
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
const SESSION: &str = "-c role=none -c search_path=pg_catalog -c local_preload_libraries= -c standard_conforming_strings=on -c statement_timeout=0";
const KEEPER_SESSION: &str = "-c role=none -c search_path=pg_catalog -c local_preload_libraries= -c standard_conforming_strings=on -c statement_timeout=0 -c lock_timeout=60s -c lc_messages=C -c log_statement=none -c log_min_error_statement=panic -c log_min_duration_statement=-1";
const LOCK_PASSED: &str = "canceling statement due to lock timeout";
const PASSWORD: &str = "PGPASSWORD";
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
const MARK_BYTES: usize = 8;
const REDACTED: &str = "***";
const DETAIL_LIMIT: usize = 2000;
const RESERVE: u64 = 1024 * 1024 * 1024;
const MAJOR: u32 = 17;
const MAJOR_DIVISOR: u32 = 10_000;
const SWAP_LIMIT: Duration = Duration::from_secs(10 * 60);
const SWEEP_LIMIT: Duration = Duration::from_secs(5 * 60);

#[derive(Default)]
pub(super) struct Turns {
    taken: Mutex<BTreeSet<String>>,
    freed: Condvar,
}

struct Turn<'t> {
    turns: &'t Turns,
    database: &'t str,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Dump {
    database: String,
    dest: Dest,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Import {
    database: String,
    source: Dest,
    size: u64,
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
    size: u64,
    data: PathBuf,
}

struct Cluster<'p> {
    policy: &'p Policy,
    port: u16,
    limit: Duration,
    deadline: Instant,
}

struct Errand<'a> {
    identity: [&'a str; 3],
    program: &'a str,
    args: Vec<String>,
    env: &'a [(&'a str, &'a str)],
    input: Input,
    out: Option<File>,
    secret: Option<&'a str>,
    limit: Duration,
}

pub(super) fn execute(
    call: &Call<'_>,
    turns: &Turns,
    request: &Request,
) -> Option<Result<Value, Failure>> {
    let args = &request.args;
    match request.op.as_str() {
        OP_DUMP => Some(parse(args).and_then(|args| dump(call, turns, args))),
        OP_IMPORT => Some(parse(args).and_then(|args| import(call, turns, args))),
        _ => None,
    }
}

fn dump(call: &Call<'_>, turns: &Turns, args: Dump) -> Result<Value, Failure> {
    let cluster = Cluster::open(call.policy)?;
    let database = database_name(&args.database)?;
    dumps_root(&args.dest)?;
    let target = call.resolve(&args.dest)?;
    let _turn = cluster.turn(turns, database)?;
    cluster.supported()?;
    let held = cluster.held(database)?;
    cluster.sweep(database);
    room(
        target.parent().unwrap_or(&target),
        held.size.saturating_add(RESERVE),
        "the dump of the database",
    )?;
    let bytes = exec::capture_with(call, &args.dest, true, |file| cluster.dump(database, file))?;
    Ok(json!({ "bytes": bytes, "size": held.size }))
}

fn import(call: &Call<'_>, turns: &Turns, args: Import) -> Result<Value, Failure> {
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
    let _turn = cluster.turn(turns, database)?;
    cluster.supported()?;
    let held = cluster.held(database)?;
    cluster.sweep(database);
    room(
        &held.data,
        args.size
            .saturating_add(args.size / 2)
            .saturating_add(RESERVE),
        "the database, restored next to the one in use,",
    )?;
    let staging = Staging::new(
        database,
        held.oid,
        &random::<MARK_BYTES>()?,
        random::<SECRET_BYTES>()?,
    );
    let restored = cluster.restore(&staging, file, &args.access);
    cluster.sweep(database);
    restored?;
    Ok(json!({}))
}

impl Turns {
    fn take<'t>(&'t self, database: &'t str, deadline: Instant) -> Option<Turn<'t>> {
        let taken = self.taken.lock().unwrap_or_else(PoisonError::into_inner);
        let (mut taken, _) = self
            .freed
            .wait_timeout_while(
                taken,
                deadline.saturating_duration_since(Instant::now()),
                |taken| taken.contains(database),
            )
            .unwrap_or_else(PoisonError::into_inner);
        taken.insert(database.to_owned()).then(|| Turn {
            turns: self,
            database,
        })
    }
}

impl Drop for Turn<'_> {
    fn drop(&mut self) {
        self.turns
            .taken
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(self.database);
        self.turns.freed.notify_all();
    }
}

impl<'p> Cluster<'p> {
    fn open(policy: &'p Policy) -> Result<Self, Failure> {
        software::permitted(policy, PROGRAM)?;
        let limit = policy.timeout(LIMIT);
        Ok(Self {
            policy,
            port: port(&policy.tools().postgresql_socket)?,
            limit,
            deadline: Instant::now() + limit,
        })
    }

    fn turn<'t>(&self, turns: &'t Turns, database: &'t str) -> Result<Turn<'t>, Failure> {
        turns.take(database, self.deadline).ok_or_else(|| {
            Failure::new(
                ERROR_BUSY,
                format!(
                    "another dump or restore of the PostgreSQL database {database} did not end within {} s",
                    self.limit.as_secs()
                ),
            )
        })
    }

    fn left(&self) -> Result<Duration, Failure> {
        let left = self.deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(Failure::new(
                ERROR_TIMEOUT,
                format!(
                    "the operation did not finish within {} s",
                    self.limit.as_secs()
                ),
            ));
        }
        Ok(left)
    }

    fn supported(&self) -> Result<(), Failure> {
        let answer = self.keeper(VERSION, None, self.left()?)?;
        let version = answer.trim();
        let major = version.parse::<u32>().ok().map(|n| n / MAJOR_DIVISOR);
        if major == Some(MAJOR) {
            return Ok(());
        }
        Err(Failure::new(
            ERROR_UNSUPPORTED,
            format!(
                "the agent dumps and restores databases of PostgreSQL {MAJOR} only, and the cluster of the accounts reports the version number {version:?}"
            ),
        ))
    }

    fn held(&self, database: &str) -> Result<Held, Failure> {
        let answer = self.keeper(
            &format!("{HELD}{};\n", script::literal(database)),
            None,
            self.left()?,
        )?;
        let row = answer.trim_end_matches('\n');
        if row.is_empty() {
            return Err(Failure::new(
                ERROR_NOT_FOUND,
                format!("there is no PostgreSQL database {database}"),
            ));
        }
        let mut fields = row.splitn(4, '|');
        let (Some(oid), Some(own), Some(size), Some(data)) = (
            fields.next().and_then(|oid| oid.parse().ok()),
            fields.next(),
            fields.next().and_then(|size| size.parse().ok()),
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
            size,
            data: PathBuf::from(data),
        })
    }

    fn dump(&self, database: &str, file: File) -> Result<(), Failure> {
        let mut args = owned(&DUMP_FLAGS);
        args.extend(self.address(&self.socket(), KEEPER, database));
        self.run(Errand {
            identity: AS_KEEPER,
            program: PG_DUMP,
            args,
            env: &[("PGOPTIONS", SESSION)],
            input: Input::Bytes(Vec::new()),
            out: Some(file),
            secret: None,
            limit: self.left()?,
        })
        .map(drop)
    }

    fn restore(&self, staging: &Staging, file: File, access: &[Access]) -> Result<(), Failure> {
        self.keeper(&staging.create(), Some(staging.secret()), self.left()?)?;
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
        self.left()?;
        self.keeper(&staging.swap(), None, SWAP_LIMIT).map(drop)
    }

    fn sweep(&self, database: &str) {
        let left = match self.psql(&script::sweep(&script::key(database)), None, SWEEP_LIMIT) {
            Ok(output) => cut(String::from_utf8_lossy(&output.stderr).trim()).to_owned(),
            Err(failure) => failure.detail,
        };
        if !left.is_empty() {
            tracing::warn!(
                database,
                detail = %left,
                "something of a PostgreSQL restore stays behind; the next dump or restore of the database tries to remove it again"
            );
        }
    }

    fn keeper(
        &self,
        script: &str,
        secret: Option<&str>,
        limit: Duration,
    ) -> Result<String, Failure> {
        match self.psql(script, secret, limit) {
            Ok(output) => Ok(process::stdout(&output)),
            Err(failure)
                if failure.key == ERROR_EXEC_FAILED && failure.detail.contains(LOCK_PASSED) =>
            {
                Err(Failure::new(
                    ERROR_BUSY,
                    "another session keeps the PostgreSQL database locked for longer than 60 s, so the database stays as it was; repeat the restore when that session has ended",
                ))
            }
            Err(failure) => Err(failure),
        }
    }

    fn psql(&self, script: &str, secret: Option<&str>, limit: Duration) -> Result<Output, Failure> {
        let mut args = owned(&PSQL_FLAGS);
        args.extend(self.address(&self.socket(), KEEPER, MAINTENANCE));
        self.run(Errand {
            identity: AS_KEEPER,
            program: PSQL,
            args,
            env: &[("PGOPTIONS", KEEPER_SESSION), ("PGCLIENTENCODING", "UTF8")],
            input: Input::Bytes(script.as_bytes().to_vec()),
            out: None,
            secret,
            limit,
        })
    }

    fn stranger(
        &self,
        staging: &Staging,
        program: &str,
        mut args: Vec<String>,
        input: Input,
    ) -> Result<(), Failure> {
        args.extend(self.address(LOOPBACK, staging.name(), staging.name()));
        self.run(Errand {
            identity: AS_NOBODY,
            program,
            args,
            env: &[
                ("PGOPTIONS", SESSION),
                (PASSWORD, staging.secret()),
                ("PGREQUIREAUTH", "scram-sha-256"),
                ("PGSSLMODE", "disable"),
                ("PGGSSENCMODE", "disable"),
            ],
            input,
            out: None,
            secret: Some(staging.secret()),
            limit: self.left()?,
        })
        .map(drop)
    }

    fn run(&self, errand: Errand<'_>) -> Result<Output, Failure> {
        let Errand {
            identity,
            program,
            args,
            env,
            input,
            out,
            secret,
            limit,
        } = errand;
        let tools = self.policy.tools();
        let mut argv = owned(&identity);
        argv.extend(owned(&["--no-new-privs", "--"]));
        argv.push(tools.postgresql_bin.join(program).display().to_string());
        argv.extend(args);
        process::piped(&tools.setpriv, &argv, env, input, out, limit)
            .map_err(|failure| Failure::new(&failure.key, format!("{program}: {}", failure.detail)))
            .and_then(|output| process::checked(Path::new(program), output))
            .map_err(|failure| told(&failure, secret))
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

fn room(volume: &Path, needed: u64, what: &str) -> Result<(), Failure> {
    let vfs = rustix::fs::statvfs(volume)
        .map_err(|error| Failure::io(volume.display(), &io::Error::from(error)))?;
    let free = vfs.f_bavail.saturating_mul(vfs.f_frsize);
    if free < needed {
        return Err(Failure::new(
            ERROR_NO_SPACE,
            format!(
                "{what} needs {needed} bytes in {}, and {free} are free",
                volume.display()
            ),
        ));
    }
    Ok(())
}

fn random<const BYTES: usize>() -> Result<String, Failure> {
    let mut random = [0_u8; BYTES];
    File::open(RANDOM)
        .and_then(|mut source| source.read_exact(&mut random))
        .map_err(|error| Failure::io(RANDOM, &error))?;
    Ok(script::hex(&random))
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

fn told(failure: &Failure, secret: Option<&str>) -> Failure {
    let detail = match secret {
        Some(secret) => failure.detail.replace(secret, REDACTED),
        None => failure.detail.clone(),
    };
    Failure::new(&failure.key, cut(&detail))
}

fn cut(detail: &str) -> &str {
    match detail.char_indices().nth(DETAIL_LIMIT) {
        Some((end, _)) => &detail[..end],
        None => detail,
    }
}

#[cfg(test)]
mod live;
#[cfg(test)]
mod tests;
