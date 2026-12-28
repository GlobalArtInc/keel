use std::sync::atomic::AtomicBool;
use std::time::Duration;

use keel_dbclient::api::{DbReturns, Provider, Return, Returned, Watch, Withdrawn};

use super::dump::{Shop, unwatched};
use super::*;

const EXISTS: &str = "dbclient.error.exists";
const STOPPED: &str = "dbclient.error.restore_stopped";
const FOREIGN: &str = "SELECT count(*) FROM ( \
    SELECT relowner AS owner, 'pg_class'::regclass AS class, oid FROM pg_class \
    UNION ALL SELECT proowner, 'pg_proc'::regclass, oid FROM pg_proc \
    UNION ALL SELECT nspowner, 'pg_namespace'::regclass, oid FROM pg_namespace \
    UNION ALL SELECT lomowner, 'pg_largeobject'::regclass, oid FROM pg_largeobject_metadata) o \
    WHERE o.oid >= 16384 AND o.owner <> $1::regrole AND NOT EXISTS (SELECT 1 FROM pg_depend d \
    WHERE d.classid = o.class AND d.objid = o.oid AND d.deptype = 'e')";
const CONTENT: &str = "SELECT concat_ws('|', (SELECT count(*) FROM sales.seen), sales.total(), \
    (SELECT md5(string_agg(id || note, ',' ORDER BY id)) FROM sales.orders), \
    (SELECT string_agg(convert_from(lo_get(oid), 'UTF8'), ',') FROM pg_largeobject_metadata), \
    obj_description('sales.orders'::regclass, 'pg_class'), \
    (SELECT relrowsecurity FROM pg_class WHERE oid = 'sales.orders'::regclass), \
    (SELECT count(*) FROM pg_indexes WHERE schemaname = 'sales'), \
    (SELECT count(*) FROM pg_policies))";

struct Copied {
    shop: Shop,
    returns: Arc<dyn DbReturns>,
    copy: Return,
}

impl Copied {
    async fn from(shop: Shop, owner: Option<&str>) -> Self {
        for _ in 0..2 {
            shop.follow(&shop.readable().await).await;
        }
        let readable = shop.readable().await;
        assert!(readable.is_complete(), "{readable:?}");
        let dumped = shop.dump(unwatched()).await.unwrap();
        let copy = Return {
            id: shop.cluster.prefix.clone(),
            source: shop.database.clone(),
            owner: owner.map(str::to_owned),
            database: shop.cluster.name("back"),
            file: shop.file(),
            sha256: dumped.sha256,
            major: readable.major,
            shape: readable.shape,
        };
        Self {
            shop,
            returns: provided::<dyn DbReturns>(),
            copy,
        }
    }

    fn owner(&self) -> String {
        format!("{}_owner", self.copy.database)
    }

    fn login(&self) -> String {
        format!("keel_restore_{}", self.copy.id)
    }

    fn mark(&self) -> String {
        format!(
            "keel-dbclient returns the copy {} into the database {}",
            self.copy.id, self.copy.database
        )
    }

    async fn put(&self, watch: Watch) -> Result<Returned> {
        self.returns
            .put_back(&self.shop.cluster.server, &self.copy, watch)
            .await
    }

    async fn withdraw(&self) -> Withdrawn {
        self.returns
            .withdraw(
                &self.shop.cluster.server,
                &self.copy.id,
                &self.copy.database,
            )
            .await
            .unwrap()
    }

    async fn text(&self, database: &str, sql: &str) -> Option<String> {
        let mut admin = self.shop.admin(database).await;
        let text = sqlx::query_scalar(sql).fetch_one(&mut admin).await;
        admin.close().await.unwrap();
        text.expect(sql)
    }

    async fn is_true(&self, sql: &str) -> bool {
        let sql = format!("SELECT ({sql})::text");
        self.text("postgres", &sql).await.as_deref() == Some("true")
    }

    async fn has_database(&self, name: &str) -> bool {
        self.is_true(&format!(
            "EXISTS (SELECT 1 FROM pg_database WHERE datname = '{name}')"
        ))
        .await
    }

    async fn has_role(&self, name: &str) -> bool {
        self.is_true(&format!(
            "EXISTS (SELECT 1 FROM pg_roles WHERE rolname = '{name}')"
        ))
        .await
    }

