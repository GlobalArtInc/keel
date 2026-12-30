use std::cell::{Cell, RefCell};
use std::fs::{self, Permissions};
use std::os::unix::fs::{PermissionsExt, symlink};
use std::process::Command;

use keel::sdk::serde_json;
use tempfile::TempDir;

use super::*;
use crate::tasks::TASKS_MAX;
use crate::tasks::tests::{FIRST, SECOND, task};

const LISTS: &str = "var/lib/keel-schedule/accounts";
const SPOOL: &str = "var/spool/cron/crontabs";
const SECRET: &str = "hunter2";
pub(crate) const UID: u32 = 100_001;

type Leave<'a> = &'a dyn Fn(&AgentAccount) -> Result<(), AgentOpError>;

pub(crate) struct Host {
    pub(crate) base: TempDir,
    pub(crate) policy: Value,
    pub(crate) server: Server,
    pub(crate) clock: Arc<Mutex<DateTime<Utc>>>,
    pub(crate) up: Cell<Duration>,
    pub(crate) jobs: Jobs,
    pub(crate) uid: Cell<u32>,
    pub(crate) is_the_agent: Cell<bool>,
}

#[derive(Default)]
pub(crate) struct Jobs {
    clock: Arc<Mutex<DateTime<Utc>>>,
    pub(crate) started: RefCell<Vec<AgentJob>>,
    pub(crate) states: RefCell<BTreeMap<String, JobState>>,
    pub(crate) refusal: RefCell<Option<(&'static str, bool)>>,
    pub(crate) output: RefCell<String>,
}

impl AgentJobs for Jobs {
    fn start(&self, job: &AgentJob) -> Result<JobState, AgentOpError> {
        let state = JobState::new(JobPhase::Running, *held(&self.clock));
        let refusal = *self.refusal.borrow();
        if refusal.is_none_or(|(_, is_left)| is_left) {
            let mut states = self.states.borrow_mut();
            states.insert(job.id.clone(), state.clone());
        }
        if let Some((key, _)) = refusal {
            return Err(AgentOpError::new(key, "it did not start"));
        }
        self.started.borrow_mut().push(job.clone());
        Ok(state)
    }

    fn state(&self, id: &str) -> Result<JobState, AgentOpError> {
        let state = self.states.borrow().get(id).cloned();
        state.ok_or_else(|| AgentOpError::new(ERROR_NOT_FOUND, "no such job"))
    }

    fn log(&self, _: &str, _: usize) -> Result<String, AgentOpError> {
        Ok(self.output.borrow().clone())
    }

    fn cancel(&self, id: &str) -> Result<JobState, AgentOpError> {
        let state = self.state(id)?;
        if state.phase == JobPhase::Running {
            self.end(id, JobPhase::Cancelled, None);
        }
        self.state(id)
    }

    fn forget(&self, id: &str) -> Result<(), AgentOpError> {
        if self.state(id)?.phase == JobPhase::Running {
            return Err(AgentOpError::new(ERROR_BUSY, "it runs"));
        }
        self.states.borrow_mut().remove(id);
        Ok(())
    }
}

impl Jobs {
    pub(crate) fn end(&self, id: &str, phase: JobPhase, reason: Option<&str>) {
        let mut states = self.states.borrow_mut();
        let state = states.get_mut(id).unwrap();
        state.phase = phase;
        state.reason = reason.map(str::to_owned);
        state.ended_at = Some(*held(&self.clock));
    }
}

impl AgentScope for Host {
    fn product(&self) -> &str {
        PRODUCT
    }

    fn policy(&self) -> &Value {
        &self.policy
    }

    fn resolve(&self, _: &str, _: &str) -> Result<PathBuf, AgentOpError> {
        Err(AgentOpError::new(ERROR_POLICY, "there are no roots"))
    }

    fn caller_uid(&self) -> u32 {
        990
    }

    fn system_root(&self) -> &Path {
        self.base.path()
    }

