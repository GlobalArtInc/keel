use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::{MetadataExt, symlink};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use keel_host_agent::{Access, Agent, Failure, Operation, Policy};
use serde_json::{Value, json};
use tokio::sync::oneshot;

const PATIENCE: Duration = Duration::from_secs(30);
const WORK: &str = "probe.work";
const CLASS: &str = "probe";
const DELETE: &str = "host.user.delete";
const MARIADB: &str = "mariadb.exec";
const ALICE: &str = "keel-demo-alice";
const BOB: &str = "keel-demo-bob";
const GETENT: &str = "[ \"$1\" = passwd ] || exit 2\nfound=$(grep \"^$3:\" ROOT/passwd) || exit 2\necho \"getent $3\" >> ROOT/calls\necho \"$found\"\n";
const USERMOD: &str = "for last; do :; done\necho \"usermod $last\" >> ROOT/calls\n";
const USERDEL: &str = "for last; do :; done\necho \"userdel $last\" >> ROOT/calls\ngrep -v \"^$last:\" ROOT/passwd > ROOT/passwd.new\nmv ROOT/passwd.new ROOT/passwd\n";
const CLIENT: &str = "cat >> ROOT/calls\nprintf 'k\\nkeel-end\\n'\n";
const DUMP: &str = "for last; do :; done\n: > ROOT/dumping\nwhile [ ! -e ROOT/finish ]; do sleep 0.05; done\necho \"dumped $last\" >> ROOT/calls\necho '-- a dump'\n";

#[derive(Default)]
struct Events {
    seen: Mutex<Vec<String>>,
    changed: Condvar,
}

impl Events {
    fn record(&self, event: &str) {
        self.seen.lock().unwrap().push(event.to_owned());
        self.changed.notify_all();
    }

    fn until(&self, event: &str) {
        let (seen, waited) = self
            .changed
            .wait_timeout_while(self.seen.lock().unwrap(), PATIENCE, |seen| {
                !seen.iter().any(|known| known == event)
            })
            .unwrap();
        let seen = seen.clone();
        assert!(!waited.timed_out(), "no {event} in {seen:?}");
    }

    fn at(&self, event: &str) -> Option<usize> {
        let seen = self.seen.lock().unwrap();
        seen.iter().position(|known| known == event)
    }
}

fn work(events: &Arc<Events>) -> Operation {
    let asked = Arc::clone(events);
    let events = Arc::clone(events);
    Operation::new(WORK, CLASS, move |_, args| {
        let mark = args["mark"].as_str().unwrap();
        events.record(&format!("enter {mark}"));
        match args["end"].as_str() {
            Some("error") => return Err(Failure::new("host.error.io", "the work failed")),
            Some("panic") => panic!("the work panicked"),
            Some("open") => events.until(&format!("open {mark}")),
            _ => {}
        }
        events.record(&format!("leave {mark}"));
        Ok(json!({}))
    })
    .access(move |args| {
        let mark = args["mark"].as_str().unwrap();
        asked.record(&format!("ask {mark}"));
        let name = args["home"]
            .as_str()
            .ok_or_else(|| Failure::new("host.error.args", "no home is named"))?;
        Ok(Access::Home {
            root: "homes".to_owned(),
            name: name.to_owned(),
        })
    })
}

struct Pending(UnixStream);

impl Pending {
    fn answer(self) -> Value {
        let mut answer = String::new();
        BufReader::new(self.0).read_line(&mut answer).unwrap();
        serde_json::from_str(&answer).unwrap()
    }

    fn done(self) -> Value {
        let answer = self.answer();
        assert_eq!(answer["ok"], true, "{answer}");
        answer["data"].clone()
    }

    fn refused(self) -> String {
        let answer = self.answer();
        assert_eq!(answer["ok"], false, "{answer}");
        answer["error"]["key"].as_str().unwrap().to_owned()
    }
}

struct Site {
    dir: tempfile::TempDir,
    socket: PathBuf,
    events: Arc<Events>,
    runtime: Option<tokio::runtime::Runtime>,
    stop: Option<oneshot::Sender<()>>,
}

