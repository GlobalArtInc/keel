use std::path::PathBuf;

use keel_kernel::backup::{BackupError, FileKey, Plan, Restore, Site, Unfinished};
use keel_kernel::config::Config;
use keel_kernel::loader::{Frozen, Graph, Sections};
use keel_kernel::secret::Key;
use keel_kernel::{Composition, Storage};
use keel_sdk::prelude::*;
use keel_sdk::{Registrar, migrator};
use keel_testkit::TestDatabase;
use sea_orm::ConnectionTrait;
use tempfile::TempDir;

const FIRST: &str = "CreateBinderPage1789300000000";
const PAGES: &str =
    "SELECT concat_ws(' ', id, title, cover_id, length, on_disk) FROM binder_page ORDER BY id";
const LEDGER: &str = "SELECT name FROM keel_migration_binder ORDER BY name";
const SCHEMAS: &str = "SELECT nspname::text FROM pg_namespace WHERE nspname LIKE 'keel%'";

static MIGRATIONS: migrator::Migrations =
    migrator::embed!("$CARGO_MANIFEST_DIR/tests/kernel/modules/binder/migrations")
        .table("keel_migration_binder");

static BINDER: ModuleDef = ModuleDef {
    id: "binder",
    version: "1.0.0",
    sdk: keel_sdk::VERSION,
    requires: &[],
    migrations: Some(&MIGRATIONS),
    init,
};

fn init(r: &mut Registrar) -> Result<()> {
    r.contribute(
        BackupSource::new("binder.pages", |_| async { Ok(()) }).forget("binder_page", "on_disk"),
    );
    Ok(())
}

struct Panel {
    database: TestDatabase,
    storage: Storage,
    config: Config,
    graph: Graph,
    frozen: Frozen,
    archive: PathBuf,
    dir: TempDir,
}

async fn panel_with_an_archive_of_the_first_migration() -> Panel {
    let database = TestDatabase::create().await;
    let storage = database.storage().await;
    let dir = tempfile::tempdir().unwrap();
    let mut config = database.config();
    config.data_dir = dir.path().join("lib");
    config.file = dir.path().join("etc/config.yaml");
    std::fs::create_dir_all(dir.path().join("etc")).unwrap();
    std::fs::write(&config.file, "listen: 127.0.0.1:0\n").unwrap();
    let graph = Composition::new()
        .module(&BINDER)
        .key(Key::generate().unwrap())
        .sections(Sections::new(&config.file, config.sections.clone()))
        .data_dir(config.data_dir.clone())
        .resolve()
        .unwrap();
    let frozen = graph.init().unwrap().freeze().unwrap();

    storage.migrate().await.unwrap();
    let db = storage.db();
    MIGRATIONS.apply_through(db, Some(FIRST)).await.unwrap();
    db.execute_unprepared(
        "INSERT INTO binder_page (id, title) VALUES ('a', 'old'), ('b', 'older')",
    )
    .await
    .unwrap();
    let archive = dir.path().join("old.tar.zst");
    Site::new(frozen.graph(), frozen.registry())
        .create(db, &archive, None)
        .await
        .unwrap();

    graph.migrate(&storage).await.unwrap();
    db.execute_unprepared(
        "TRUNCATE binder_page; \
         INSERT INTO binder_cover (id) VALUES ('red'); \
         INSERT INTO binder_page (id, title, cover_id, on_disk) VALUES ('c', 'present', 'red', true)",
    )
    .await
    .unwrap();
    Panel {
        database,
        storage,
        config,
        graph,
        frozen,
        archive,
        dir,
    }
}

impl Panel {
    async fn restore(&self, spoil: Option<&str>) -> Result<(), BackupError> {
        let restore = Restore::open(&self.archive, &self.config.data_dir).unwrap();
        if let Some(table) = spoil {
            let backups = std::fs::read_dir(self.config.data_dir.join("backups")).unwrap();
            let staging = backups.map(|entry| entry.unwrap().path()).next().unwrap();
            let file = staging.join("db").join(format!("{table}.copy"));
            assert!(file.exists(), "{}", file.display());
            std::fs::write(file, "a row of something else\n").unwrap();
        }
        let site = Site::new(self.frozen.graph(), self.frozen.registry());
        let wide = self.graph.init().unwrap();
        let ledgers = restore.ledgers().unwrap();
        let plan = Plan::new(&ledgers, &self.graph, site.contributions(), &wide).unwrap();
        let outcome = restore
            .database(&self.config, &self.storage, &plan, FileKey::Absent)
            .await;
        restore.close().unwrap();
        outcome.map(drop)
    }

    async fn finish(self) {
        self.storage.close().await.unwrap();
        drop(self.dir);
        self.database.finish().await;
    }
}

#[tokio::test]
async fn an_archive_of_an_earlier_schema_is_migrated_with_its_rows_in_it() {
    let panel = panel_with_an_archive_of_the_first_migration().await;
    panel.restore(None).await.unwrap();

    let database = &panel.database;
    assert_eq!(
        database.rows(PAGES).await,
        ["a old plain 3 f", "b older plain 5 f"],
        "the later migration fills its columns and the one of this server's disk is reset after it"
    );
    assert_eq!(
        database.rows("SELECT id FROM binder_cover").await,
        ["plain"]
    );
    assert_eq!(
        database.rows(LEDGER).await,
        ["AddBinderCover1789400000000", FIRST]
    );
    assert_eq!(database.rows(SCHEMAS).await, ["keel"]);
    panel.finish().await;
}

#[tokio::test]
async fn a_restore_that_fails_leaves_the_database_it_found() {
    let panel = panel_with_an_archive_of_the_first_migration().await;
    let database = &panel.database;
    let ledger = database.rows(LEDGER).await;

    let error = panel.restore(Some("binder_page")).await.unwrap_err();
    assert!(error.to_string().contains("copy binder_page in"), "{error}");
    assert_eq!(database.rows(PAGES).await, ["c present red 0 t"]);
    assert_eq!(database.rows(LEDGER).await, ledger);
    assert_eq!(database.rows(SCHEMAS).await, ["keel"]);
    panel.finish().await;
}

#[tokio::test]
async fn the_mark_of_a_restore_tells_the_former_database_from_the_one_in_its_place() {
    let panel = panel_with_an_archive_of_the_first_migration().await;
    let (data_dir, db) = (&panel.config.data_dir, panel.storage.db());
    for (spoil, is_new) in [(Some("binder_page"), false), (None, true)] {
        let base = Unfinished::base_of(db).await.unwrap();
        Unfinished::begin(data_dir, &panel.archive, base).unwrap();
        assert_eq!(panel.restore(spoil).await.is_ok(), is_new);
        let told = Unfinished::told(data_dir, db).await.unwrap().unwrap();
        assert_eq!(told.is_database_new, is_new);
    }
    panel.finish().await;
}

#[tokio::test]
async fn a_start_removes_what_a_restore_that_was_cut_off_had_loaded() {
    let database = TestDatabase::create().await;
    let storage = database.storage().await;
    storage
        .db()
        .execute_unprepared(
            "CREATE SCHEMA keel_restore; CREATE TABLE keel_restore.keel_kv (key TEXT)",
        )
        .await
        .unwrap();
    storage.migrate().await.unwrap();
    assert_eq!(database.rows(SCHEMAS).await, ["keel"]);
    storage.close().await.unwrap();
    database.finish().await;
}
