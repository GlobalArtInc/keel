use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use keel_dbclient::api::{DbDumps, Dumped, Lack, LargeObjects, Readable, Remedy, Watch};
use sha2::{Digest, Sha256};

use super::*;

const PROGRAMS: &str = "KEEL_TEST_POSTGRESQL_BIN";
const DENIED: &str = "dbclient.error.denied";
const EXTENSION: &str = "CREATE EXTENSION pg_stat_statements; \
    CREATE TABLE member (id int); CREATE TABLE settings (id int); \
    ALTER EXTENSION pg_stat_statements ADD TABLE member; \
    ALTER EXTENSION pg_stat_statements ADD TABLE settings; \
    UPDATE pg_extension SET extconfig = ARRAY['settings'::regclass::oid], \
    extcondition = ARRAY[''] WHERE extname = 'pg_stat_statements'";

pub(super) struct Shop {
    pub(super) cluster: Cluster,
    pub(super) database: String,
    dumps: Arc<dyn DbDumps>,
    dir: tempfile::TempDir,
}

impl Shop {
    pub(super) async fn open(cluster: Cluster, database: String) -> Self {
        Self::like(cluster, database, "").await
    }

    pub(super) async fn like(cluster: Cluster, database: String, options: &str) -> Self {
        cluster
            .sql(&format!("CREATE DATABASE \"{database}\" {options}"))
            .await;
        Self {
            cluster,
            database,
            dumps: provided::<dyn DbDumps>(),
            dir: tempfile::tempdir().unwrap(),
        }
    }

    pub(super) async fn admin(&self, database: &str) -> PgConnection {
        let options = self.cluster.admin.clone().database(database);
        PgConnection::connect_with(&options).await.unwrap()
    }

    pub(super) async fn sql(&self, sql: &str) {
        let mut admin = self.admin(&self.database).await;
        admin.execute(sql).await.expect(sql);
        admin.close().await.unwrap();
    }

    pub(super) async fn readable(&self) -> Readable {
        let Cluster { client, server, .. } = &self.cluster;
        client.readable(server, &self.database).await.unwrap()
    }

    pub(super) async fn follow(&self, readable: &Readable) -> Vec<Remedy> {
        let remedies = readable.remedies();
        for remedy in &remedies {
            if let Remedy::Command { sql, .. } = remedy {
                self.sql(sql).await;
            }
        }
        remedies
    }

    pub(super) fn file(&self) -> PathBuf {
        self.dir.path().join("shop.dump")
    }

    pub(super) async fn dump(&self, watch: Watch) -> Result<Dumped> {
        self.dumps
            .dump(&self.cluster.server, &self.database, &self.file(), watch)
            .await
    }

    async fn refused(&self) -> KeelError {
        let refused = self.dump(unwatched()).await.unwrap_err();
        assert!(!self.file().exists());
        refused
    }
}

pub(super) fn unwatched() -> Watch {
    Watch::new(|| false, |_| ())
}

fn restore(cluster: &Cluster, args: &[&str]) -> String {
    let programs = std::env::var_os(PROGRAMS).expect("the PostgreSQL programs are named");
    let output = Command::new(Path::new(&programs).join("pg_restore"))
        .args(args)
        .env("PGHOST", cluster.admin.get_host())
        .env("PGPORT", cluster.admin.get_port().to_string())
        .env("PGUSER", cluster.admin.get_username())
        .env("PGPASSWORD", "keel")
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&output.stderr);
    let is_known = said.matches("pg_restore: error: ").count() == 1
        && said.contains("Command was: SET transaction_timeout = 0;");
    assert!(output.status.success() || is_known, "{said}");
    String::from_utf8(output.stdout).unwrap()
}

fn is_running(into: &Path) -> bool {
    let file = format!("--file={}", into.display());
    std::fs::read_dir("/proc")
        .unwrap()
        .filter_map(|entry| std::fs::read(entry.ok()?.path().join("cmdline")).ok())
        .any(|line| {
            line.split(|byte| *byte == 0)
                .any(|arg| arg == file.as_bytes())
        })
}

