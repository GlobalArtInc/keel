use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::Shutdown;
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
const BRIEF: &str = "probe.work.brief";
const CLASS: &str = "probe";
const DELETE: &str = "host.user.delete";
const ALICE: &str = "keel-demo-alice";
const BOB: &str = "keel-demo-bob";
const GETENT: &str = "[ \"$1\" = passwd ] || exit 2\nfound=$(grep \"^$3:\" ROOT/passwd) || exit 2\necho \"getent $3\" >> ROOT/calls\nwhile [ -e ROOT/getent-waits ]; do sleep 0.05; done\necho \"$found\"\n";
const USERMOD: &str = "for last; do :; done\necho \"usermod $last\" >> ROOT/calls\n";
const USERDEL: &str = "for last; do :; done\necho \"userdel $last\" >> ROOT/calls\ngrep -v \"^$last:\" ROOT/passwd > ROOT/passwd.new\nmv ROOT/passwd.new ROOT/passwd\n";
const HOLD: &str = ": > ROOT/$copy-runs\nwhile [ ! -e ROOT/$copy-ends ]; do sleep 0.05; done\necho \"$copy $last\" >> ROOT/calls\n";
const CLIENT: &str = "for last; do :; done\ncase $last in\nkd_*) copy=import ;;\n*) cat >> ROOT/calls; printf 'k\\nkeel-end\\n'; exit 0 ;;\nesac\nHOLD";
const SETPRIV: &str = "while [ \"$1\" != -- ]; do shift; done\nshift\nexec \"$@\"\n";
const DUMP: &str = "for last; do :; done\ncopy=dump\nHOLDecho '-- a dump'\n";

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

