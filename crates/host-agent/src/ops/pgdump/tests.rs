use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::Path;

use serde_json::{Value, json};

use super::{Dump, Import, dump, import, room};
use crate::ops::{Call, parse, seal};
use crate::policy::Policy;
use crate::protocol::{
    ERROR_EXEC_FAILED, ERROR_IO, ERROR_NO_SPACE, ERROR_NOT_FOUND, ERROR_POLICY, ERROR_UNAVAILABLE,
    Failure,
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
  *data_directory*) printf ' held\n' >> ROOT/log; cat ROOT/held;;
  *'CREATE ROLE'*) printf ' create\n' >> ROOT/log;;
  *'SET ROLE'*) printf ' grant\n' >> ROOT/log; printf '%s\n' "$input" > ROOT/grant;;
  *'BEGIN;'*) printf ' swap\n' >> ROOT/log;;
  *) printf ' sweep\n' >> ROOT/log;;
esac
"#;
const PG_DUMP: &str = r#"#!/bin/sh
printf ' pg_dump %s\n' "$*" >> ROOT/log
printf 'PGDMP'
"#;
const PG_RESTORE: &str = r#"#!/bin/sh
printf ' pg_restore %s\n' "$*" >> ROOT/log
cat > ROOT/restored
if [ -e ROOT/broken ]; then echo "pg_restore: error: no right, $PGPASSWORD" >&2; exit 1; fi
"#;
const ADDRESS: &str = "--no-password --dbname=";

struct Site {
    dir: tempfile::TempDir,
    policy: Policy,
}

impl Site {
    fn new(allowed: &str) -> Self {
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
        fs::write(dir.path().join("held"), format!("16400|t|{root}\n")).unwrap();
        let policy = Policy::parse(&format!(
            "policy:\n  file_roots: {{ dumps: {root}/dumps, notes: {root}/notes }}\n  software: {{ allow: [{allowed}] }}\n  products:\n    panel: {{ drop_in_prefix: keel-panel- }}\n  tools: {{ setpriv: {root}/bin/setpriv, postgresql_bin: {root}/bin, postgresql_socket: {root}/run }}\n"
        ))
        .unwrap();
        Self { dir, policy }
    }

    fn call<T>(&self, run: impl FnOnce(&Call<'_>) -> T) -> T {
        let compiled = BTreeMap::new();
        run(&Call {
            policy: &self.policy,
            admitted: fs::metadata(self.dir.path()).unwrap().uid(),
            templates: Path::new("/nonexistent"),
            compiled: &compiled,
            product: self.policy.product("panel").unwrap(),
            naming: self.policy.naming("panel").unwrap(),
            product_id: "panel",
        })
    }

    fn dump(&self, database: &str, root: &str) -> Result<Value, Failure> {
        let args: Dump = parse(&json!({
            "database": database,
            "dest": { "root": root, "name": "keel-panel-1.dump" },
        }))?;
        self.call(|call| dump(call, args))
    }

    fn import(&self) -> Result<Value, Failure> {
        let args: Import = parse(&json!({
            "database": "shop",
            "source": { "root": "dumps", "name": "keel-panel-1.dump" },
            "access": [{ "login": "shop'app", "write": true }, { "login": "reader", "write": false }],
        }))?;
        self.call(|call| import(call, args))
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
    assert_eq!(site.dump("shop", "dumps").unwrap(), json!({ "bytes": 5 }));
    assert_eq!(
        site.log(),
        [
            "keel-panel-pg sweep".to_owned(),
            "keel-panel-pg held".to_owned(),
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

    site.write("held", "16400|f|/tmp\n");
    refused(site.dump("shop", "dumps"), ERROR_POLICY, "another owner");
    site.write("held", "");
    refused(site.dump("shop", "dumps"), ERROR_NOT_FOUND, "no database");
    assert!(!site.log().iter().any(|line| line.contains("pg_dump")));

    fs::remove_file(site.dir.path().join("run/.s.PGSQL.5433")).unwrap();
    refused(site.dump("shop", "dumps"), ERROR_UNAVAILABLE, "no socket");
    assert!(!site.dir.path().join("dumps/keel-panel-1.dump").exists());
}

#[test]
fn an_import_restores_as_nobody_next_to_the_database_and_swaps_only_afterwards() {
    let site = Site::new("postgresql");
    site.sealed();
    assert_eq!(site.import().unwrap(), json!({}));
    assert_eq!(
        site.log(),
        [
            "keel-panel-pg sweep".to_owned(),
            "keel-panel-pg held".to_owned(),
            "keel-panel-pg create".to_owned(),
            format!(
                "nobody pg_restore --format=custom --exit-on-error --no-owner --no-privileges --role=shop_owner --host=127.0.0.1 --port=5433 --username=keel.restore.16400 {ADDRESS}keel.restore.16400"
            ),
            "nobody grant".to_owned(),
            "keel-panel-pg swap".to_owned(),
            "keel-panel-pg sweep".to_owned(),
        ]
    );
    let read = |name: &str| fs::read_to_string(site.dir.path().join(name)).unwrap();
    assert_eq!(read("restored"), "PGDMP");
    assert!(read("grant").contains("('shop''app', true), ('reader', false)"));
}

#[test]
fn a_failed_restore_is_swept_away_and_never_swapped_in() {
    let site = Site::new("postgresql");
    site.sealed();
    site.write("broken", "");
    let detail = refused(site.import(), ERROR_EXEC_FAILED, "a broken dump");
    assert_eq!(detail, "pg_restore: error: no right, ***");
    let log = site.log();
    assert!(!log.iter().any(|line| line.contains("swap")), "{log:?}");
    assert_eq!(log.last().map(String::as_str), Some("keel-panel-pg sweep"));
}

#[test]
fn a_dump_the_agent_did_not_seal_or_the_disk_cannot_hold_twice_is_not_restored() {
    let site = Site::new("postgresql");
    refused(site.import(), ERROR_IO, "no dump");
    site.sealed();
    site.write("dumps/keel-panel-1.dump", "PGDMQ");
    refused(site.import(), ERROR_POLICY, "a changed dump");
    assert_eq!(site.log().len(), 0);
    refused(
        room(site.dir.path(), u64::MAX).map(|()| json!({})),
        ERROR_NO_SPACE,
        "a dump larger than the disk",
    );
}