impl Site {
    fn start() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        for sub in ["www", "dumps", "bin", "spool"] {
            fs::create_dir(root.join(sub)).unwrap();
        }
        symlink(root.join("www"), root.join("homes")).unwrap();
        for home in [ALICE, BOB] {
            fs::create_dir(root.join("www").join(home)).unwrap();
        }
        for (name, body) in [
            ("getent", GETENT),
            ("usermod", USERMOD),
            ("userdel", USERDEL),
            ("mariadb", CLIENT),
            ("mariadb-dump", DUMP),
        ] {
            tool(root, name, body);
        }
        let policy = format!(
            "policy:\n  uid_range: {{ from: 4000000000, to: 4000000009 }}\n  file_roots: {{ www: {root}/www, dumps: {root}/dumps }}\n  exec_allow: [{{ mariadb: [{root}/bin/mariadb] }}, {{ mariadb-dump: [{root}/bin/mariadb-dump] }}]\n  products:\n    demo: {{ user_prefix: kd_, drop_in_prefix: keel-demo-, classes: {{ probe: {{ homes: www }} }} }}\n    dns: {{ drop_in_prefix: keel-dns- }}\n  tools: {{ getent: {root}/bin/getent, usermod: {root}/bin/usermod, userdel: {root}/bin/userdel, cron_spool: {root}/spool }}\n",
            root = root.display()
        );
        fs::write(root.join("agent.yaml"), policy).unwrap();
        let policy = Policy::load(&root.join("agent.yaml")).unwrap();
        let events = Arc::new(Events::default());
        let agent = Agent::new(
            policy,
            fs::metadata(root).unwrap().uid(),
            root.join("templates"),
        )
        .extend(vec![work(&events)], Vec::new())
        .unwrap();
        let socket = root.join("agent.sock");
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let bound = runtime.block_on(agent.bind(&socket)).unwrap();
        let (stop, stopped) = oneshot::channel();
        runtime.spawn(bound.serve(async {
            let _ = stopped.await;
        }));
        let site = Self {
            dir,
            socket,
            events,
            runtime: Some(runtime),
            stop: Some(stop),
        };
        site.homes(ALICE);
        site
    }

    fn homes(&self, alice: &str) {
        let root = self.dir.path();
        let homes = root.join("homes");
        let passwd = format!(
            "kd_alice:x:4000000000:4000000000::{homes}/{alice}:/usr/sbin/nologin\nkd_bob:x:4000000001:4000000001::{homes}/{BOB}:/usr/sbin/nologin\n",
            homes = homes.display()
        );
        fs::write(root.join("passwd.next"), passwd).unwrap();
        fs::rename(root.join("passwd.next"), root.join("passwd")).unwrap();
    }

    fn send(&self, product: &str, op: &str, args: Value) -> Pending {
        let request = json!({
            "id": 1,
            "op": op,
            "actor": { "login": "alice", "level": "user" },
            "request_id": "turns",
            "product": product,
            "args": args,
        });
        let mut stream = UnixStream::connect(&self.socket).unwrap();
        stream.set_read_timeout(Some(PATIENCE)).unwrap();
        stream.write_all(format!("{request}\n").as_bytes()).unwrap();
        Pending(stream)
    }

    fn demo(&self, op: &str, args: Value) -> Pending {
        self.send("demo", op, args)
    }

    fn working(&self, home: &str, mark: &str) -> Pending {
        let args = json!({ "home": home, "mark": mark, "end": "open" });
        let working = self.demo(WORK, args);
        self.events.until(&format!("enter {mark}"));
        working
    }

    fn open(&self, mark: &str) {
        self.events.record(&format!("open {mark}"));
    }

    fn calls(&self) -> Vec<String> {
        fs::read_to_string(self.dir.path().join("calls"))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    fn called(&self, call: &str) -> usize {
        self.calls().iter().filter(|line| *line == call).count()
    }

    fn eventually(&self, what: &str, done: impl Fn() -> bool) {
        let started = Instant::now();
        while !done() {
            assert!(started.elapsed() < PATIENCE, "{what}: {:?}", self.calls());
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

impl Drop for Site {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_background();
        }
    }
}

fn tool(root: &Path, name: &str, body: &str) {
    let source = root.join(name);
    let body = body.replace("ROOT", &root.display().to_string());
    fs::write(&source, format!("#!/bin/sh\n{body}")).unwrap();
    let installed = Command::new("install")
        .args(["-m", "755"])
        .arg(&source)
        .arg(root.join("bin").join(name))
        .status()
        .unwrap();
    assert!(installed.success(), "{name}");
}

#[test]
fn work_in_a_home_holds_back_the_same_home_and_nothing_else() {
    let site = Site::start();
    let first = site.working(ALICE, "first");
    let got = site.demo("host.user.get", json!({ "name": "kd_alice" }));
    assert_eq!(got.done()["name"], "kd_alice");

    let second = site.demo(WORK, json!({ "home": ALICE, "mark": "second" }));
    site.events.until("ask second");
    let other = site.demo(WORK, json!({ "home": BOB, "mark": "other" }));
    other.done();
    assert_eq!(site.events.at("enter second"), None);

    site.open("first");
    first.done();
    second.done();
    assert!(site.events.at("leave first") < site.events.at("enter second"));
}

#[test]
fn an_account_is_deleted_after_the_work_in_its_home_and_no_other_deletion_waits() {
    let site = Site::start();
    let working = site.working(ALICE, "work");
    let alice = site.demo(DELETE, json!({ "name": "kd_alice" }));
    site.eventually("the account is looked up", || {
        site.called("getent kd_alice") > 0
    });
    let bob = site.demo(DELETE, json!({ "name": "kd_bob" }));
    assert_eq!(bob.done(), json!({ "removed": true }));
    assert_eq!(site.called("usermod kd_alice"), 0);

    site.open("work");
    working.done();
    assert_eq!(alice.done(), json!({ "removed": true }));
    assert_eq!(site.called("userdel kd_alice"), 1);
}

#[test]
fn a_deletion_whose_account_moved_while_it_waited_waits_for_the_new_home_too() {
    let site = Site::start();
    let former = site.working(ALICE, "former");
    let present = site.working("keel-demo-moved", "present");
    let alice = site.demo(DELETE, json!({ "name": "kd_alice" }));
    site.eventually("the account is looked up", || {
        site.called("getent kd_alice") > 0
    });
    site.homes("keel-demo-moved");
    site.open("former");
    former.done();
    site.eventually("the account is looked up again", || {
        site.called("getent kd_alice") > 1
    });
    let bob = site.demo(DELETE, json!({ "name": "kd_bob" }));
    assert_eq!(bob.done(), json!({ "removed": true }));
    assert_eq!(site.called("usermod kd_alice"), 0);

    site.open("present");
    present.done();
    assert_eq!(alice.done(), json!({ "removed": true }));
}

#[test]
fn a_request_the_policy_or_its_arguments_refuse_does_not_wait_for_the_home() {
    let site = Site::start();
    let working = site.working(ALICE, "work");
    let refused = json!({ "home": ALICE, "mark": "refused" });
    let ungranted = site.send("dns", WORK, refused);
    assert_eq!(ungranted.refused(), "host.error.policy");
    let unnamed = site.demo(WORK, json!({ "mark": "refused" }));
    assert_eq!(unnamed.refused(), "host.error.args");
    let outside = site.demo(WORK, json!({ "home": "kd_alice", "mark": "refused" }));
    assert_eq!(outside.refused(), "host.error.policy");
    assert_eq!(site.events.at("enter refused"), None);
    site.open("work");
    working.done();
}

#[test]
fn a_home_is_free_again_after_an_error_and_after_a_panic() {
    let site = Site::start();
    for end in ["error", "panic"] {
        let failed = site.demo(WORK, json!({ "home": ALICE, "mark": end, "end": end }));
        assert_eq!(failed.refused(), "host.error.io", "{end}");
    }
    let nameless = site.demo(WORK, json!({ "home": ALICE }));
    assert_eq!(nameless.refused(), "host.error.io");
    let after = site.demo(WORK, json!({ "home": ALICE, "mark": "after" }));
    after.done();
}

#[test]
fn a_dump_of_mariadb_holds_back_the_removal_of_its_own_database_alone() {
    let site = Site::start();
    let dump = site.demo(
        MARIADB,
        json!({ "statement": "dump", "database": "kd_shop", "dest": { "root": "dumps", "name": "keel-demo-1.sql" } }),
    );
    site.eventually("the dump runs", || site.dir.path().join("dumping").exists());
    let listed = site.demo(MARIADB, json!({ "statement": "database.list" }));
    assert_eq!(listed.done(), json!({ "databases": [], "unassigned": [] }));

    let remove = |database: &str| {
        let args = json!({ "statement": "database.drop", "database": database });
        site.demo(MARIADB, args)
    };
    let shop = remove("kd_shop");
    remove("kd_blog").done();
    assert_eq!(site.called("DROP DATABASE IF EXISTS `kd_blog`;"), 1);
    assert_eq!(site.called("DROP DATABASE IF EXISTS `kd_shop`;"), 0);

    fs::write(site.dir.path().join("finish"), "").unwrap();
    assert_eq!(dump.done()["bytes"], 10);
    shop.done();
    let calls = site.calls();
    let at = |call: &str| calls.iter().position(|line| line == call).unwrap();
    assert!(at("dumped kd_shop") < at("DROP DATABASE IF EXISTS `kd_shop`;"));
}
