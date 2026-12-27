use std::fs::{self, Permissions};
use std::io::Write;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use super::*;
use crate::api::Password;
use crate::error::{
    AUTH, BUSY, CONNECT, DENIED, DUMP_FAILED, DUMP_PROGRAM, NOT_FOUND, ROW_SECURITY, TLS,
};
use crate::testing::server_from;

const SECRET: &str = "hunter2-very-secret";
const WRITES: &str = "for last; do :; done\nprintf PGDMP > \"${last#--file=}\"\n";
const HANGS: &str = "/bin/sleep 60 &\necho $! > \"${0%/*}/child\"\n\
    for last; do :; done\nprintf PGDMP > \"${last#--file=}\"\nwait\n";

struct Known(u32);

#[async_trait]
impl Gauge for Known {
    async fn gauge(&self, _: &Server, _: &str) -> Result<Facts> {
        Ok(Facts {
            major: self.0,
            size: 0,
        })
    }
}

struct Bench {
    root: tempfile::TempDir,
}

impl Bench {
    fn with(majors: &[u32], body: &str) -> Self {
        let bench = Self {
            root: tempfile::tempdir().unwrap(),
        };
        for major in majors {
            let bin = bench.bin(*major);
            fs::create_dir_all(&bin).unwrap();
            let path = bin.join("pg_dump");
            let mut tee = Command::new("tee")
                .arg(&path)
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .spawn()
                .unwrap();
            let script = format!("#!/bin/sh\n{body}");
            let mut pipe = tee.stdin.take().unwrap();
            pipe.write_all(script.as_bytes()).unwrap();
            drop(pipe);
            assert!(tee.wait().unwrap().success());
            for part in [
                &path,
                &bin,
                &bench.root.path().join(major.to_string()),
                bench.root.path(),
            ] {
                fs::set_permissions(part, Permissions::from_mode(0o755)).unwrap();
            }
        }
        bench
    }

    fn bin(&self, major: u32) -> PathBuf {
        self.root.path().join(major.to_string()).join("bin")
    }

    fn into(&self) -> PathBuf {
        self.root.path().join("shop.dump")
    }

    fn dumps(&self, server: u32) -> Dumps {
        Dumps {
            programs: Programs {
                directory: self.root.path().to_owned(),
                owner: fs::metadata(self.root.path()).unwrap().uid(),
            },
            free: |_| Ok(u64::MAX),
            ..Dumps::new(Arc::new(Known(server)))
        }
    }

