use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::script::key;
use super::{Cluster, DETAIL_LIMIT, Object, share_of, swept};
use crate::ops::{Context, answered, locks, seal};
use crate::policy::Policy;
use crate::protocol::{
    ERROR_ARGS, ERROR_BUSY, ERROR_EXEC_FAILED, ERROR_IO, ERROR_NO_SPACE, ERROR_NOT_FOUND,
    ERROR_POLICY, ERROR_TIMEOUT, ERROR_UNAVAILABLE, ERROR_UNSUPPORTED, Failure, Request,
};
use crate::stub::write_tool;

const SETPRIV: &str = r#"#!/bin/sh
case " $* " in *"$PGPASSWORD"*) [ -z "$PGPASSWORD" ] || { echo 'the password is an argument' >&2; exit 9; };; esac
printf '%s' "${1#--reuid=}" >> ROOT/log
while [ "$1" != -- ]; do shift; done
shift
exec "$@"
"#;
const PSQL: &str = r#"#!/bin/sh
input=$(cat)
case $input in
  *server_version_num*) printf ' version\n' >> ROOT/log; cat ROOT/version;;
  *data_directory*) printf ' held\n' >> ROOT/log; cat ROOT/held;;
  *'CREATE ROLE'*) printf ' create\n' >> ROOT/log;;
  *'SET ROLE'*) printf ' grant\n' >> ROOT/log; printf '%s\n' "$input" > ROOT/grant;;
  *'BEGIN;'*) printf ' swap\n' >> ROOT/log; if [ -e ROOT/locked ]; then cat ROOT/locked >&2; exit 3; fi;;
  *'UNION SELECT'*) printf ' names\n' >> ROOT/log; cat ROOT/names;;
  *) printf ' sweep\n' >> ROOT/log; printf '%s\n' "$input" >> ROOT/swept; echo 'ERROR:  role "x" cannot be dropped' >&2;;
esac
"#;
const PG_DUMP: &str = r#"#!/bin/sh
printf ' pg_dump %s\n' "$*" >> ROOT/log
if [ -e ROOT/slow ]; then sleep 30; fi
printf 'PGDMP'
"#;
const PG_RESTORE: &str = r#"#!/bin/sh
printf ' pg_restore %s\n' "$*" >> ROOT/log
cat > ROOT/restored
if [ -e ROOT/broken ]; then printf '%s%s\n' "$(cat ROOT/broken)" "$PGPASSWORD" >&2; exit 1; fi
"#;
const ADDRESS: &str = "--no-password --dbname=";
const SIZE: u64 = 8192;
const PATIENCE: Duration = Duration::from_secs(60);

struct Site {
    dir: tempfile::TempDir,
    context: Arc<Context>,
}

impl Site {
    fn new(allowed: &str) -> Self {
        Self::within(allowed, 3600)
    }

    fn within(allowed: &str, seconds: u64) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().display().to_string();
        for sub in ["dumps", "notes", "bin", "run"] {
            fs::create_dir(dir.path().join(sub)).unwrap();
        }
        for (name, body) in [
            ("setpriv", SETPRIV),
            ("psql", PSQL),
            ("pg_dump", PG_DUMP),
            ("pg_restore", PG_RESTORE),
        ] {
            write_tool(
                &dir.path().join("bin").join(name),
                &body.replace("ROOT", &root),
            );
        }
        for socket in [".s.PGSQL.5433", ".s.PGSQL.5433.lock"] {
            fs::write(dir.path().join("run").join(socket), "").unwrap();
        }
        fs::write(dir.path().join("version"), "170006\n").unwrap();
        fs::write(dir.path().join("held"), format!("16400|t|{SIZE}|{root}\n")).unwrap();
        let policy = Policy::parse(&format!(
            "policy:\n  file_roots: {{ dumps: {root}/dumps, notes: {root}/notes }}\n  software: {{ allow: [{allowed}] }}\n  timeouts: {{ default_seconds: {seconds} }}\n  products:\n    panel: {{ drop_in_prefix: keel-panel- }}\n  tools: {{ setpriv: {root}/bin/setpriv, postgresql_bin: {root}/bin, postgresql_socket: {root}/run }}\n"
        ))
        .unwrap();
        let uid = fs::metadata(dir.path()).unwrap().uid();
        Self {
            dir,
            context: Arc::new(Context::new(policy, uid, PathBuf::from("/nonexistent"))),
        }
    }

    fn asked(op: &str, args: Value) -> Request {
        serde_json::from_value(json!({
            "id": 1,
            "op": op,
            "actor": { "login": "alice", "level": "user" },
            "request_id": "req-1",
            "product": "panel",
            "args": args,
        }))
        .unwrap()
    }

    fn run(&self, op: &str, args: Value) -> Result<Value, Failure> {
        let request = Self::asked(op, args);
        let host = &self.context.locks.host();
        let _others = locks::held(host, PATIENCE).unwrap();
        answered(&self.context, &request).map(|returned| returned.data)
    }

    fn dump(&self, database: &str, root: &str) -> Result<Value, Failure> {
        self.run(
            "host.postgres.dump",
            json!({
                "database": database,
                "dest": { "root": root, "name": "keel-panel-1.dump" },
            }),
        )
    }

    fn import_with(&self, size: u64, access: Value) -> Result<Value, Failure> {
        self.run(
            "host.postgres.import",
            json!({
                "database": "shop",
                "source": { "root": "dumps", "name": "keel-panel-1.dump" },
                "size": size,
                "access": access,
            }),
        )
    }

    fn import(&self) -> Result<Value, Failure> {
        self.import_with(
            SIZE,
            json!([{ "login": "shop'app", "write": true }, { "login": "reader", "write": false }]),
        )
    }

    fn sealed(&self) {
        let path = self.dir.path().join("dumps/keel-panel-1.dump");
        fs::write(&path, "PGDMP").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        seal::record(&path, &mut fs::File::open(&path).unwrap()).unwrap();
    }

    fn write(&self, name: &str, content: &str) {
        fs::write(self.dir.path().join(name), content).unwrap();
    }

    fn log(&self) -> Vec<String> {
        let path = self.dir.path().join("log");
        let lines = fs::read_to_string(&path).unwrap_or_default();
        fs::write(&path, "").unwrap();
        lines.lines().map(str::to_owned).collect()
    }
}