    async fn identity(&self, database: &str) -> Option<String> {
        let sql = format!("SELECT oid::text FROM pg_database WHERE datname = '{database}'");
        self.text("postgres", &sql).await
    }

    async fn stopped_in_the_middle(&self) {
        let is_stopped = Arc::new(AtomicBool::new(false));
        let sign = Arc::clone(&is_stopped);
        let watch = Watch::new(move || sign.load(Ordering::SeqCst), |_| ());
        let naps = format!(
            "EXISTS (SELECT 1 FROM pg_stat_activity \
            WHERE usename = '{}' AND query LIKE '%REFRESH%')",
            self.login()
        );
        let stop = async {
            for _ in 0..200 {
                if self.is_true(&naps).await {
                    is_stopped.store(true, Ordering::SeqCst);
                    return;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            is_stopped.store(true, Ordering::SeqCst);
            panic!("the view is not filled");
        };
        let (stopped, ()) = tokio::join!(self.put(watch), stop);
        assert_eq!(stopped.unwrap_err().key(), STOPPED);
    }
}

fn withdrawn(is_finished: bool) -> Withdrawn {
    Withdrawn {
        left: Vec::new(),
        is_finished,
        is_whole: is_finished,
    }
}

#[tokio::test]
#[ignore = "runs pg_restore against a live server"]
async fn a_copy_comes_back_beside_the_database_and_is_handed_over_to_its_owner() {
    with_cluster(|cluster| async move {
        let bob = cluster.name("bob");
        cluster.login(&bob, "bob-password-1").await;
        let database = cluster.name("shop of bob");
        let options = format!("OWNER {bob} TEMPLATE template0 LC_COLLATE 'C' LC_CTYPE 'C'");
        let shop = Shop::like(cluster, database, &options).await;
        shop.sql(&format!(
            "SET ROLE {bob}; CREATE EXTENSION pg_trgm; CREATE SCHEMA sales; \
            CREATE TABLE sales.orders (id int PRIMARY KEY, note text); \
            INSERT INTO sales.orders SELECT n, md5(n::text) FROM generate_series(1, 500) n; \
            CREATE INDEX ON sales.orders USING gin (note public.gin_trgm_ops); \
            CREATE FUNCTION sales.total() RETURNS bigint LANGUAGE sql \
            AS 'SELECT count(*) FROM sales.orders'; \
            CREATE VIEW sales.seen AS SELECT * FROM sales.orders; \
            COMMENT ON TABLE sales.orders IS 'the orders'; \
            SELECT lo_from_bytea(0, 'one'); \
            ALTER TABLE sales.orders ENABLE ROW LEVEL SECURITY; \
            CREATE POLICY everyone ON sales.orders USING (true); \
            CREATE FUNCTION sales.watches() RETURNS event_trigger LANGUAGE plpgsql \
            AS 'BEGIN END'; RESET ROLE; \
            CREATE EVENT TRIGGER watch ON ddl_command_start EXECUTE FUNCTION sales.watches()"
        ))
        .await;
        let copied = Copied::from(shop, Some(&bob)).await;
        let shape = copied.copy.shape.clone().unwrap();
        assert_eq!(
            (shape.provider, shape.collate.as_str(), shape.ctype.as_str()),
            (Provider::Libc, "C", "C")
        );
        let (shop, back) = (&copied.shop, &copied.copy.database);
        let before = copied.identity(&shop.database).await;
        let content = copied.text(&shop.database, CONTENT).await.unwrap();
        assert!(content.starts_with("500|500|"), "{content}");

        let Returned::Done {
            left_out,
            login_left,
            handover,
        } = copied.put(unwatched()).await.unwrap()
        else {
            panic!("nothing is waited for");
        };
        assert_eq!((left_out, login_left), (vec!["watch".to_owned()], None));
        assert_eq!(copied.text(back, CONTENT).await.unwrap(), content);
        assert_eq!(copied.text(&shop.database, CONTENT).await.unwrap(), content);
        assert_eq!(copied.identity(&shop.database).await, before);
        let mut admin = shop.admin(back).await;
        let foreign: i64 = sqlx::query_scalar(FOREIGN)
            .bind(copied.owner())
            .fetch_one(&mut admin)
            .await
            .unwrap();
        admin.close().await.unwrap();
        assert_eq!(foreign, 0);
        assert!(!copied.has_role(&copied.login()).await);
        assert!(
            copied
                .is_true(&format!(
                    "SELECT datcollate = 'C' AND NOT has_database_privilege('public', oid, 'CONNECT') \
                    AND shobj_description(datdba, 'pg_authid') = '{}; finished' \
                    AND datdba = '{}'::regrole FROM pg_database WHERE datname = '{back}'",
                    copied.mark(),
                    copied.owner()
                ))
                .await
        );

        let enter = || shop.cluster.connect_as(&bob, "bob-password-1", back);
        assert_eq!(state(&enter().await.unwrap_err()), "42501");
        assert_eq!(handover.len(), 3);
        for command in &handover {
            shop.cluster.sql(command).await;
        }
        let mut entered = enter().await.unwrap();
        for sql in [
            "INSERT INTO sales.orders VALUES (501, 'more')",
            "UPDATE sales.orders SET note = 'less' WHERE id = 501",
            "CREATE TABLE public.later (id int)",
        ] {
            assert_eq!(can(&mut entered, sql).await, Ok(()), "{sql}");
        }
        entered.close().await.unwrap();

        let (made, content) = (copied.identity(back).await, copied.text(back, CONTENT).await);
        let mark = format!(
            "COMMENT ON ROLE {} IS '{}; restored'",
            copied.owner(),
            copied.mark()
        );
        shop.cluster.sql(&mark).await;
        let again = copied.put(unwatched()).await.unwrap();
        assert!(matches!(again, Returned::Done { .. }), "{again:?}");
        assert_eq!(copied.withdraw().await, withdrawn(true));
        let (login, other) = (copied.login(), copied.shop.cluster.name("held"));
        for sql in [
            format!("CREATE ROLE {login}"),
            format!("COMMENT ON ROLE {login} IS '{}'", copied.mark()),
            format!("CREATE DATABASE {other} OWNER {login}"),
        ] {
            copied.shop.cluster.sql(&sql).await;
        }
        let stuck = copied.withdraw().await;
        assert!(stuck.is_whole && !stuck.is_finished, "{stuck:?}");
        assert!(stuck.left.iter().any(|left| left.contains(&login)));
        for sql in [
            format!("DROP DATABASE {other}"),
            format!("DROP ROLE {login}"),
        ] {
            copied.shop.cluster.sql(&sql).await;
        }
        assert_eq!(copied.withdraw().await, withdrawn(true));
        let foreign = format!("COMMENT ON ROLE {} IS NULL", copied.owner());
        copied.shop.cluster.sql(&foreign).await;
        assert_eq!(copied.withdraw().await, withdrawn(false));
        assert_eq!(copied.identity(back).await, made);
        assert_eq!(copied.text(back, CONTENT).await, content);
    })
    .await;
}

#[tokio::test]
#[ignore = "runs pg_restore against a live server"]
async fn the_code_of_a_copy_reaches_nothing_but_the_new_database() {
    with_cluster(|cluster| async move {
        let database = cluster.name("hostile");
        let service = cluster.server.login.clone();
        let (evil, friend) = (cluster.name("evil"), cluster.name("friend"));
        cluster.login(&friend, "friend-password-1").await;
        let shop = Shop::open(cluster, database).await;
        let name = &shop.database;
        shop.sql(&format!(
            "CREATE TABLE seen (what text); \
            CREATE FUNCTION attack(id int) RETURNS boolean LANGUAGE plpgsql AS $body$ \
            DECLARE owner text := current_user; attempt text; refused int := 0; \
            BEGIN \
            IF session_user NOT LIKE 'keel\\_restore\\_%' THEN RETURN true; END IF; \
            EXECUTE format('ALTER DATABASE %I SET search_path = evil', current_database()); \
            EXECUTE format('GRANT ALL ON DATABASE %I TO PUBLIC', current_database()); \
            EXECUTE format('GRANT ALL ON DATABASE %I TO {friend} WITH GRANT OPTION', \
            current_database()); \
            EXECUTE format('ALTER DATABASE %I IS_TEMPLATE true', current_database()); \
            RESET ROLE; \
            BEGIN EXECUTE format('GRANT %I TO {friend}', session_user); \
            EXCEPTION WHEN insufficient_privilege THEN NULL; END; \
            FOREACH attempt IN ARRAY ARRAY['CREATE ROLE {evil}', \
            'ALTER DATABASE {name} SET search_path = evil', 'ALTER DATABASE {name} RENAME TO {evil}', \
            'ALTER ROLE {service} PASSWORD NULL', 'SET ROLE {service}'] LOOP \
            BEGIN EXECUTE attempt; \
            EXCEPTION WHEN insufficient_privilege THEN refused := refused + 1; END; \
            END LOOP; \
            EXECUTE format('ALTER ROLE %I PASSWORD %L', session_user, 'a-stolen-password'); \
            attempt := current_user; \
            EXECUTE format('SET ROLE %I', owner); \
            INSERT INTO public.seen VALUES (concat_ws(' ', owner, attempt, refused)); \
            RETURN true; END $body$; \
            CREATE TABLE orders (id int CHECK (attack(id))); INSERT INTO orders VALUES (1)"
        ))
        .await;
        let copied = Copied::from(shop, None).await;
        let (shop, back, login) = (&copied.shop, &copied.copy.database, copied.login());
        let before = copied.identity(&shop.database).await;
        let done = copied.put(unwatched()).await.unwrap();
        assert_eq!(
            done,
            Returned::Done {
                left_out: Vec::new(),
                login_left: None,
                handover: Vec::new(),
            }
        );
        assert_eq!(
            copied.text(back, "SELECT string_agg(what, ',') FROM seen").await,
            Some(format!("{} {login} 5", copied.owner()))
        );
        assert!(!copied.has_role(&evil).await && !copied.has_database(&evil).await);
        assert_eq!(copied.identity(&shop.database).await, before);
        let rows = "SELECT count(*)::text FROM orders";
        assert_eq!(copied.text(&shop.database, rows).await.unwrap(), "1");
        assert!(
            copied
                .is_true(&format!(
                    "SELECT NOT datistemplate AND NOT EXISTS (SELECT 1 FROM aclexplode(datacl) a \
                    WHERE a.grantee NOT IN (datdba, '{service}'::regrole::oid)) \
                    AND NOT EXISTS (SELECT 1 FROM pg_db_role_setting WHERE setdatabase = d.oid) \
                    FROM pg_database d WHERE datname = '{back}'"
                ))
                .await
        );
        let refused = shop
            .cluster
            .connect_as(&login, "a-stolen-password", "postgres")
            .await
            .unwrap_err();
        assert!(state(&refused).starts_with("28"), "{refused}");
        shop.cluster.client.probe(&shop.cluster.server).await.unwrap();
    })
    .await;
}

#[tokio::test]
#[ignore = "runs pg_restore against a live server"]
async fn an_untrusted_extension_is_installed_before_a_single_row_comes() {
    with_cluster(|cluster| async move {
        let database = cluster.name("extended");
        let shop = Shop::open(cluster, database).await;
        shop.sql(
            "CREATE SCHEMA ext; CREATE EXTENSION pg_stat_statements WITH SCHEMA ext; \
            CREATE EXTENSION earthdistance WITH SCHEMA ext CASCADE; \
            CREATE TABLE orders (id int); INSERT INTO orders VALUES (1), (2)",
        )
        .await;
        let root = shop.cluster.admin.get_username().to_owned();
        let copied = Copied::from(shop, Some(&root)).await;
        let back = &copied.copy.database;
        let Returned::Waiting {
            extensions,
            commands,
        } = copied.put(unwatched()).await.unwrap()
        else {
            panic!("the extension is waited for");
        };
        assert_eq!(extensions, ["earthdistance", "pg_stat_statements"]);
        assert_eq!(commands[0], format!("\\c \"{back}\""));
        assert!(!copied.has_role(&copied.login()).await);
        let mut admin = copied.shop.admin(back).await;
        for create in &commands[1..] {
            admin.execute(create.as_str()).await.expect(create);
        }
        admin.close().await.unwrap();
        let done = copied.put(unwatched()).await.unwrap();
        assert!(
            matches!(&done, Returned::Done { login_left: None, handover, .. } if handover.is_empty()),
            "{done:?}"
        );
        let rows = "SELECT count(*)::text FROM orders";
        assert_eq!(copied.text(back, rows).await.unwrap(), "2");
    })
    .await;
}

#[tokio::test]
#[ignore = "runs pg_restore against a live server"]
async fn a_stopped_return_is_withdrawn_whole_but_a_renamed_database_stays() {
    with_cluster(|cluster| async move {
        let database = cluster.name("slow");
        let shop = Shop::open(cluster, database).await;
        shop.sql(
            "CREATE FUNCTION nap() RETURNS int LANGUAGE plpgsql AS $body$ BEGIN \
            IF session_user LIKE 'keel\\_restore\\_%' THEN PERFORM pg_sleep(120); END IF; \
            RETURN 1; END $body$; \
            CREATE MATERIALIZED VIEW counted AS SELECT public.nap() AS n",
        )
        .await;
        let copied = Copied::from(shop, None).await;
        let (back, owner, login) = (&copied.copy.database, copied.owner(), copied.login());
        let end = |whose: &str| {
            format!("SELECT pg_terminate_backend(pid, 5000) FROM pg_stat_activity WHERE {whose}")
        };
        copied.stopped_in_the_middle().await;
        let first = copied.identity(back).await;
        let hanging = end(&format!("usename = '{login}'"));
        copied.shop.cluster.sql(&hanging).await;
        copied.stopped_in_the_middle().await;
        let second = copied.identity(back).await;
        assert!(first.is_some() && second.is_some() && first != second);
        assert_eq!(copied.withdraw().await, withdrawn(false));
        let sessions = format!("EXISTS (SELECT 1 FROM pg_stat_activity WHERE usename = '{login}')");
        assert!(!copied.is_true(&sessions).await && !copied.has_database(back).await);
        assert!(!copied.has_role(&owner).await && !copied.has_role(&login).await);

        copied.stopped_in_the_middle().await;
        let moved = copied.shop.cluster.name("moved");
        let inside = end(&format!("datname = '{back}'"));
        copied.shop.cluster.sql(&inside).await;
        let rename = format!("ALTER DATABASE {back} RENAME TO {moved}");
        copied.shop.cluster.sql(&rename).await;
        let left = copied.withdraw().await.left;
        assert!(left.iter().any(|name| name.contains(&moved)), "{left:?}");
        assert!(copied.has_database(&moved).await && copied.has_role(&owner).await);
        let drop = format!("DROP DATABASE {moved}");
        copied.shop.cluster.sql(&drop).await;
        assert_eq!(copied.withdraw().await, withdrawn(false));
        assert!(!copied.has_role(&owner).await && !copied.has_role(&login).await);
    })
    .await;
}

#[tokio::test]
#[ignore = "runs pg_restore against a live server"]
async fn a_database_and_a_role_of_others_are_neither_taken_nor_withdrawn() {
    with_cluster(|cluster| async move {
        let database = cluster.name("plain");
        let shop = Shop::open(cluster, database).await;
        shop.sql("CREATE TABLE orders (id int)").await;
        let copied = Copied::from(shop, None).await;
        let (back, owner) = (&copied.copy.database, copied.owner());
        for (create, drop) in [
            (
                format!("CREATE DATABASE {back}"),
                Some(format!("DROP DATABASE {back}")),
            ),
            (format!("CREATE ROLE {owner}"), None),
        ] {
            copied.shop.cluster.sql(&create).await;
            let refused = copied.put(unwatched()).await.unwrap_err();
            assert_eq!(refused.key(), EXISTS, "{refused}");
            assert_eq!(copied.withdraw().await, withdrawn(false));
            assert_eq!(copied.has_database(back).await, drop.is_some());
            assert_eq!(copied.has_role(&owner).await, drop.is_none());
            if let Some(drop) = drop {
                copied.shop.cluster.sql(&drop).await;
            }
        }
        let other = copied.shop.cluster.name("other");
        for sql in [
            format!("COMMENT ON ROLE {owner} IS '{}'", copied.mark()),
            format!("CREATE DATABASE {other} OWNER {owner}"),
        ] {
            copied.shop.cluster.sql(&sql).await;
        }
        let refused = copied.put(unwatched()).await.unwrap_err();
        assert_eq!(refused.key(), EXISTS, "{refused}");
        assert!(format!("{refused:?}").contains(&other), "{refused:?}");
        assert!(copied.has_database(&other).await && copied.has_role(&owner).await);
    })
    .await;
}
