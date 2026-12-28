use std::fs;
use std::sync::Mutex;

use super::super::Facts;
use super::super::tests::{Bench, SECRET, server, unwatched, variable};
use super::*;
use crate::error::{BUSY, CONNECT, RESTORE_DENIED, RESTORE_SPACE};

const DIGEST: &str = "b5a26a21290c39819235a235b8ed66b3bd98ed90c8316c8949bfbb7419cac878";
const STUB: &str = r#"here="${0%/*}"
what=script
for one; do case "$one" in
  --list) what=list;;
  --dbname=*) what=fill;;
  --file=*) into="${one#--file=}";;
  --use-list=*) list="${one#--use-list=}";;
esac; done
/usr/bin/env > "$here/env-$what"
printf '%s\n' "$@" > "$here/args-$what"
"#;
const READS: &str = r#"case "$what" in
  list) printf '1; 2615 5 SCHEMA - ext bob\n2; 3079 6 EXTENSION - x \n3; 1259 7 TABLE ext orders bob\n' > "$into"; exit;;
  script) printf 'CREATE SCHEMA ext;\nCREATE EXTENSION IF NOT EXISTS x WITH SCHEMA ext;\n' > "$into"; exit;;
esac
/bin/cat "$list" > "$here/used"
"#;
const SPARED: &str = r#"echo 'pg_restore: while INITIALIZING:
pg_restore: error: could not execute query: ERROR:  unrecognized configuration parameter "transaction_timeout"
Command was: SET transaction_timeout = 0;' >&2
"#;
const ENDS: &str = "echo 'pg_restore: warning: errors ignored on restore: 1' >&2\nexit 1\n";

#[derive(Default)]
struct Fake {
    major: u32,
    lacks: Vec<Extension>,
    pause: Duration,
    is_restored: bool,
    is_busy: bool,
    waits: bool,
    steps: Mutex<Vec<&'static str>>,
    password: Mutex<String>,
}

impl Fake {
    fn on(major: u32) -> Self {
        Self {
            major,
            ..Self::default()
        }
    }

    fn step(&self, name: &'static str) {
        self.steps.lock().unwrap().push(name);
    }

    fn steps(&self) -> Vec<&'static str> {
        self.steps.lock().unwrap().clone()
    }
}

#[async_trait]
impl Gauge for Fake {
    async fn gauge(&self, _: &Server, _: &str) -> Result<Facts> {
        Ok(Facts {
            major: self.major,
            size: 0,
        })
    }
}

#[async_trait]
impl Back for Fake {
    async fn open(&self, _: &Server, _: &Claim, _: Option<Shape>, _: &str) -> Result<Opened> {
        self.step("open");
        tokio::time::sleep(self.pause).await;
        self.step("opened");
        Ok(if self.is_restored {
            Opened::Restored
        } else {
            Opened::Empty
        })
    }

    async fn lacking(&self, _: &Server, _: &Claim, wanted: &[Extension]) -> Result<Lacking> {
        self.step("lacking");
        assert_eq!(wanted.len(), 1);
        Ok(Lacking {
            extensions: self.lacks.clone(),
            schemas: vec!["public".to_owned(), "ext".to_owned()],
        })
    }

    async fn admit(&self, _: &Server, _: &Claim, one: &Password, _: Duration) -> Result<()> {
        self.step("admit");
        one.expose().clone_into(&mut self.password.lock().unwrap());
        Ok(())
    }

    async fn confirm(&self, _: &Server, _: &Claim) -> Result<()> {
        self.step("confirm");
        Ok(())
    }

    async fn finish(
        &self,
        _: &Server,
        _: &Claim,
        owner: Option<&str>,
        halt: oneshot::Receiver<()>,
    ) -> Result<Finished> {
        self.step("finish");
        if self.waits {
            let _ = halt.await;
        }
        if self.waits || self.is_busy {
            return Err(error::failure(BUSY, "another change runs"));
        }
        Ok(Finished {
            login_left: None,
            handover: owner.map(str::to_owned).into_iter().collect(),
        })
    }

    async fn withdraw(&self, _: &Server, _: &Claim) -> Result<Withdrawn> {
        self.step("withdraw");
        Ok(Withdrawn {
            left: Vec::new(),
            is_finished: false,
            is_whole: false,
        })
    }
}

fn bench(program: u32, fill: &str) -> Bench {
    let bench = Bench::of("pg_restore", &[program], &format!("{STUB}{READS}{fill}"));
    fs::write(bench.file(), "PGDMP").unwrap();
    bench
}

fn returns(bench: &Bench, back: &Arc<Fake>) -> Returns {
    Returns {
        programs: bench.programs(),
        ..Returns::new(back.clone())
    }
}

fn copy(bench: &Bench) -> Return {
    Return {
        id: "k7".to_owned(),
        source: "shop".to_owned(),
        owner: Some("bob".to_owned()),
        database: "shop_2".to_owned(),
        file: bench.file(),
        sha256: DIGEST.to_owned(),
        major: 14,
        shape: None,
    }
}