fn refused(answer: Result<Value, Failure>, key: &str, what: &str) -> String {
    match answer {
        Err(failure) => {
            assert_eq!(failure.key, key, "{what}: {}", failure.detail);
            failure.detail
        }
        Ok(value) => panic!("{what} was not refused: {value}"),
    }
}

#[test]
fn a_dump_runs_as_the_user_of_the_cluster_over_its_socket_and_is_sealed() {
    let site = Site::new("postgresql");
    let run = site.dir.path().join("run").display().to_string();
    assert_eq!(
        site.dump("shop", "dumps").unwrap(),
        json!({ "bytes": 5, "size": SIZE })
    );
    assert_eq!(
        site.log(),
        [
            "keel-panel-pg version".to_owned(),
            "keel-panel-pg held".to_owned(),
            "keel-panel-pg sweep".to_owned(),
            format!(
                "keel-panel-pg pg_dump --format=custom --compress=0 --no-privileges --lock-wait-timeout=30000 --host={run} --port=5433 --username=keel-panel-pg {ADDRESS}shop"
            ),
        ]
    );
    let path = site.dir.path().join("dumps/keel-panel-1.dump");
    assert_eq!(fs::metadata(&path).unwrap().mode() & 0o777, 0o600);
    seal::verify(&path, &mut fs::File::open(&path).unwrap()).unwrap();
}

#[test]
fn a_dump_is_refused_by_name_root_program_and_owner_before_pg_dump_runs() {
    let site = Site::new("postgresql");
    let long = "a".repeat(58);
    for name in [
        "",
        "Shop",
        "1shop",
        "-shop",
        "a=b",
        "a b",
        "pg_shop",
        "postgres",
        "keel",
        long.as_str(),
    ] {
        refused(site.dump(name, "dumps"), ERROR_POLICY, name);
    }
    refused(site.dump("shop", "notes"), ERROR_POLICY, "another root");
    let closed = Site::new("nginx");
    refused(closed.dump("shop", "dumps"), ERROR_POLICY, "the program");
    assert_eq!(site.log().len() + closed.log().len(), 0);

    site.write("held", "16400|f|8192|/tmp\n");
    refused(site.dump("shop", "dumps"), ERROR_POLICY, "another owner");
    site.write("held", "");
    refused(site.dump("shop", "dumps"), ERROR_NOT_FOUND, "no database");
    site.write("held", &format!("16400|t|{}|/tmp\n", u64::MAX));
    refused(site.dump("shop", "dumps"), ERROR_NO_SPACE, "a full disk");
    assert!(!site.log().iter().any(|line| line.contains("pg_dump")));

    fs::remove_file(site.dir.path().join("run/.s.PGSQL.5433")).unwrap();
    refused(site.dump("shop", "dumps"), ERROR_UNAVAILABLE, "no socket");
    assert!(!site.dir.path().join("dumps/keel-panel-1.dump").exists());
}