    fn account(&self, name: &str) -> Result<AgentAccount, AgentOpError> {
        match name {
            "astray" => Err(AgentOpError::new(ERROR_POLICY, "its home lies elsewhere")),
            "root" => Err(AgentOpError::new(ERROR_POLICY, "root is not of a product")),
            "gone" => Err(AgentOpError::new(ERROR_NOT_FOUND, "gone is not there")),
            "lost" => Err(AgentOpError::new(ERROR_IO, "passwd is not read")),
            name => Ok(AgentAccount::new(
                name,
                self.uid.get(),
                format!("/home/{name}"),
            )),
        }
    }

    fn has_account(&self, name: &str) -> Result<bool, AgentOpError> {
        Ok(name == "astray")
    }

    fn caller(&self) -> AgentCaller {
        if self.is_the_agent.get() {
            AgentCaller::Agent
        } else {
            AgentCaller::Kernel
        }
    }

    fn jobs(&self) -> &dyn AgentJobs {
        &self.jobs
    }
}

impl Host {
    pub(crate) fn new() -> Self {
        let base = tempfile::tempdir().unwrap();
        for folder in ["var/lib", SPOOL] {
            fs::create_dir_all(base.path().join(folder)).unwrap();
        }
        let clock = Arc::new(Mutex::new(Utc::now()));
        let told = clock.clone();
        let jobs = Jobs {
            clock: clock.clone(),
            ..Jobs::default()
        };
        Self {
            server: Server::at(base.path(), move || *held(&told)),
            base,
            policy: json!({}),
            clock,
            up: Cell::default(),
            jobs,
            uid: Cell::new(UID),
            is_the_agent: Cell::new(false),
        }
    }

    pub(crate) fn file(&self, name: &str) -> PathBuf {
        self.base.path().join(LISTS).join(name)
    }

    fn crontab(&self, name: &str, text: &str) {
        fs::write(self.base.path().join(SPOOL).join(name), text).unwrap();
    }

    fn mode(&self, path: &str) -> u32 {
        let meta = fs::symlink_metadata(self.base.path().join(path)).unwrap();
        meta.permissions().mode() & 0o7777
    }

    pub(crate) fn call(&self, name: &str, args: Value) -> Result<Value, AgentOpError> {
        let ops = self.server.ops();
        let op = ops.iter().find(|op| op.name() == name).unwrap();
        op.run(self, args)
    }

    pub(crate) fn put(
        &self,
        account: &str,
        over: Option<&str>,
        tasks: &[Value],
    ) -> Result<String, String> {
        self.put_as(account, over, tasks, false)
    }

    pub(crate) fn put_as(
        &self,
        account: &str,
        over: Option<&str>,
        tasks: &[Value],
        is_closed: bool,
    ) -> Result<String, String> {
        let args = json!({ "account": account, "over": over, "closed": is_closed, "tasks": tasks });
        match self.call(PUT, args) {
            Ok(put) => Ok(put["fingerprint"].as_str().unwrap_or("none").to_owned()),
            Err(error) => Err(error.to_string()),
        }
    }

    fn look(&self, after: Option<&str>) -> Value {
        self.call(LOOK, json!({ "after": after })).unwrap()
    }