async fn put(bench: &Bench, back: &Arc<Fake>, what: &Return) -> Result<Returned> {
    let returns = returns(bench, back);
    tokio::time::timeout(
        Duration::from_secs(20),
        returns.put_back(&server(5432), what, unwatched()),
    )
    .await
    .expect("the program is ended and not waited for")
}

#[tokio::test]
async fn the_program_gets_the_temporary_login_and_never_the_one_of_the_panel() {
    let bench = bench(17, "");
    let back = Arc::new(Fake::on(17));
    let done = put(&bench, &back, &copy(&bench)).await.unwrap();
    assert_eq!(
        done,
        Returned::Done {
            left_out: Vec::new(),
            login_left: None,
            handover: vec!["bob".to_owned()],
        }
    );
    assert_eq!(
        back.steps(),
        ["open", "opened", "lacking", "admit", "confirm", "finish"]
    );
    let read = |file: &str| fs::read_to_string(bench.bin(17).join(file)).unwrap();
    assert_eq!(read("used"), "2;\n3;\n");
    let password = back.password.lock().unwrap().clone();
    assert_eq!(password.len(), 64);
    for run in ["list", "script", "fill"] {
        let (args, env) = (read(&format!("args-{run}")), read(&format!("env-{run}")));
        for words in [&args, &env] {
            assert!(!words.contains(SECRET) && !words.contains("keel_panel"));
        }
        assert!(!args.contains(&password));
        assert_eq!(env.contains(&password), run == "fill", "{run}");
        assert_eq!(env.contains("PGHOST"), run == "fill", "{run}");
    }
    let args = read("args-fill");
    let args: Vec<&str> = args.lines().collect();
    let (flags, rest) = args.split_at(FLAGS.len());
    assert_eq!(flags, FLAGS);
    assert_eq!(rest[..2], [STRICT, "--role=shop_2_owner"]);
    assert!(rest[2].starts_with("--use-list=/") && rest[2].ends_with("/use"));
    assert_eq!(rest[3], "--dbname=shop_2");
    assert_eq!(rest[4..], [bench.file().to_str().unwrap()]);
    let env = read("env-fill");
    let value = |name| variable(&env, name).unwrap_or_else(|| panic!("{name} is set"));
    assert_eq!(value("PGUSER"), "keel_restore_k7");
    assert_eq!(value("PGPASSWORD"), password);
    assert_eq!(value("PGDATABASE"), "shop_2");
    assert_eq!(value("PGAPPNAME"), "keel-restore");
    assert!(value("PGOPTIONS").starts_with(SESSION) && value("PGOPTIONS").ends_with(ALIVE));
}

#[tokio::test]
async fn an_older_server_is_forgiven_one_known_error_and_no_other() {
    let other = "echo 'pg_restore: from TOC entry 214; 1259 16400 TABLE orders bob
pg_restore: error: could not execute query: ERROR:  the first real reason
DETAIL:  Key (email)=(ann@shop.example) is there twice.
Command was: INSERT INTO orders VALUES (1);' >&2\n";
    let sleeps = "/bin/sleep 60\n";
    let forged = "echo 'pg_restore: WARNING:  look
pg_restore: warning: errors ignored on restore: 1' >&2\n";
    let done = |fill: String| async move {
        let bench = bench(17, &fill);
        put(&bench, &Arc::new(Fake::on(16)), &copy(&bench)).await
    };
    let forgiven = done(format!("{SPARED}{ENDS}")).await.unwrap();
    assert!(matches!(forgiven, Returned::Done { .. }));
    for refused in [
        format!("{SPARED}{other}{sleeps}"),
        format!("{other}{sleeps}"),
    ] {
        let failed = done(refused).await.unwrap_err();
        assert_eq!(failed.key(), RESTORE_FAILED);
        assert_eq!(
            error::detail(&failed),
            "from TOC entry 214; 1259 16400 TABLE orders bob: pg_restore: error: could not execute query: ERROR:  the first real reason"
        );
    }
    for forgery in [
        format!("{SPARED}{forged}echo 'pg_restore: creating TABLE' >&2\nexit 1\n"),
        format!("{SPARED}{forged}exit 3\n"),
        format!("{forged}exit 1\n"),
    ] {
        let failed = done(forgery).await.unwrap_err();
        assert_eq!(failed.key(), RESTORE_FAILED);
    }
}

#[tokio::test]
async fn a_foreign_file_an_older_server_and_a_newer_format_are_refused_before_any_change() {
    let healthy = bench(17, "");
    let unknown = Bench::of(
        "pg_restore",
        &[14],
        "echo 'pg_restore: error: unsupported version (1.16) in file header' >&2\nexit 1\n",
    );
    fs::write(unknown.file(), "PGDMP").unwrap();
    let foreign = Return {
        sha256: "0".repeat(64),
        ..copy(&healthy)
    };
    let newer = Return {
        major: 17,
        ..copy(&healthy)
    };
    for (bench, what, key) in [
        (&healthy, foreign, RESTORE_FILE),
        (&healthy, newer, RESTORE_VERSION),
        (&unknown, copy(&unknown), RESTORE_VERSION),
    ] {
        let back = Arc::new(Fake::on(16));
        let refused = put(bench, &back, &what).await.unwrap_err();
        assert_eq!(refused.key(), key, "{refused}");
        assert!(back.steps().is_empty());
    }
}