    async fn is_empty_and_quiet(&self, major: u32) -> bool {
        let child = fs::read_to_string(self.bin(major).join("child")).unwrap();
        for _ in 0..50 {
            let state = Command::new("ps")
                .args(["-o", "stat=", "-p", child.trim()])
                .output()
                .unwrap();
            let state = String::from_utf8_lossy(&state.stdout).trim().to_owned();
            if state.is_empty() || state.starts_with('Z') {
                return !self.into().exists();
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        false
    }
}

fn server(port: u16) -> Server {
    Server {
        kind: ServerKind::Postgresql,
        host: "127.0.0.1".to_owned(),
        port,
        socket: None,
        login: "keel_panel".to_owned(),
        password: Password::new(SECRET),
        maintenance_db: "postgres".to_owned(),
        tls: Tls::Off,
    }
}

fn unwatched() -> Watch {
    Watch::new(|| false, |_| ())
}

async fn dump(dumps: &Dumps, bench: &Bench) -> Result<Dumped> {
    dumps
        .dump(&server(5432), "shop", &bench.into(), unwatched())
        .await
}

#[test]
fn the_newest_program_only_its_owner_may_replace_is_taken() {
    let bench = Bench::with(&[9, 14, 17], "");
    let programs = bench.dumps(17).programs;
    assert_eq!(programs.newest().unwrap().major, 17);
    fs::set_permissions(bench.bin(17), Permissions::from_mode(0o775)).unwrap();
    assert_eq!(
        programs.newest().unwrap().path,
        bench.bin(14).join("pg_dump")
    );
    let foreign = Programs {
        owner: programs.owner + 1,
        ..programs
    };
    let refused = foreign.newest().unwrap_err();
    assert_eq!(refused.key(), DUMP_PROGRAM);
    assert!(refused.to_string().contains("belong to root"), "{refused}");
    let nothing = Programs {
        directory: bench.root.path().join("absent"),
        ..foreign
    };
    let missing = nothing.newest().unwrap_err();
    assert_eq!(missing.key(), DUMP_PROGRAM);
    assert!(
        missing.to_string().contains("postgresql-client"),
        "{missing}"
    );
}

#[tokio::test]
async fn a_newer_server_is_refused_before_the_program_runs() {
    let bench = Bench::with(&[17], "touch \"${0%/*}/ran\"\n");
    let refused = dump(&bench.dumps(18), &bench).await.unwrap_err();
    assert_eq!(refused.key(), DUMP_VERSION);
    let told = refused.to_string();
    assert!(told.contains("18") && told.contains("17"), "{told}");
    assert!(!bench.bin(17).join("ran").exists() && !bench.into().exists());
}

#[tokio::test]
async fn the_password_and_the_name_of_the_database_reach_the_program_by_its_environment_alone() {
    let body = format!(
        "/usr/bin/env > \"${{0%/*}}/env\"\nprintf '%s\\n' \"$@\" > \"${{0%/*}}/args\"\n{WRITES}"
    );
    let bench = Bench::with(&[17], &body);
    let secured = Server {
        host: "LocalHost".to_owned(),
        tls: Tls::Verify {
            ca: Some("a pasted CA".to_owned()),
        },
        ..server(6432)
    };
    let database = "postgres://elsewhere.example/x";
    let dumped = bench
        .dumps(17)
        .dump(&secured, database, &bench.into(), unwatched())
        .await
        .unwrap();
    assert_eq!(dumped.bytes, 5);
    assert_eq!(
        dumped.sha256,
        "b5a26a21290c39819235a235b8ed66b3bd98ed90c8316c8949bfbb7419cac878"
    );
    let mode = fs::metadata(bench.into()).unwrap().mode();
    assert_eq!(mode & 0o777, 0o600);
    let read = |file: &str| fs::read_to_string(bench.bin(17).join(file)).unwrap();
    let args = read("args");
    let into = format!("--file={}", bench.into().display());
    let mut expected = FLAGS.to_vec();
    expected.extend([ZSTD, into.as_str()]);
    assert_eq!(args.lines().collect::<Vec<_>>(), expected);
    let env = read("env");
    let value = |name: &str| {
        env.lines()
            .find_map(|line| line.strip_prefix(name)?.strip_prefix('='))
            .unwrap_or_else(|| panic!("{name} is set"))
    };
    assert_eq!(value("PGDATABASE"), database);
    assert_eq!(value("PGPASSWORD"), SECRET);
    assert_eq!(value("PGSSLMODE"), "verify-full");
    assert_eq!(value("PGPORT"), "6432");
    let addresses: Vec<IpAddr> = value("PGHOSTADDR")
        .split(',')
        .map(|address| address.parse().unwrap())
        .collect();
    assert!(addresses.iter().all(IpAddr::is_loopback), "{addresses:?}");
    assert_eq!(
        value("PGHOST"),
        vec!["localhost"; addresses.len()].join(",")
    );
    assert!(value("PGPASSFILE").starts_with(value("HOME")));
    assert!(!Path::new(value("HOME")).exists());
    let inherited = env.lines().find(|line| line.starts_with("CARGO"));
    assert_eq!(inherited, None);
}

#[tokio::test]
async fn a_build_without_zstd_and_an_old_one_pack_with_gzip() {
    let body = format!(
        "case \"$*\" in *zstd*) echo 'pg_dump: error: invalid compression specification: {WITHOUT_ZSTD} ZSTD' >&2; exit 1;; esac\n\
        printf '%s\\n' \"$@\" > \"${{0%/*}}/args\"\n{WRITES}"
    );
    for (major, packed) in [(16, true), (15, false)] {
        let bench = Bench::with(&[major], &body);
        dump(&bench.dumps(14), &bench).await.unwrap();
        let args = fs::read_to_string(bench.bin(major).join("args")).unwrap();
        assert_eq!(args.contains(GZIP), packed, "{args}");
    }
}

#[tokio::test]
async fn a_failed_dump_leaves_no_file_and_a_file_already_there_is_not_touched() {
    let body = format!("{WRITES}echo 'pg_dump: error: something broke' >&2\nexit 1\n");
    let bench = Bench::with(&[17], &body);
    let dumps = bench.dumps(17);
    let failed = dump(&dumps, &bench).await.unwrap_err();
    assert_eq!(failed.key(), DUMP_FAILED);
    assert!(failed.to_string().contains("something broke"), "{failed}");
    assert!(!bench.into().exists());
    fs::write(bench.into(), "earlier").unwrap();
    assert_eq!(dump(&dumps, &bench).await.unwrap_err().key(), INTERNAL);
    assert_eq!(fs::read_to_string(bench.into()).unwrap(), "earlier");
}

#[tokio::test]
async fn a_stop_the_time_the_space_and_a_lost_caller_end_the_whole_group_and_remove_the_file() {
    let bench = Bench::with(&[17], HANGS);
    let dumps = bench.dumps(17);
    let is_stopped = Arc::new(AtomicBool::new(false));
    let sign = Arc::clone(&is_stopped);
    let watch = Watch::new(
        move || is_stopped.load(Ordering::SeqCst),
        move |written| sign.store(written == 5, Ordering::SeqCst),
    );
    let stopped = dumps
        .dump(&server(5432), "shop", &bench.into(), watch)
        .await;
    assert_eq!(stopped.unwrap_err().key(), DUMP_STOPPED);
    assert!(bench.is_empty_and_quiet(17).await);

    let hurried = Dumps {
        base: Duration::from_secs(1),
        ..dumps.clone()
    };
    assert_eq!(dump(&hurried, &bench).await.unwrap_err().key(), TIMEOUT);
    assert!(bench.is_empty_and_quiet(17).await);

    let full = Dumps {
        free: |file| {
            let written = fs::metadata(file)?.len();
            Ok(if written == 0 { RESERVE } else { RESERVE - 1 })
        },
        ..dumps.clone()
    };
    assert_eq!(dump(&full, &bench).await.unwrap_err().key(), DUMP_SPACE);
    assert!(bench.is_empty_and_quiet(17).await);

    let lost = tokio::time::timeout(Duration::from_secs(1), dump(&dumps, &bench)).await;
    assert!(lost.is_err());
    assert!(bench.is_empty_and_quiet(17).await);
}

#[tokio::test]
async fn two_dumps_run_at_once_and_one_on_a_server() {
    let slots = Dumps::new(Arc::new(Known(17))).slots;
    let running = Arc::new(AtomicUsize::new(0));
    let peak = Arc::new(AtomicUsize::new(0));
    let first = slots.take(&server(1)).await.unwrap();
    let again = tokio::time::timeout(Duration::from_millis(50), slots.take(&server(1))).await;
    assert!(again.is_err());
    drop(first);
    let calls: Vec<_> = (1..=5)
        .map(|port| {
            let (slots, running, peak) =
                (Arc::clone(&slots), Arc::clone(&running), Arc::clone(&peak));
            tokio::spawn(async move {
                let _held = slots.take(&server(port)).await.unwrap();
                let now = running.fetch_add(1, Ordering::SeqCst) + 1;
                peak.fetch_max(now, Ordering::SeqCst);
                tokio::time::sleep(Duration::from_millis(50)).await;
                running.fetch_sub(1, Ordering::SeqCst);
            })
        })
        .collect();
    for call in calls {
        call.await.unwrap();
    }
    assert_eq!(peak.load(Ordering::SeqCst), 2);
    drop(slots.take(&server(9)).await.unwrap());
    assert_eq!(slots.servers.lock().unwrap().len(), 1);
}

#[test]
fn the_time_of_a_dump_grows_with_the_database_up_to_a_day() {
    assert_eq!(time_for(BASE, RATE - 1), BASE);
    assert_eq!(time_for(BASE, RATE), BASE + Duration::from_secs(1));
    assert_eq!(time_for(BASE, u64::MAX), LONGEST);
}

#[test]
fn the_words_of_the_program_choose_the_error_and_never_show_the_password() {
    let status = Command::new("false").status().unwrap();
    let password = Password::new(SECRET);
    let of = |said: &str| {
        let ended = Ended {
            status,
            said: said.to_owned(),
        };
        fault::of(&ended, &password)
    };
    let door = "connection to server at \"db.example\" (10.0.0.5), port 5432 failed:";
    for (said, key) in [
        ("query failed: ERROR:  permission denied for table orders".to_owned(), DENIED),
        ("could not open large object 16400: ERROR:  permission denied for large object 16400".to_owned(), DENIED),
        ("Dumping the contents of table \"notes\" failed: PQgetResult() failed.\npg_dump: detail: Error message from server: ERROR:  query would be affected by row-level security policy for table \"notes\"".to_owned(), ROW_SECURITY),
        ("aborting because of server version mismatch".to_owned(), DUMP_VERSION),
        ("could not write to file: No space left on device".to_owned(), DUMP_SPACE),
        ("query failed: ERROR:  could not write to file \"base/1\": No space left on device".to_owned(), DUMP_FAILED),
        ("query failed: ERROR:  canceling statement due to statement timeout".to_owned(), BUSY),
        ("query failed: server closed the connection unexpectedly".to_owned(), CONNECT),
        (format!("{door} Connection refused"), CONNECT),
        (format!("{door} FATAL:  password authentication failed for user \"x\""), AUTH),
        (format!("{door} FATAL:  permission denied for database \"shop\""), DENIED),
        (format!("{door} FATAL:  database \"shop\" does not exist"), NOT_FOUND),
        (format!("{door} SSL error: certificate verify failed"), TLS),
        ("something else".to_owned(), DUMP_FAILED),
    ] {
        let failed = of(&format!("pg_dump: warning: a remark\npg_dump: error: {said}"));
        assert_eq!(failed.key(), key, "{said}");
        let detail = error::detail(&failed);
        assert!(detail.starts_with("pg_dump: error: "), "{detail}");
    }
    let named = of("pg_dump: error: query failed: ERROR:  permission denied for table orders");
    assert!(named.to_string().contains("table orders"), "{named}");
    let leaking = of(&format!("pg_dump: error: {SECRET} is wrong"));
    assert!(!format!("{leaking} {leaking:?}").contains(SECRET));
    let long = error::detail(&of(&format!("{}the end", "x".repeat(5000))));
    assert_eq!(long.chars().count(), 1000);
    assert!(long.ends_with("the end"));
    assert!(of("").to_string().contains("said nothing"));
}

#[tokio::test]
#[ignore = "runs pg_dump against a live server with TLS"]
async fn the_program_itself_checks_the_chain_and_the_name_of_the_server() {
    let directory = std::env::var("KEEL_TEST_TLS_DIR").expect("the certificates are named");
    let live = server_from("KEEL_TEST_TLS_POSTGRES_URL", ServerKind::Postgresql)
        .expect("the server with TLS is named");
    let dumps = Dumps::new(Arc::new(Known(14)));
    let root = tempfile::tempdir().unwrap();
    let into = root.path().join("postgres.dump");
    for (host, roots, refused) in [
        ("localhost", Some("ca.pem"), None),
        ("127.0.0.1", Some("ca.pem"), Some(TLS)),
        ("localhost", Some("other.pem"), Some(TLS)),
        ("localhost", None, Some(TLS)),
    ] {
        let read = |file: &str| fs::read_to_string(Path::new(&directory).join(file)).unwrap();
        let secured = Server {
            host: host.to_owned(),
            tls: Tls::Verify {
                ca: roots.map(read),
            },
            ..live.clone()
        };
        let outcome = dumps.dump(&secured, "postgres", &into, unwatched()).await;
        let key = outcome.as_ref().err().map(KeelError::key);
        assert_eq!(key, refused, "{host} {roots:?}: {outcome:?}");
        assert_eq!(into.exists(), refused.is_none());
        if into.exists() {
            fs::remove_file(&into).unwrap();
        }
    }
}