async fn eventually(what: &str, is_met: impl Fn() -> bool) {
    let started = Instant::now();
    while !is_met() {
        assert!(started.elapsed() < Duration::from_secs(20), "{what}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

#[tokio::test]
#[ignore = "runs pg_dump against a live server"]
async fn the_commands_of_the_answer_open_the_database_and_the_dump_restores_the_same_rows() {
    with_cluster(|cluster| async move {
        let database = cluster.name("shop host=nowhere.example");
        let shop = Shop::open(cluster, database).await;
        shop.sql(
            "CREATE TABLE orders (id int PRIMARY KEY, note text); \
            INSERT INTO orders SELECT n, md5(n::text) FROM generate_series(1, 5000) n; \
            CREATE SEQUENCE numbers; \
            CREATE SCHEMA hidden; CREATE TABLE hidden.notes (id int)",
        )
        .await;
        shop.sql(EXTENSION).await;
        let name = &shop.database;
        shop.sql(&format!(
            "REVOKE CONNECT ON DATABASE \"{name}\" FROM PUBLIC"
        ))
        .await;

        let outside = shop.readable().await;
        assert!(!outside.connect && !outside.is_complete());
        assert_eq!(shop.refused().await.key(), DENIED);
        assert_eq!(shop.follow(&outside).await.len(), 1);

        let inside = shop.readable().await;
        assert_eq!(
            i64::from(inside.major),
            i64::from(shop.cluster.version().await / 10_000)
        );
        assert!(inside.connect && inside.size_bytes.unwrap() > 0);
        assert_eq!(inside.tables.count, 3);
        assert_eq!(
            inside.tables.names,
            ["hidden.notes", "public.orders", "public.settings"]
        );
        assert_eq!(inside.sequences.names, ["public.numbers"]);
        assert_eq!(inside.schemas.names, ["hidden"]);
        assert_eq!(inside.guarded.count, 0);
        assert_eq!(inside.untrusted_extensions, ["pg_stat_statements"]);
        assert!(inside.large_objects.is_empty());
        let refused = shop.refused().await;
        assert_eq!(refused.key(), DENIED, "{refused}");
        assert!(
            refused.to_string().contains("permission denied for"),
            "{refused}"
        );

        shop.follow(&inside).await;
        let whole = shop.readable().await;
        assert!(
            whole.is_complete() && whole.remedies().is_empty(),
            "{whole:?}"
        );
        let dumped = shop.dump(unwatched()).await.unwrap();
        let held = std::fs::read(shop.file()).unwrap();
        assert_eq!(dumped.bytes, held.len() as u64);
        let digest: String = Sha256::digest(&held)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        assert_eq!(dumped.sha256, digest);

        let into = shop.file().display().to_string();
        let listed = restore(&shop.cluster, &["--list", &into]);
        for table in ["public orders", "hidden notes", "public settings"] {
            assert!(listed.contains(&format!("TABLE DATA {table} ")), "{listed}");
        }
        assert!(!listed.contains("public member"), "{listed}");
        let back = shop.cluster.name("back");
        shop.sql(&format!("CREATE DATABASE \"{back}\"")).await;
        let dbname = format!("--dbname={back}");
        restore(
            &shop.cluster,
            &["--no-owner", "--table=orders", &dbname, &into],
        );
        let mut sums = BTreeSet::new();
        for database in [&shop.database, &back] {
            let mut admin = shop.admin(database).await;
            let sum: String = sqlx::query_scalar(
                "SELECT count(*) || md5(string_agg(id || note, ',' ORDER BY id)) FROM orders",
            )
            .fetch_one(&mut admin)
            .await
            .unwrap();
            admin.close().await.unwrap();
            sums.insert(sum);
        }
        assert_eq!(sums.len(), 1, "{sums:?}");
        assert!(sums.first().unwrap().starts_with("5000"), "{sums:?}");
    })
    .await;
}

#[tokio::test]
#[ignore = "runs pg_dump against a live server"]
async fn the_rights_on_the_named_objects_alone_are_enough_for_a_dump() {
    with_cluster(|cluster| async move {
        let database = cluster.name("named");
        let shop = Shop::open(cluster, database).await;
        shop.sql(
            "CREATE TABLE orders (id serial PRIMARY KEY, note text); \
            INSERT INTO orders (note) VALUES ('one'); \
            CREATE VIEW seen AS SELECT * FROM orders; \
            CREATE MATERIALIZED VIEW counted AS SELECT count(*) FROM orders; \
            CREATE TABLE parts (id int) PARTITION BY RANGE (id); \
            CREATE TABLE part PARTITION OF parts DEFAULT; INSERT INTO parts VALUES (1); \
            CREATE SCHEMA hidden; \
            CREATE TABLE hidden.\"odd name\" (id int GENERATED ALWAYS AS IDENTITY)",
        )
        .await;
        shop.sql(EXTENSION).await;
        let lacking = shop.readable().await;
        let login = &shop.cluster.server.login;
        shop.sql(&format!(
            "GRANT SELECT ON {} TO {login}; GRANT SELECT ON SEQUENCE {} TO {login}; \
            GRANT USAGE ON SCHEMA {} TO {login}",
            lacking.tables.names.join(", "),
            lacking.sequences.names.join(", "),
            lacking.schemas.names.join(", ")
        ))
        .await;
        let whole = shop.readable().await;
        assert!(whole.is_complete(), "{whole:?}");
        shop.dump(unwatched()).await.unwrap();
    })
    .await;
}

#[tokio::test]
#[ignore = "runs pg_dump against a live server"]
async fn row_security_is_told_before_the_dump_and_refuses_it() {
    with_cluster(|cluster| async move {
        let database = cluster.name("rows");
        let shop = Shop::open(cluster, database).await;
        shop.sql(
            "CREATE TABLE notes (id int); INSERT INTO notes VALUES (1); \
            ALTER TABLE notes ENABLE ROW LEVEL SECURITY; \
            CREATE TABLE parts (id int) PARTITION BY RANGE (id); \
            CREATE TABLE part PARTITION OF parts DEFAULT; INSERT INTO parts VALUES (1); \
            ALTER TABLE parts ENABLE ROW LEVEL SECURITY",
        )
        .await;
        shop.follow(&shop.readable().await).await;
        shop.sql(&format!(
            "ALTER ROLE {} NOBYPASSRLS",
            shop.cluster.server.login
        ))
        .await;
        let guarded = shop.readable().await;
        assert_eq!(guarded.tables.count, 0);
        assert_eq!((guarded.guarded.count, guarded.is_complete()), (1, false));
        assert_eq!(guarded.guarded.names, ["public.notes"]);
        let refused = shop.refused().await;
        assert_eq!(refused.key(), "dbclient.error.row_security", "{refused}");
        assert!(refused.to_string().contains("notes"), "{refused}");
        shop.follow(&guarded).await;
        assert!(shop.readable().await.is_complete());
        shop.dump(unwatched()).await.unwrap();
    })
    .await;
}

#[tokio::test]
#[ignore = "runs pg_dump against a live server"]
async fn a_large_object_is_reached_through_its_owner_unless_the_owner_is_privileged() {
    with_cluster(|cluster| async move {
        let [plain, creator, member, maker] =
            ["a_plain", "b_creator", "c_member", "d_maker"].map(|role| cluster.name(role));
        let database = cluster.name("objects");
        cluster.login(&plain, "made-by-the-panel-1").await;
        let shop = Shop::open(cluster, database).await;
        shop.sql(&format!(
            "CREATE ROLE {creator} CREATEROLE; CREATE ROLE {member}; \
            CREATE ROLE {maker} CREATEDB; \
            GRANT {creator} TO {member}; ALTER DATABASE {} OWNER TO {plain}; \
            SET ROLE {plain}; SELECT lo_from_bytea(0, 'one'), lo_from_bytea(0, 'two'); \
            SET ROLE {creator}; SELECT lo_from_bytea(0, 'three'); \
            SET ROLE {member}; SELECT lo_from_bytea(0, 'four'); \
            SET ROLE {maker}; SELECT lo_from_bytea(0, 'six'); \
            RESET ROLE; SELECT lo_from_bytea(0, 'five')",
            shop.database
        ))
        .await;
        let held = |owner: &str, count, grantable| LargeObjects {
            owner: owner.to_owned(),
            count,
            grantable,
        };
        let root = shop.cluster.admin.get_username().to_owned();
        let readable = shop.readable().await;
        let mut found = readable.large_objects.clone();
        found.sort_by(|one, other| one.owner.cmp(&other.owner));
        assert_eq!(
            found,
            [
                held(&plain, 2, true),
                held(&creator, 1, false),
                held(&member, 1, false),
                held(&maker, 1, false),
                held(&root, 1, false),
            ]
        );
        let remedies = shop.follow(&readable).await;
        let by_hand = |names: &str| Remedy::ByHand {
            lack: Lack::LargeObjects,
            names: vec![names.to_owned()],
        };
        for owner in [&creator, &member, &maker, &root] {
            assert!(remedies.contains(&by_hand(owner)), "{remedies:?}");
        }
        assert_eq!(shop.readable().await.large_objects.len(), 4);
        assert_eq!(shop.refused().await.key(), DENIED);
        shop.sql(&format!(
            "SELECT lo_unlink(oid) FROM pg_largeobject_metadata \
            WHERE lomowner <> '{plain}'::regrole"
        ))
        .await;
        shop.dump(unwatched()).await.unwrap();
    })
    .await;
}

#[tokio::test]
#[ignore = "runs pg_dump against a live server"]
async fn a_stop_and_a_lost_caller_leave_neither_a_file_nor_a_process() {
    with_cluster(|cluster| async move {
        let database = cluster.name("stopped");
        let shop = Shop::open(cluster, database).await;
        shop.sql("CREATE TABLE orders (id int); GRANT SELECT ON orders TO PUBLIC")
            .await;
        let mut holder = shop.admin(&shop.database).await;
        holder
            .execute("BEGIN; LOCK TABLE orders IN ACCESS EXCLUSIVE MODE")
            .await
            .unwrap();
        let into = shop.file();
        let is_stopped = Arc::new(AtomicBool::new(false));
        let sign = Arc::clone(&is_stopped);
        let watch = Watch::new(move || sign.load(Ordering::SeqCst), |_| ());
        let stop = async {
            eventually("the dump starts", || is_running(&into)).await;
            assert!(into.exists());
            is_stopped.store(true, Ordering::SeqCst);
        };
        let (stopped, ()) = tokio::join!(shop.dump(watch), stop);
        assert_eq!(stopped.unwrap_err().key(), "dbclient.error.dump_stopped");
        assert!(!into.exists() && !is_running(&into));

        tokio::select! {
            ended = shop.dump(unwatched()) => panic!("{ended:?}"),
            () = eventually("the dump starts", || is_running(&into)) => (),
        }
        eventually("nothing is left", || !into.exists() && !is_running(&into)).await;
        holder.close().await.unwrap();
    })
    .await;
}