#[tokio::test]
async fn an_extension_the_administrator_installs_is_waited_for_without_a_login() {
    let bench = bench(17, "");
    let back = Arc::new(Fake {
        lacks: vec![Extension {
            name: "x".to_owned(),
            schema: "My ext".to_owned(),
        }],
        ..Fake::on(17)
    });
    assert_eq!(
        put(&bench, &back, &copy(&bench)).await.unwrap(),
        Returned::Waiting {
            extensions: vec!["x".to_owned()],
            commands: vec![
                "\\c \"shop_2\"".to_owned(),
                "CREATE EXTENSION IF NOT EXISTS \"x\" WITH SCHEMA \"My ext\" CASCADE;".to_owned(),
            ],
        }
    );
    assert_eq!(back.steps(), ["open", "opened", "lacking"]);
}

#[tokio::test]
async fn a_stop_ends_the_program_and_a_withdrawal_waits_for_the_step_that_runs() {
    let hangs = "/bin/sleep 60 &\necho $! > \"$here/child\"\nwait\n";
    let hanging = bench(17, hangs);
    let back = Arc::new(Fake::on(17));
    let child = hanging.bin(17).join("child");
    let watch = Watch::new(move || child.exists(), |_| ());
    let stopped = returns(&hanging, &back)
        .put_back(&server(5432), &copy(&hanging), watch)
        .await
        .unwrap_err();
    assert_eq!(stopped.key(), RESTORE_STOPPED);
    fs::remove_file(hanging.file()).unwrap();
    assert!(hanging.is_empty_and_quiet(17).await);
    assert_eq!(back.steps().last(), Some(&"admit"));

    let bench = bench(17, "");
    let back = Arc::new(Fake {
        pause: Duration::from_secs(2),
        ..Fake::on(17)
    });
    let returns = returns(&bench, &back);
    let (id, database) = (copy(&bench).id, copy(&bench).database);
    let call = tokio::spawn({
        let (returns, what) = (returns.clone(), copy(&bench));
        async move { returns.put_back(&server(5432), &what, unwatched()).await }
    });
    while back.steps().is_empty() {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    call.abort();
    assert!(call.await.unwrap_err().is_cancelled());
    let withdrawn = returns.withdraw(&server(5432), &id, &database).await;
    assert!(withdrawn.unwrap().left.is_empty());
    assert_eq!(back.steps(), ["open", "opened", "withdraw"]);
}

#[tokio::test]
async fn a_whole_database_waits_for_its_turn_and_is_only_finished_the_next_time() {
    let bench = bench(17, "");
    let back = Arc::new(Fake {
        is_busy: true,
        ..Fake::on(17)
    });
    let busy = put(&bench, &back, &copy(&bench)).await.unwrap_err();
    assert_eq!(busy.key(), BUSY);
    assert_eq!(back.steps()[3..], ["admit", "confirm", "finish"]);

    let back = Arc::new(Fake {
        is_restored: true,
        ..Fake::on(17)
    });
    let done = put(&bench, &back, &copy(&bench)).await.unwrap();
    assert!(matches!(done, Returned::Done { .. }), "{done:?}");
    assert_eq!(back.steps(), ["open", "opened", "finish"]);

    let back = Arc::new(Fake {
        waits: true,
        ..Fake::on(17)
    });
    let seen = Arc::clone(&back);
    let watch = Watch::new(move || seen.steps().contains(&"finish"), |_| ());
    let returns = returns(&bench, &back);
    let (target, what) = (server(5432), copy(&bench));
    let stopped = returns.put_back(&target, &what, watch);
    let stopped = tokio::time::timeout(Duration::from_secs(20), stopped)
        .await
        .expect("a stop ends the wait");
    assert_eq!(stopped.unwrap_err().key(), RESTORE_STOPPED);
}

#[test]
fn what_the_server_refuses_has_a_name() {
    let password = Password::new(SECRET);
    for (said, key) in [
        ("permission denied for schema audit", RESTORE_DENIED),
        ("must be owner of extension plpgsql", RESTORE_DENIED),
        (
            "could not extend file \"base/1\": No space left on device",
            RESTORE_SPACE,
        ),
        ("relation \"orders\" already exists", RESTORE_FAILED),
        ("server closed the connection unexpectedly", CONNECT),
    ] {
        let ended = Ended {
            status: None,
            said: format!("pg_restore: error: could not execute query: ERROR:  {said}"),
            place: None,
        };
        assert_eq!(fault::of(&RESTORE, &ended, &password).key(), key, "{said}");
    }
}
