use std::panic::{self, AssertUnwindSafe, catch_unwind};
use std::sync::mpsc::{self, RecvTimeoutError, SendError};
use std::sync::{Arc, Mutex, MutexGuard, Once, PoisonError, Weak};
use std::thread;
use std::time::Duration;

use keel_types::AgentAccount;

use super::{Context, OperationCall, of_the_agent};
use crate::protocol::{ERROR_BUSY, ERROR_EXEC_FAILED, Failure};

const THREAD: &str = "keel-leaving";
const WITHIN: Duration = Duration::from_secs(15);

static QUIET: Once = Once::new();

type Leave = dyn Fn(&OperationCall<'_>, &AgentAccount) -> Result<(), Failure> + Send + Sync;
type Bare = dyn Fn(&AgentAccount) -> Result<(), Failure> + Send + Sync;

pub struct Leaving {
    product: String,
    class: String,
    leave: Box<Leave>,
    bare: Option<Box<Bare>>,
}

impl Leaving {
    pub fn new(
        product: &str,
        class: &str,
        leave: impl Fn(&OperationCall<'_>, &AgentAccount) -> Result<(), Failure> + Send + Sync + 'static,
    ) -> Self {
        Self {
            product: product.to_owned(),
            class: class.to_owned(),
            leave: Box::new(leave),
            bare: None,
        }
    }

    pub fn without_section(
        mut self,
        leave: impl Fn(&AgentAccount) -> Result<(), Failure> + Send + Sync + 'static,
    ) -> Self {
        self.bare = Some(Box::new(leave));
        self
    }

    fn call(&self, context: &Context, account: &AgentAccount) -> Result<(), String> {
        let called = match &self.bare {
            Some(bare) if !context.grants(&self.product, &self.class) => {
                Ok(catch_unwind(AssertUnwindSafe(|| bare(account))))
            }
            _ => of_the_agent(
                context,
                &self.product,
                &self.class,
                "what it does when an account leaves",
                true,
                |scope| catch_unwind(AssertUnwindSafe(|| (self.leave)(scope, account))),
            ),
        };
        match called {
            Ok(Ok(Ok(()))) => Ok(()),
            Ok(Ok(Err(failure))) | Err(failure) => {
                Err(format!("{}: {}", failure.key, failure.detail))
            }
            Ok(Err(_)) => Err("it panicked".to_owned()),
        }
    }
}

#[derive(Default)]
pub(super) struct Leavings {
    contributed: Vec<Leaving>,
    unreturned: Mutex<Vec<(usize, Weak<AgentAccount>)>>,
}

impl Leavings {
    pub(super) fn extend(&mut self, leavings: Vec<Leaving>) {
        QUIET.call_once(keep_panics_quiet);
        self.contributed.extend(leavings);
    }

    pub(super) fn uids(&self) -> Vec<u32> {
        self.held()
            .iter()
            .filter_map(|(_, account)| account.uid())
            .collect()
    }

    pub(super) fn check_free(&self, name: &str) -> Result<(), Failure> {
        if self.held().iter().all(|(_, held)| held.name() != name) {
            return Ok(());
        }
        Err(Failure::new(
            ERROR_BUSY,
            format!(
                "what a product keeps of the account {name} is still being removed by a call that did not return in time, and the account is not free until it does"
            ),
        ))
    }

    fn held(&self) -> Vec<(usize, Arc<AgentAccount>)> {
        let mut unreturned = self.unreturned();
        unreturned.retain(|(_, account)| account.strong_count() > 0);
        unreturned
            .iter()
            .filter_map(|(position, account)| Some((*position, account.upgrade()?)))
            .collect()
    }

    fn unreturned(&self) -> MutexGuard<'_, Vec<(usize, Weak<AgentAccount>)>> {
        self.unreturned
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }
}

fn keep_panics_quiet() {
    let shown = panic::take_hook();
    panic::set_hook(Box::new(move |info| {
        if thread::current().name() != Some(THREAD) {
            shown(info);
        }
    }));
}

pub(super) fn settle(
    context: &Arc<Context>,
    product: &str,
    account: &AgentAccount,
) -> Result<(), Failure> {
    settle_within(context, product, account, WITHIN)
}

fn settle_within(
    context: &Arc<Context>,
    product: &str,
    account: &AgentAccount,
    within: Duration,
) -> Result<(), Failure> {
    let leavings = &context.leavings;
    let name = account.name();
    leavings.check_free(name)?;
    let out: Vec<usize> = leavings
        .held()
        .iter()
        .map(|(position, _)| *position)
        .collect();
    let left: Vec<String> = leavings
        .contributed
        .iter()
        .enumerate()
        .filter(|(_, leaving)| leaving.product == product)
        .filter_map(|(position, leaving)| {
            let outcome = if out.contains(&position) {
                Err("its call for another account has not returned yet".to_owned())
            } else {
                called(context, position, account, within)
            };
            Some(format!("{}: {}", leaving.class, outcome.err()?))
        })
        .collect();
    if left.is_empty() {
        return Ok(());
    }
    Err(Failure::new(
        ERROR_EXEC_FAILED,
        format!(
            "what the product {product} keeps of the account {name} was not removed: {}",
            left.join("; ")
        ),
    ))
}

fn called(
    context: &Arc<Context>,
    position: usize,
    account: &AgentAccount,
    within: Duration,
) -> Result<(), String> {
    let (sender, answer) = mpsc::channel();
    let account = Arc::new(account.clone());
    let unreturned = Arc::downgrade(&account);
    let work = {
        let context = Arc::clone(context);
        move || {
            let leaving = &context.leavings.contributed[position];
            let outcome = leaving.call(&context, &account);
            if let Err(SendError(outcome)) = sender.send(outcome) {
                tracing::warn!(
                    product = %leaving.product,
                    class = %leaving.class,
                    account = %account.name(),
                    outcome = ?outcome,
                    "a product ended its work on a leaving account past the limit, and the account can be deleted or made again"
                );
            }
        }
    };
    thread::Builder::new()
        .name(THREAD.to_owned())
        .spawn(work)
        .map_err(|error| format!("there is no thread to call it: {error}"))?;
    match answer.recv_timeout(within) {
        Ok(outcome) => outcome,
        Err(RecvTimeoutError::Disconnected) => Err("it broke off without an answer".to_owned()),
        Err(RecvTimeoutError::Timeout) => {
            context.leavings.unreturned().push((position, unreturned));
            Err(format!(
                "it did not return within {within:?}, and the name of the account is not free until it does"
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use std::env;
    use std::fs;
    use std::io::Write;
    use std::os::unix::fs::MetadataExt;
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use std::time::Instant;

    use serde_json::{Value, json};

    use super::super::answered;
    use super::*;
    use crate::policy::Policy;
    use crate::protocol::{ERROR_IO, ERROR_POLICY};
    use crate::stub::write_tool;

    const CREATE: &str = "host.user.create";
    const DELETE: &str = "host.user.delete";
    const MODIFY: &str = "host.user.modify";
    const FROM: u32 = 4_000_000_000;
    const PATIENCE: Duration = Duration::from_secs(60);
    const BROKE: &str = "the list broke";
    const TOOLS: [(&str, &str); 6] = [
        (
            "getent",
            "[ $# -gt 2 ] || exec cat \"ROOT/$1\"\ngrep \"^$3:\" \"ROOT/$1\" || exit 2\n",
        ),
        ("usermod", "echo \"usermod $4\" >> ROOT/calls\n"),
        (
            "useradd",
            "for last; do :; done\necho \"useradd $last\" >> ROOT/calls\necho \"$last:x:$2:$4::$8:$6\" >> ROOT/passwd\n",
        ),
        (
            "userdel",
            "echo \"userdel $1\" >> ROOT/calls\nsed -i.old \"/^$1:/d\" ROOT/passwd\n",
        ),
        (
            "groupadd",
            "echo \"groupadd $3\" >> ROOT/calls\necho \"$3:x:$2:\" >> ROOT/group\n",
        ),
        (
            "groupdel",
            "echo \"groupdel $1\" >> ROOT/calls\nsed -i.old \"/^$1:/d\" ROOT/group\n",
        ),
    ];

    struct Site {
        dir: tempfile::TempDir,
        context: Arc<Context>,
    }

    impl Site {
        fn new(leavings: impl FnOnce(&Path) -> Vec<Leaving>) -> Self {
            Self::named("names: bare, home_roots: [www]", FROM, leavings)
        }

        fn named(names: &str, from: u32, leavings: impl FnOnce(&Path) -> Vec<Leaving>) -> Self {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path().display().to_string();
            for sub in ["www", "spool"] {
                fs::create_dir(dir.path().join(sub)).unwrap();
            }
            for file in ["passwd", "group", "calls"] {
                fs::write(dir.path().join(file), "").unwrap();
            }
            for (name, body) in TOOLS {
                let body = format!("#!/bin/sh\n{}", body.replace("ROOT", &root));
                write_tool(&dir.path().join(name), &body);
            }
            let policy = Policy::parse(&format!(
                "policy:\n  uid_range: {{ from: {from}, to: {to} }}\n  file_roots: {{ www: {root}/www }}\n  products:\n    demo: {{ {names}, classes: {{ keys: {{}}, jobs: {{}} }} }}\n    other: {{ user_prefix: ot_ }}\n  tools: {{ getent: {root}/getent, usermod: {root}/usermod, useradd: {root}/useradd, userdel: {root}/userdel, groupadd: {root}/groupadd, groupdel: {root}/groupdel, cron_spool: {root}/spool }}\n",
                to = from + 9
            ))
            .unwrap();
            let mut context = Context::new(policy, 0, PathBuf::new());
            context.leaving(leavings(dir.path()));
            Self {
                dir,
                context: Arc::new(context),
            }
        }

        fn has(&self, name: &str, uid: u32) {
            let home = self.dir.path().join("www").join(name);
            let entry = format!("{name}:x:{uid}:{uid}::{}:/bin/sh\n", home.display());
            fs::write(self.dir.path().join("passwd"), entry).unwrap();
            fs::write(self.crontab(name), "").unwrap();
        }

        fn run(&self, op: &str, args: Value) -> Result<Value, Failure> {
            self.run_as("demo", op, args)
        }

        fn run_as(&self, product: &str, op: &str, args: Value) -> Result<Value, Failure> {
            let request = json!({
                "id": 1,
                "op": op,
                "actor": { "login": "alice", "level": "user" },
                "request_id": "r",
                "product": product,
                "args": args,
            });
            let request = serde_json::from_value(request).unwrap();
            answered(&self.context, &request).map(|returned| returned.data)
        }

        fn refuse(&self, class: &str, refuse: bool) {
            let mark = self.dir.path().join(format!("refuse-{class}"));
            if refuse {
                fs::write(mark, "").unwrap();
            } else {
                fs::remove_file(mark).unwrap();
            }
        }

        fn crontab(&self, name: &str) -> PathBuf {
            self.dir.path().join("spool").join(name)
        }

        fn calls(&self) -> Vec<String> {
            let calls = self.dir.path().join("calls");
            let text = fs::read_to_string(&calls).unwrap();
            fs::write(calls, "").unwrap();
            text.lines().map(str::to_owned).collect()
        }

        fn is_known(&self, name: &str) -> bool {
            let passwd = fs::read_to_string(self.dir.path().join("passwd")).unwrap();
            passwd.contains(&format!("{name}:"))
        }
    }

    fn noted(root: &Path, class: &'static str) -> Leaving {
        let root = root.to_owned();
        Leaving::new("demo", class, move |_, account| {
            let name = account.name();
            assert!(!root.join("spool").join(name).exists(), "a crontab is left");
            let entry = match (account.uid(), account.home()) {
                (Some(uid), Some(home)) => {
                    assert_eq!(home, root.join("www").join(name));
                    uid.to_string()
                }
                (Some(uid), None) => format!("upcoming {uid}"),
                _ => "absent".to_owned(),
            };
            let mut calls = fs::OpenOptions::new()
                .append(true)
                .open(root.join("calls"))
                .unwrap();
            writeln!(calls, "{class} {name} {entry}").unwrap();
            if root.join(format!("refuse-{class}")).exists() {
                return Err(Failure::new(ERROR_IO, format!("{class}: no access")));
            }
            Ok(())
        })
    }

    fn both(root: &Path) -> Vec<Leaving> {
        let other = Leaving::new("other", "keys", |_, _| panic!("the account is not its own"));
        vec![noted(root, "keys"), other, noted(root, "jobs")]
    }

    #[test]
    fn a_deletion_that_one_contribution_refuses_leaves_the_account_locked_and_a_repeat_ends_it() {
        let site = Site::new(both);
        site.has("alice", FROM);
        site.refuse("keys", true);
        let failure = site.run(DELETE, json!({ "name": "alice" })).unwrap_err();
        assert_eq!(failure.key, ERROR_EXEC_FAILED);
        assert_eq!(
            failure.detail,
            "what the product demo keeps of the account alice was not removed: keys: host.error.io: keys: no access"
        );
        let settled = [
            "usermod alice".to_owned(),
            format!("keys alice {FROM}"),
            format!("jobs alice {FROM}"),
        ];
        assert_eq!(site.calls(), settled);
        assert!(site.is_known("alice"));

        site.refuse("keys", false);
        let removed = site.run(DELETE, json!({ "name": "alice" })).unwrap();
        assert_eq!(removed, json!({ "removed": true }));
        let calls = site.calls();
        assert_eq!(calls[..3], settled);
        assert_eq!(calls[3..], ["userdel alice"]);

        fs::write(site.crontab("alice"), "").unwrap();
        let gone = site.run(DELETE, json!({ "name": "alice" })).unwrap();
        assert_eq!(gone, json!({ "removed": false }));
        assert!(!site.crontab("alice").exists());
        assert_eq!(site.calls(), ["keys alice absent", "jobs alice absent"]);
        site.refuse("jobs", true);
        let failure = site.run(DELETE, json!({ "name": "alice" })).unwrap_err();
        assert_eq!(failure.key, ERROR_EXEC_FAILED);
    }

    #[test]
    fn a_deletion_settles_an_account_before_it_looks_for_its_processes() {
        let own = tempfile::tempdir().unwrap();
        let uid = fs::metadata(own.path()).unwrap().uid();
        if uid == 0 {
            return;
        }
        let site = Site::named("user_prefix: kd_", uid, both);
        site.has("kd_own", uid);
        let failure = site.run(DELETE, json!({ "name": "kd_own" })).unwrap_err();
        assert_eq!(failure.key, ERROR_POLICY);
        assert!(failure.detail.contains("the agent itself"), "{failure:?}");
        assert_eq!(
            site.calls(),
            [
                "usermod kd_own".to_owned(),
                format!("keys kd_own {uid}"),
                format!("jobs kd_own {uid}")
            ]
        );
    }

    #[test]
    fn a_new_account_is_made_after_what_was_kept_of_its_name_is_gone_and_a_present_one_is_left() {
        let site = Site::new(both);
        let settled = [
            format!("keys bob upcoming {FROM}"),
            format!("jobs bob upcoming {FROM}"),
        ];
        fs::write(site.crontab("bob"), "").unwrap();
        site.refuse("jobs", true);
        let home = json!({ "name": "bob", "home": { "root": "www", "name": "bob" } });
        let failure = site.run(CREATE, home).unwrap_err();
        assert_eq!(failure.key, ERROR_EXEC_FAILED);
        assert_eq!(site.calls(), settled);
        assert!(!site.crontab("bob").exists());
        assert!(!site.dir.path().join("www/bob").exists());
        assert!(!site.is_known("bob"));

        site.refuse("jobs", false);
        let made = site.run(CREATE, json!({ "name": "bob" })).unwrap();
        assert_eq!(
            (&made["created"], &made["uid"]),
            (&json!(true), &json!(FROM))
        );
        let calls = site.calls();
        assert_eq!(calls[..2], settled);
        assert_eq!(calls[2..], ["groupadd bob", "useradd bob"]);
        let again = site.run(CREATE, json!({ "name": "bob" })).unwrap();
        assert_eq!(again["created"], false);
        assert!(site.calls().is_empty());
    }

    #[test]
    fn every_contribution_is_called_and_every_one_that_fails_is_named() {
        let (told, heard) = mpsc::channel();
        let granted = told.clone();
        let site = Site::new(|_| {
            vec![
                Leaving::new("demo", "keys", |_, _| panic!("{BROKE}")),
                Leaving::new("demo", "keys", move |_, account| {
                    let _ = granted.send(("granted", account.clone()));
                    Ok(())
                })
                .without_section(|_| panic!("the class is granted")),
                Leaving::new("demo", "jobs", |call, _| {
                    call.jobs()
                        .state("a")
                        .map(|_| ())
                        .map_err(|failure| Failure::new(&failure.key, "its job is not there"))
                }),
                Leaving::new("demo", "gone", |_, _| Ok(())),
                Leaving::new("demo", "bare", |_, _| Ok(())).without_section(move |account| {
                    let _ = told.send(("bare", account.clone()));
                    Ok(())
                }),
            ]
        });
        let alice = AgentAccount::new("alice", FROM, "/home/alice");
        let failure = settle(&site.context, "demo", &alice).unwrap_err();
        assert_eq!(
            failure.detail,
            "what the product demo keeps of the account alice was not removed: keys: it panicked; jobs: host.error.not_found: its job is not there; gone: host.error.policy: the product demo is not granted the policy class gone of what it does when an account leaves"
        );
        assert_eq!(
            heard.try_iter().collect::<Vec<_>>(),
            [("granted", alice.clone()), ("bare", alice)]
        );
    }

    #[test]
    fn what_a_contribution_panics_with_is_not_printed() {
        let test =
            "ops::leaving::tests::every_contribution_is_called_and_every_one_that_fails_is_named";
        let ran = Command::new(env::current_exe().unwrap())
            .args(["--exact", test, "--nocapture"])
            .output()
            .unwrap();
        let printed = [ran.stdout, ran.stderr].map(|text| String::from_utf8(text).unwrap());
        assert!(printed[0].contains("1 passed"), "{printed:?}");
        assert!(!printed.concat().contains(BROKE), "{printed:?}");
    }

    #[test]
    fn a_contribution_that_does_not_return_keeps_the_name_and_the_uid_and_is_not_called_again() {
        let (release, released) = mpsc::channel::<()>();
        let released = Mutex::new(released);
        let (told, heard) = mpsc::channel();
        let site = Site::new(|_| {
            vec![Leaving::new("demo", "keys", move |_, account| {
                let _ = told.send(account.name().to_owned());
                if account.name() == "alice" {
                    let _ = released.lock().unwrap().recv_timeout(PATIENCE);
                }
                Ok(())
            })]
        });
        let alice = AgentAccount::upcoming("alice", FROM);
        let brief = Duration::from_millis(50);
        let failure = settle_within(&site.context, "demo", &alice, brief).unwrap_err();
        assert_eq!(failure.key, ERROR_EXEC_FAILED);
        assert!(failure.detail.contains("within 50ms"), "{failure:?}");
        for op in [CREATE, DELETE] {
            let failure = site.run(op, json!({ "name": "alice" })).unwrap_err();
            assert_eq!(failure.key, ERROR_BUSY, "{op}");
        }

        let began = Instant::now();
        let failure = site.run(CREATE, json!({ "name": "bob" })).unwrap_err();
        assert!(began.elapsed() < WITHIN, "it waited for the contribution");
        assert_eq!(failure.key, ERROR_EXEC_FAILED);
        assert!(failure.detail.contains("another account"), "{failure:?}");
        assert_eq!(heard.try_iter().collect::<Vec<_>>(), ["alice"]);
        let other = site.run_as("other", CREATE, json!({ "name": "ot_bob" }));
        assert_eq!(other.unwrap()["uid"], FROM + 1);

        site.has("alice", FROM);
        site.calls();
        let unlock = || site.run(MODIFY, json!({ "name": "alice", "locked": false }));
        assert_eq!(unlock().unwrap_err().key, ERROR_BUSY);
        assert!(site.calls().is_empty());
        let locked = site.run(MODIFY, json!({ "name": "alice", "locked": true }));
        assert_eq!(locked.unwrap()["locked"], true);

        drop(release);
        let began = Instant::now();
        while !site.context.leavings.uids().is_empty() {
            assert!(began.elapsed() < PATIENCE, "the contribution goes on");
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(unlock().unwrap()["locked"], false);
        let bob = site.run(CREATE, json!({ "name": "bob" })).unwrap();
        assert_eq!(bob["created"], true);
    }
}