fn work(name: &str, events: &Arc<Events>) -> Operation {
    let asked = Arc::clone(events);
    let events = Arc::clone(events);
    Operation::new(name, CLASS, move |_, args| {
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
        let maildir = args["maildir"].as_str();
        Ok(Access::Home {
            root: "homes".to_owned(),
            name: name.to_owned(),
            beside: maildir
                .map(|name| ("maildirs".to_owned(), name.to_owned()))
                .into_iter()
                .collect(),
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

    fn leave(self) {
        self.0.shutdown(Shutdown::Both).unwrap();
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
        Self::within(180)
    }

    fn within(answer_seconds: u64) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        for sub in ["www", "maildirs", "dumps", "bin", "spool"] {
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
            ("setpriv", SETPRIV),
        ] {
            tool(root, name, body);
        }
        let policy = format!(
            "policy:\n  uid_range: {{ from: 4000000000, to: 4000000009 }}\n  file_roots: {{ www: {root}/www, maildirs: {root}/maildirs, dumps: {root}/dumps }}\n  exec_allow: [{{ mariadb: [{root}/bin/mariadb] }}, {{ mariadb-dump: [{root}/bin/mariadb-dump] }}]\n  timeouts: {{ answer_seconds: {answer_seconds} }}\n  products:\n    demo: {{ user_prefix: kd_, drop_in_prefix: keel-demo-, classes: {{ probe: {{ homes: www, maildirs: maildirs }} }} }}\n    dns: {{ drop_in_prefix: keel-dns- }}\n  tools: {{ getent: {root}/bin/getent, usermod: {root}/bin/usermod, userdel: {root}/bin/userdel, setpriv: {root}/bin/setpriv, cron_spool: {root}/spool }}\n",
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
        .extend(
            vec![
                work(WORK, &events).answers_within(10 * PATIENCE),
                work(BRIEF, &events),
            ],
            Vec::new(),
        )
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
    let body = body
        .replace("HOLD", HOLD)
        .replace("ROOT", &root.display().to_string());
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
fn a_deletion_whose_caller_leaves_while_it_waits_for_the_new_home_is_never_done() {
    let site = Site::start();
    let former = site.working(ALICE, "former");
    let present = site.working("keel-demo-moved", "present");
    let left = site.demo(DELETE, json!({ "name": "kd_alice" }));
    site.eventually("the account is looked up", || {
        site.called("getent kd_alice") > 0
    });
    site.homes("keel-demo-moved");
    site.open("former");
    former.done();
    site.eventually("the new home is looked up", || {
        site.called("getent kd_alice") > 2
    });
    left.leave();
    let again = site.demo(DELETE, json!({ "name": "kd_alice" }));
    assert_eq!(site.called("usermod kd_alice"), 0);

    site.open("present");
    present.done();
    assert_eq!(again.done(), json!({ "removed": true }));
    assert_eq!(site.called("userdel kd_alice"), 1);
}

#[test]
fn a_deletion_that_begins_again_is_left_when_its_caller_has_ended_its_side() {
    let site = Site::start();
    let gate = site.dir.path().join("getent-waits");
    fs::write(&gate, "").unwrap();
    let left = site.demo(DELETE, json!({ "name": "kd_alice" }));
    left.0.shutdown(Shutdown::Write).unwrap();
    site.eventually("the account is looked up", || {
        site.called("getent kd_alice") > 0
    });
    site.homes("keel-demo-moved");
    fs::remove_file(gate).unwrap();
    let mut answer = String::new();
    let read = BufReader::new(left.0).read_line(&mut answer);
    assert_eq!(read.unwrap(), 0, "{answer}");
    assert_eq!(site.calls(), ["getent kd_alice"; 3]);

    let again = site.demo(DELETE, json!({ "name": "kd_alice" }));
    assert_eq!(again.done(), json!({ "removed": true }));
}

#[test]
fn what_gets_no_turn_within_the_limit_of_its_answer_is_busy_and_never_done() {
    let site = Site::within(3);
    let former = site.working(ALICE, "former");
    let present = site.working("keel-demo-moved", "present");
    let brief = site.demo(BRIEF, json!({ "home": ALICE, "mark": "brief" }));
    assert_eq!(brief.refused(), "host.error.busy");

    let alice = site.demo(DELETE, json!({ "name": "kd_alice" }));
    site.eventually("the account is looked up", || {
        site.called("getent kd_alice") > 0
    });
    site.homes("keel-demo-moved");
    site.open("former");
    former.done();
    assert_eq!(alice.refused(), "host.error.busy");

    site.open("present");
    present.done();
    let bob = site.demo(DELETE, json!({ "name": "kd_bob" }));
    assert_eq!(bob.done(), json!({ "removed": true }));
    assert_eq!(site.called("usermod kd_alice"), 0);
    assert_eq!(site.events.at("enter brief"), None);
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
    for outside in [
        json!({ "home": "kd_alice", "mark": "refused" }),
        json!({ "home": ALICE, "maildir": "m1", "mark": "refused" }),
    ] {
        assert_eq!(site.demo(WORK, outside).refused(), "host.error.policy");
    }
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
fn a_mailbox_is_removed_after_the_work_that_named_it_and_no_other_removal_waits() {
    let site = Site::start();
    let maildirs = site.dir.path().join("maildirs");
    for mailbox in ["keel-demo-m1", "keel-demo-m2"] {
        fs::create_dir_all(maildirs.join(mailbox).join("cur")).unwrap();
    }
    let args = json!({ "home": ALICE, "maildir": "keel-demo-m1", "mark": "work", "end": "open" });
    let working = site.demo(WORK, args);
    site.events.until("enter work");

    let remove = |mailbox: &str| {
        let dest = json!({ "root": "maildirs", "name": mailbox });
        site.demo("host.fs.remove", json!({ "dest": dest, "recursive": true }))
    };
    let named = remove("keel-demo-m1");
    let other = remove("keel-demo-m2");
    assert_eq!(other.done(), json!({ "removed": true }));
    assert!(maildirs.join("keel-demo-m1/cur").exists());

    site.open("work");
    working.done();
    assert_eq!(named.done(), json!({ "removed": true }));
    assert!(!maildirs.join("keel-demo-m1").exists());
}

#[test]
fn a_copy_of_mariadb_holds_back_the_creation_and_the_removal_of_its_own_database_alone() {
    let site = Site::start();
    let root = site.dir.path();
    let mariadb = |args: Value| site.demo("mariadb.exec", args);
    let place = json!({ "root": "dumps", "name": "keel-demo-1.sql" });
    for (copy, side) in [("dump", "dest"), ("import", "source")] {
        let args = json!({ "statement": copy, "database": "kd_shop", side: place });
        let copying = mariadb(args);
        site.eventually(copy, || root.join(format!("{copy}-runs")).exists());
        let listed = mariadb(json!({ "statement": "database.list" })).done();
        assert_eq!(listed, json!({ "databases": [], "unassigned": [] }));
        let absent = json!({ "dest": { "root": "www", "name": "keel-demo-none" } });
        let removed = site.demo("host.fs.remove", absent).done();
        assert_eq!(removed, json!({ "removed": false }));
        let elsewhere = json!({ "root": "www", "name": "keel-demo-1.sql" });
        let refused = json!({ "statement": copy, "database": "kd_shop", side: elsewhere });
        assert_eq!(mariadb(refused).refused(), "host.error.policy", "{copy}");

        let changed = ["database.create", "database.drop"]
            .map(|statement| mariadb(json!({ "statement": statement, "database": "kd_shop" })));
        mariadb(json!({ "statement": "database.drop", "database": "kd_blog" })).done();
        let changes = || {
            let calls = site.calls();
            let own = calls.iter().position(|line| line.contains("`kd_shop`"));
            (
                own,
                calls.iter().position(|line| line.ends_with(" kd_shop")),
            )
        };
        assert_eq!(changes(), (None, None), "{copy}");

        fs::write(root.join(format!("{copy}-ends")), "").unwrap();
        copying.done();
        for change in changed {
            change.done();
        }
        let (changed, copied) = changes();
        assert!(copied.is_some() && copied < changed, "{:?}", site.calls());
        fs::remove_file(root.join("calls")).unwrap();
    }
}