#[test]
fn one_database_gets_a_quarter_of_an_hour_and_the_time_its_size_takes_up_to_the_limit() {
    let hour = Duration::from_secs(3600);
    let mebibyte = 1024 * 1024;
    for (size, seconds) in [
        (0, 900),
        (2 * mebibyte - 1, 900),
        (2 * mebibyte, 901),
        (5400 * mebibyte, 3600),
        (u64::MAX, 3600),
    ] {
        assert_eq!(share_of(hour, size).as_secs(), seconds, "{size}");
    }
    assert_eq!(share_of(Duration::from_secs(60), 0).as_secs(), 60);
}

#[test]
fn a_dump_that_outlasts_its_time_says_how_much_it_got_and_why() {
    let site = Site::within("postgresql", 5);
    site.write("slow", "");
    let detail = refused(site.dump("shop", "dumps"), ERROR_TIMEOUT, "a slow dump");
    assert!(
        detail.contains("the time it gets, 5 s") && detail.contains("its 8192 bytes"),
        "{detail}"
    );
    assert!(!site.dir.path().join("dumps/keel-panel-1.dump").exists());
}

#[test]
fn a_second_copy_of_a_database_waits_as_long_as_the_limit_of_the_tool_and_not_of_the_answer() {
    let site = Site::within("postgresql", 1);
    let copy = |op: &str, database: &str| {
        let place = json!({ "root": "dumps", "name": "keel-panel-1.dump" });
        let args = match op {
            "host.postgres.dump" => json!({ "database": database, "dest": place }),
            _ => json!({ "database": database, "source": place, "size": SIZE }),
        };
        let claim = site.context.claim(&Site::asked(op, args)).unwrap();
        locks::held(&claim, PATIENCE)
    };
    let _first = copy("host.postgres.dump", "shop").unwrap();
    for op in ["host.postgres.dump", "host.postgres.import"] {
        let refused = copy(op, "shop").err().unwrap();
        assert_eq!(
            (refused.key.as_str(), refused.detail.as_str()),
            (
                ERROR_BUSY,
                "another dump or restore of the PostgreSQL database shop did not end within 1 s"
            )
        );
    }
    assert!(copy("host.postgres.dump", "blog").is_ok());
}

#[test]
fn the_time_a_copy_waited_is_taken_from_the_time_it_works() {
    let site = Site::within("postgresql", 60);
    let since = Instant::now() - Duration::from_secs(50);
    let mut cluster = Cluster::open(&site.context.policy, since).unwrap();
    assert!(cluster.left().unwrap() <= Duration::from_secs(10));
    cluster.bound(SIZE);
    assert!(cluster.left().unwrap() <= Duration::from_secs(10));
    let since = Instant::now() - Duration::from_secs(60);
    let spent = Cluster::open(&site.context.policy, since).unwrap();
    assert_eq!(spent.left().unwrap_err().key, ERROR_TIMEOUT);
}

#[test]
fn a_cluster_of_another_version_is_refused_before_anything_else_is_asked_of_it() {
    let site = Site::new("postgresql");
    site.sealed();
    for version in ["160010\n", "180000\n", "devel\n"] {
        site.write("version", version);
        refused(site.dump("shop", "dumps"), ERROR_UNSUPPORTED, version);
        refused(site.import(), ERROR_UNSUPPORTED, version);
        assert_eq!(site.log(), ["keel-panel-pg version"; 2]);
    }
}

#[test]
fn an_import_restores_as_nobody_next_to_the_database_and_swaps_only_afterwards() {
    let site = Site::new("postgresql");
    site.sealed();
    assert_eq!(site.import().unwrap(), json!({}));
    let log = site.log();
    let name = log
        .iter()
        .find_map(|line| line.rsplit_once("--dbname="))
        .map(|(_, name)| name.to_owned())
        .unwrap();
    assert_eq!(
        log,
        [
            "keel-panel-pg version".to_owned(),
            "keel-panel-pg held".to_owned(),
            "keel-panel-pg sweep".to_owned(),
            "keel-panel-pg create".to_owned(),
            format!(
                "nobody pg_restore --format=custom --exit-on-error --no-owner --no-privileges --role=shop_owner --host=127.0.0.1 --port=5433 --username={name} {ADDRESS}{name}"
            ),
            "nobody grant".to_owned(),
            "keel-panel-pg swap".to_owned(),
            "keel-panel-pg sweep".to_owned(),
        ]
    );
    let of_shop = format!("keel.restore.{}.", key("shop"));
    assert!(name.starts_with(&of_shop), "{name}");
    let read = |name: &str| fs::read_to_string(site.dir.path().join(name)).unwrap();
    assert_eq!(read("restored"), "PGDMP");
    assert!(read("grant").contains("('shop''app', true), ('reader', false)"));

    site.import().unwrap();
    let again = site.log();
    assert!(!again.iter().any(|line| line.contains(&name)), "{again:?}");
}