    pub(crate) fn seen(&self, account: &str) -> Value {
        let page = self.look(None);
        let accounts = page["accounts"].as_array().unwrap();
        let seen = accounts.iter().find(|seen| seen["account"] == account);
        seen.cloned().unwrap_or_default()
    }
}

fn fifo(path: &Path) {
    let made = Command::new("mkfifo")
        .args(["-m", "600"])
        .arg(path)
        .status();
    assert!(made.unwrap().success());
}

fn keyed(key: &str, answer: &Result<String, String>) -> bool {
    answer.as_ref().is_err_and(|error| error.starts_with(key))
}

#[test]
fn a_list_is_kept_for_root_alone_replaced_over_its_own_fingerprint_and_removed_when_empty() {
    let host = Host::new();
    let first = task(FIRST, json!({ "memoryMb": 256 }));
    assert_eq!(host.put("alice", None, &[]), Ok("none".to_owned()));
    assert!(!host.base.path().join("var/lib/keel-schedule").exists());
    let print = host
        .put("alice", None, std::slice::from_ref(&first))
        .unwrap();
    assert_eq!(host.mode("var/lib/keel-schedule"), 0o700);
    assert_eq!(host.mode(LISTS), 0o700);
    assert_eq!(host.mode(&format!("{LISTS}/alice.json")), 0o600);
    let text = fs::read_to_string(host.file("alice.json")).unwrap();
    let saved: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(
        saved,
        json!({ "version": 1, "account": "alice", "uid": UID, "home": "/home/alice", "closed": false, "tasks": [first] })
    );

    let second = task(SECOND, json!({}));
    for over in [None, Some("another")] {
        let refused = host.put("alice", over, std::slice::from_ref(&second));
        assert!(keyed(ERROR_CONFLICT, &refused), "{refused:?}");
        assert!(!refused.unwrap_err().contains(&print));
        assert_eq!(fs::read_to_string(host.file("alice.json")).unwrap(), text);
    }
    let both = [second, first];
    let closed = host.put_as("alice", Some(&print), &both, true).unwrap();
    assert_ne!(closed, print);
    let seen = host.seen("alice");
    assert_eq!(seen["fingerprint"], json!(closed));
    assert_eq!((&seen["closed"], &seen["uid"]), (&json!(true), &json!(UID)));
    assert_eq!(seen["tasks"][0]["next"], Value::Null);
    fs::write(host.file("alice.json.new"), "half").unwrap();
    let print = host.put("alice", Some(&closed), &both[..1]).unwrap();
    assert!(!host.file("alice.json.new").exists());
    assert_eq!(host.seen("alice")["fingerprint"], json!(print));
    assert_eq!(host.put("alice", Some(&print), &[]), Ok("none".to_owned()));
    assert_eq!(fs::read_dir(host.file("")).unwrap().count(), 0);
    let refused = host.put("alice", Some(&print), &both);
    assert!(keyed(ERROR_CONFLICT, &refused), "{refused:?}");
}

#[test]
fn nothing_is_written_for_an_account_a_task_or_a_policy_that_does_not_fit() {
    let mut host = Host::new();
    for (account, key) in [
        ("root", ERROR_POLICY),
        ("gone", ERROR_NOT_FOUND),
        ("lost", ERROR_IO),
        ("../alice", ERROR_IO),
        ("alice.json", ERROR_IO),
    ] {
        let refused = host.put(account, None, &[task(FIRST, json!({}))]);
        assert!(keyed(key, &refused), "{account}: {refused:?}");
    }
    for changes in [
        json!({ "command": "" }),
        json!({ "kind": "address" }),
        json!({ "kind": "script" }),
        json!({ "enabled": null }),
        json!({ "schedule": "@reboot" }),
        json!({ "timezone": "Mars/Olympus" }),
        json!({ "enabled": false, "schedule": "0".repeat(257) }),
        json!({ "enabled": false, "timezone": "U".repeat(257) }),
        json!({ "runSeconds": 21_601 }),
        json!({ "memoryMb": 513 }),
        json!({ "uid": 0 }),
        json!({ "id": "../etc" }),
    ] {
        let refused = host.put("alice", None, &[task(FIRST, changes.clone())]);
        assert!(keyed(ERROR_ARGS, &refused), "{changes}: {refused:?}");
    }
    host.policy = json!({ "memory_mb": 1 });
    let refused = host.put("alice", None, &[task(FIRST, json!({}))]);
    assert!(keyed(ERROR_POLICY, &refused), "{refused:?}");
    assert_eq!(host.call(LOOK, json!({})).unwrap_err().key(), ERROR_POLICY);
    assert!(!host.base.path().join("var/lib/keel-schedule").exists());
}

#[test]
fn a_lowered_limit_stops_what_is_new_and_neither_a_suspension_nor_a_removal() {
    let mut host = Host::new();
    let first = task(FIRST, json!({ "memoryMb": 512 }));
    let second = task(SECOND, json!({ "runSeconds": 21_600 }));
    let both = [first.clone(), second.clone()];
    let print = host.put("alice", None, &both).unwrap();
    host.policy = json!({ "memory_mb": 256, "run_minutes": 5 });
    let mut slower = both.clone();
    slower[1]["runSeconds"] = json!(21_599);
    for tasks in [&slower[..], &[first.clone(), task(SECOND, json!({}))]] {
        let refused = host.put("alice", Some(&print), tasks);
        assert!(keyed(ERROR_ARGS, &refused), "{refused:?}");
    }
    let closed = host.put_as("alice", Some(&print), &both, true).unwrap();
    let print = host.put("alice", Some(&closed), &[second]).unwrap();
    let refused = host.put("alice", Some(&print), &both);
    assert!(keyed(ERROR_ARGS, &refused), "{refused:?}");
}

#[test]
fn a_task_past_a_lowered_limit_can_be_turned_off_and_not_on_again() {
    let mut host = Host::new();
    let on = [task(FIRST, json!({ "memoryMb": 512 }))];
    let off = [task(FIRST, json!({ "memoryMb": 512, "enabled": false }))];
    let print = host.put("alice", None, &on).unwrap();
    host.policy = json!({ "memory_mb": 256 });
    let print = host.put("alice", Some(&print), &off).unwrap();
    let refused = host.put("alice", Some(&print), &on);
    assert!(keyed(ERROR_ARGS, &refused), "{refused:?}");
    assert_eq!(host.seen("alice")["fingerprint"], json!(print));
}

#[test]
fn a_task_that_is_off_is_kept_and_has_no_next_time() {
    let host = Host::new();
    let tasks = [
        task(FIRST, json!({ "enabled": false })),
        task(SECOND, json!({})),
    ];
    host.put("alice", None, &tasks).unwrap();
    let seen = host.seen("alice");
    assert_eq!(seen["tasks"][0]["next"], Value::Null);
    assert_eq!(seen["tasks"][0]["nextUnknown"], Value::Null);
    assert!(seen["tasks"][1]["next"].is_string());
}

#[test]
fn the_fullest_list_fits_one_request_of_the_agent() {
    let host = Host::new();
    let tasks: Vec<Value> = (0..TASKS_MAX)
        .map(|_| {
            let id = Id::generate().to_string();
            task(
                &id,
                json!({ "command": "\t\\".repeat(2048).replacen('\t', "a", 1) }),
            )
        })
        .collect();
    assert!(json!(tasks).to_string().len() < 1024 * 1024);
    host.put("alice", None, &tasks).unwrap();
}

#[test]
fn a_list_that_is_not_ours_is_named_unknown_left_alone_and_hides_no_other() {
    let host = Host::new();
    let print = host.put("alice", None, &[task(FIRST, json!({}))]).unwrap();
    let good = fs::read_to_string(host.file("alice.json")).unwrap();
    let elsewhere = host.base.path().join("elsewhere");
    fs::write(&elsewhere, good.replace("alice", "link")).unwrap();
    fs::set_permissions(&elsewhere, Permissions::from_mode(0o600)).unwrap();
    symlink(&elsewhere, host.file("link.json")).unwrap();
    fs::create_dir(host.file("folder.json")).unwrap();
    fifo(&host.file("pipe.json"));
    let twin = host.base.path().join("twin");
    fs::write(&twin, good.replace("alice", "twin")).unwrap();
    fs::set_permissions(&twin, Permissions::from_mode(0o600)).unwrap();
    fs::hard_link(&twin, host.file("twin.json")).unwrap();
    for (name, text, mode) in [
        ("another", good.clone(), 0o600),
        ("broken", format!("{{\"version\":1,\"{SECRET}"), 0o600),
        ("later", r#"{"version":2,"more":[]}"#.to_owned(), 0o600),
        ("open", good.replace("alice", "open"), 0o640),
        (
            "twisted",
            good.replace("alice", "twisted")
                .replace("0 3", SECRET)
                .replace("command\"", "x\""),
            0o600,
        ),
    ] {
        let path = host.file(&format!("{name}.json"));
        fs::write(&path, text).unwrap();
        fs::set_permissions(&path, Permissions::from_mode(mode)).unwrap();
    }
    fs::write(host.file("bob.json.new"), SECRET).unwrap();
    let page = host.look(None);
    let accounts = page["accounts"].as_array().unwrap();
    assert_eq!(accounts.len(), 10, "{page}");
    assert!(!page.to_string().contains(SECRET), "{page}");
    for seen in accounts {
        let name = seen["account"].as_str().unwrap();
        if name == "alice" {
            assert_eq!(seen["fingerprint"], json!(print));
            assert_eq!(seen["listUnknown"], Value::Null);
            continue;
        }
        assert_eq!(seen["fingerprint"], Value::Null, "{seen}");
        assert!(seen["listUnknown"].is_string(), "{seen}");
        for over in [None, Some(print.as_str())] {
            let refused = host.put(name, over, &[]);
            assert!(keyed(ERROR_IO, &refused), "{name}: {refused:?}");
        }
        assert!(
            host.file(&format!("{name}.json"))
                .symlink_metadata()
                .is_ok()
        );
    }

    fs::set_permissions(host.file(""), Permissions::from_mode(0o755)).unwrap();
    assert_eq!(host.call(LOOK, json!({})).unwrap_err().key(), ERROR_IO);
    let refused = host.put("bob", None, &[task(FIRST, json!({}))]);
    assert!(keyed(ERROR_IO, &refused), "{refused:?}");
}

#[test]
fn a_look_counts_the_lines_of_the_crontabs_of_the_accounts_alone() {
    let host = Host::new();
    host.put("alice", None, &[task(FIRST, json!({}))]).unwrap();
    let text = format!("MAILTO=a\n# off\n* * * * * php {SECRET}\n@daily php b\n");
    for name in ["alice", "astray", "bob", "root", "gone", "lost", "tmp.Xy1"] {
        host.crontab(name, &text);
    }
    host.crontab("quiet", "# nothing\n");
    let spool = host.base.path().join(SPOOL);
    symlink("/etc/passwd", spool.join("sly")).unwrap();
    fifo(&spool.join("pipe"));
    host.crontab("vast", &"#".repeat(1024 * 1024 + 1));
    let page = host.look(None);
    let told: Vec<(&str, &Value)> = page["accounts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|seen| (seen["account"].as_str().unwrap(), &seen["crontab"]))
        .collect();
    let (two, unknown) = (json!(2), Value::Null);
    assert_eq!(
        told,
        [
            ("alice", &two),
            ("astray", &unknown),
            ("bob", &two),
            ("lost", &unknown),
            ("pipe", &unknown),
            ("sly", &unknown),
            ("vast", &unknown),
        ]
    );
    for (name, why) in [
        ("astray", "its home lies elsewhere"),
        ("lost", "passwd is not read"),
        ("pipe", "not a plain file"),
        ("sly", "sly: "),
        ("vast", "over 1048576 bytes"),
    ] {
        let seen = host.seen(name);
        let told = seen["crontabUnknown"].as_str().unwrap();
        assert!(told.contains(why), "{told}");
    }
    assert!(!page.to_string().contains(SECRET), "{page}");

    fs::rename(&spool, host.base.path().join("moved")).unwrap();
    assert_eq!(host.seen("alice")["crontab"], json!(0));
    fs::write(&spool, "").unwrap();
    let page = host.look(None);
    assert!(page["crontabsUnknown"].is_string(), "{page}");
    assert_eq!(page["accounts"][0]["crontab"], Value::Null);
}

#[test]
fn a_hundred_accounts_of_a_hundred_tasks_fit_one_answer_and_more_go_by_name() {
    let host = Host::new();
    let tasks: Vec<Value> = (0..TASKS_MAX)
        .map(|_| task(&Id::generate().to_string(), json!({})))
        .collect();
    for number in 0..101 {
        host.put(&format!("a{number:03}"), None, &tasks).unwrap();
    }
    let page = host.look(None);
    assert_eq!(page["accounts"].as_array().unwrap().len(), 100);
    assert!(page.to_string().len() < 4 * 1024 * 1024 / 2);
    assert_eq!(page["next"], json!("a099"));
    let rest = host.look(Some("a099"));
    assert_eq!(rest["accounts"].as_array().unwrap().len(), 1);
    assert_eq!(rest["accounts"][0]["tasks"][99]["nextUnknown"], Value::Null);
    assert!(rest["accounts"][0]["tasks"][99]["next"].is_string());
    assert_eq!(rest["next"], Value::Null);

    let host = Host::new();
    for number in 0..=PAGE_ACCOUNTS {
        host.put(&format!("a{number:03}"), None, &tasks[..1])
            .unwrap();
    }
    let page = host.look(None);
    assert_eq!(page["accounts"].as_array().unwrap().len(), PAGE_ACCOUNTS);
    assert_eq!(page["next"], json!("a199"));
}

#[test]
fn an_account_that_leaves_takes_its_list_along_by_name_with_and_without_the_section() {
    let host = Host::new();
    let leaving = host.server.leaving();
    assert_eq!((leaving.product(), leaving.class()), (PRODUCT, CLASS));
    let bare = leaving.left_without_section().unwrap();
    let with = |account: &AgentAccount| leaving.leave(&host, account);
    let without = |account: &AgentAccount| bare(account);
    let ways: [Leave<'_>; 2] = [&with, &without];
    for leave in ways {
        leave(&AgentAccount::absent("alice")).unwrap();
        for account in [
            AgentAccount::new("alice", UID + 1, "/home/alice"),
            AgentAccount::upcoming("alice", UID + 1),
            AgentAccount::absent("alice"),
        ] {
            host.put("alice", None, &[task(FIRST, json!({}))]).unwrap();
            for file in ["alice.json.new", "alice.broken", "broken.json"] {
                fs::write(host.file(file), "half").unwrap();
            }
            let bob = host.put("bob", None, &[task(FIRST, json!({}))]).unwrap();
            leave(&account).unwrap();
            leave(&account).unwrap();
            leave(&AgentAccount::absent("broken")).unwrap();
            let left = fs::read_dir(host.file("")).unwrap();
            let left: Vec<_> = left.map(|file| file.unwrap().file_name()).collect();
            assert_eq!(left, ["bob.json"], "{account:?}");
            assert_eq!(host.seen("bob")["fingerprint"], json!(bob));
            host.put("bob", Some(&bob), &[]).unwrap();
        }
        fs::remove_dir_all(host.base.path().join("var/lib/keel-schedule")).unwrap();
    }

    let elsewhere = tempfile::tempdir().unwrap();
    fs::write(elsewhere.path().join("alice.json"), "kept").unwrap();
    fs::create_dir(host.base.path().join("var/lib/keel-schedule")).unwrap();
    symlink(elsewhere.path(), host.base.path().join(LISTS)).unwrap();
    assert!(bare(&AgentAccount::absent("alice")).is_err());
    assert!(elsewhere.path().join("alice.json").exists());
}

#[test]
fn no_error_and_no_debug_text_carries_a_command_or_an_address() {
    let host = Host::new();
    let address = format!("https://a:{SECRET}@example.com/cron?key={SECRET}");
    let told = |changes: Value| {
        let tasks = [task(FIRST, changes)];
        host.put("alice", None, &tasks).unwrap_err()
    };
    let long = format!("{SECRET}{}", "x".repeat(4096));
    let mut texts = vec![
        told(json!({ "command": format!("{SECRET}\0") })),
        told(json!({ "command": long })),
        told(json!({ "command": SECRET, "enabled": SECRET })),
        told(json!({ "command": [SECRET] })),
        told(json!({ "kind": "address", "command": format!("ftp{address}") })),
        told(json!({ "kind": "address", "command": format!("{address} x") })),
        told(json!({ "command": SECRET, "schedule": SECRET })),
        told(json!({ "command": SECRET, "timezone": SECRET })),
        told(json!({ "command": SECRET, "runSeconds": SECRET })),
        told(json!({ "command": SECRET, "kind": SECRET })),
        told(json!({ "command": SECRET, "id": SECRET })),
    ];
    let tasks = [
        task(FIRST, json!({ "command": format!("mysqldump -p{SECRET}") })),
        task(SECOND, json!({ "kind": "address", "command": address })),
    ];
    host.put("alice", None, &tasks).unwrap();
    texts.push(host.put("alice", None, &tasks).unwrap_err());
    texts.push(host.look(None).to_string());
    let kept = Store::at(host.base.path()).read("alice").unwrap().unwrap();
    texts.push(format!("{kept:?}"));
    for text in texts {
        assert!(!text.contains(SECRET), "{text}");
    }
}