#[test]
fn a_failed_restore_is_swept_away_never_swapped_in_and_never_shows_its_password() {
    let site = Site::new("postgresql");
    site.sealed();
    let long = "x".repeat(DETAIL_LIMIT - 10);
    for told in ["pg_restore: error: no right, ", long.as_str()] {
        site.write("broken", &format!("{told}."));
        let detail = refused(site.import(), ERROR_EXEC_FAILED, "a broken dump");
        assert_eq!(detail, format!("{told}.***"));
        let log = site.log();
        assert!(!log.iter().any(|line| line.contains("swap")), "{log:?}");
        assert_eq!(log.last().map(String::as_str), Some("keel-panel-pg sweep"));
    }
}

#[test]
fn a_starting_agent_sweeps_what_every_restore_left_and_passes_over_a_database_being_copied() {
    let site = Site::new("postgresql");
    let clear = || {
        tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap()
            .block_on(swept(&site.context))
    };
    let (first, second) = ("00112233445566aa", "00112233445566bb");
    let (shop, gone) = (key("shop"), key("gone"));
    site.write(
        "names",
        &format!(
            "blog\nkeel.replaced.{gone}.{second}\nkeel.restore.{gone}.{first}\nkeel.restore.{shop}.{first}\nkeel.restore.{shop}'.{first}\nkeel.restore.{shop}\nshop\n"
        ),
    );
    let tails = || {
        let path = site.dir.path().join("swept");
        let scripts = fs::read_to_string(&path).unwrap_or_default();
        fs::write(&path, "").unwrap();
        let tails: Vec<String> = scripts
            .lines()
            .filter_map(|line| line.split_once("^keel[.](restore|replaced)[.]"))
            .map(|(_, tail)| tail.trim_end_matches('\'').to_owned())
            .collect();
        tails
    };
    let tail = |key: &str, mark: &str| format!("{key}[.]{mark}$");
    let shop_copied = site
        .context
        .locks
        .objects([Object::PostgresDatabase("shop".to_owned())]);
    let copying = locks::held(&shop_copied, PATIENCE).unwrap();
    clear().unwrap();
    assert_eq!(tails(), [tail(&gone, first), tail(&gone, second)]);
    drop(copying);
    clear().unwrap();
    assert_eq!(
        tails(),
        [tail(&gone, first), tail(&gone, second), tail(&shop, first)]
    );
    assert!(locks::held(&shop_copied, PATIENCE).is_ok());

    fs::remove_file(site.dir.path().join("run/.s.PGSQL.5433")).unwrap();
    assert_eq!(clear().unwrap_err().key, ERROR_UNAVAILABLE);
}

#[test]
fn a_lock_another_session_keeps_is_told_as_a_busy_database() {
    let site = Site::new("postgresql");
    site.sealed();
    site.write(
        "locked",
        "ERROR:  canceling statement due to lock timeout\n",
    );
    let detail = refused(site.import(), ERROR_BUSY, "a held lock");
    assert!(detail.contains("stays as it was"), "{detail}");
    site.write("locked", "ERROR:  permission denied\n");
    refused(site.import(), ERROR_EXEC_FAILED, "another error");
}

#[test]
fn an_import_is_refused_by_its_seal_its_logins_and_the_room_before_a_copy_is_made() {
    let site = Site::new("postgresql");
    refused(site.import(), ERROR_IO, "no dump");
    site.sealed();
    site.write("dumps/keel-panel-1.dump", "PGDMQ");
    refused(site.import(), ERROR_POLICY, "a changed dump");
    site.sealed();
    let named = |login: &str| json!([{ "login": login, "write": false }]);
    for login in [String::new(), "a".repeat(64), "a\nb".to_owned()] {
        refused(
            site.import_with(SIZE, named(&login)),
            ERROR_ARGS,
            login.as_str(),
        );
    }
    let many: Vec<Value> = (0..1001)
        .map(|n| json!({ "login": format!("l{n}"), "write": false }))
        .collect();
    refused(
        site.import_with(SIZE, json!(many)),
        ERROR_ARGS,
        "too many logins",
    );
    assert_eq!(site.log().len(), 0);
    refused(
        site.import_with(u64::MAX, json!([])),
        ERROR_NO_SPACE,
        "a database larger than the disk",
    );
    let log = site.log();
    assert!(!log.iter().any(|line| line.contains("create")), "{log:?}");
    site.import_with(SIZE, named(&"a".repeat(63))).unwrap();
}
