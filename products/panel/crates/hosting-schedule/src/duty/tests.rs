use std::fs;

use keel::sdk::serde_json;

use super::*;
use crate::ops::tests::{Host, UID};
use crate::ops::{ERROR_ARGS, ERROR_POLICY, ERROR_RUNNING};
use crate::systemd::tests::{asked, installed};
use crate::tasks::tests::{FIRST, SECOND, task};

const THIRD: &str = "01J9Q3W6B1R8N5X2K4T7M0V9Z3";
const FOURTH: &str = "01J9Q3W6B1R8N5X2K4T7M0V9Z4";
const RUN: &str = "hosting.schedule.run";
const STOP: &str = "hosting.schedule.stop";
const TAKE: &str = "hosting.schedule.take";
const PUT: &str = "hosting.schedule.put";
const BOOT: &str = "proc/sys/kernel/random";

impl AgentSelf for Host {
    fn scope(&self) -> &dyn AgentScope {
        self
    }

    fn call(&self, op: &str, args: Value) -> Result<Value, AgentOpError> {
        Host::call(self, op, args)
    }

    fn uptime(&self) -> Duration {
        self.up.get()
    }

    fn stopping(&self) -> bool {
        false
    }
}

impl Host {
    fn at(time: &str) -> Self {
        let host = Self::new();
        installed(host.base.path(), "test \"$1\" != show || echo active");
        fs::create_dir_all(host.base.path().join(BOOT)).unwrap();
        host.boots("one");
        host.moment(time);
        host
    }

    fn boots(&self, boot: &str) {
        fs::write(self.base.path().join(BOOT).join("boot_id"), boot).unwrap();
    }

    fn moment(&self, time: &str) {
        let time = format!("2027-01-04T{time}Z").parse().unwrap();
        *held(&self.clock) = time;
    }

    fn tick(&self) {
        self.up.set(self.up.get() + PERIOD);
        self.is_the_agent.set(true);
        self.server.tick(self);
        self.is_the_agent.set(false);
    }

    fn tick_at(&self, time: &str) {
        self.moment(time);
        self.tick();
    }

    fn started(&self) -> usize {
        self.jobs.started.borrow().len()
    }

    fn last_job(&self) -> String {
        self.jobs.started.borrow().last().unwrap().id.clone()
    }

    fn rows(&self) -> Vec<Value> {
        let taken = Host::call(self, TAKE, json!({ "series": null, "after": 0 })).unwrap();
        taken["runs"].as_array().unwrap().clone()
    }

    fn told(&self) -> Vec<String> {
        let told = |row: &Value| {
            let time = |field: &str| {
                let time = row[field].as_str().unwrap_or("never");
                time.trim_start_matches("2027-01-04T")
                    .trim_end_matches(":00Z")
                    .to_owned()
            };
            let word = |field: &str| row[field].as_str().unwrap_or("-").to_owned();
            format!(
                "{} {} {} x{}",
                time("plannedAt"),
                word("outcome"),
                word("reason"),
                row["times"]
            )
        };
        self.rows().iter().map(told).collect()
    }

    fn act(&self, op: &str, id: &str, run: Option<&Value>) -> Result<Value, String> {
        let mut args = json!({ "account": "alice", "task": id });
        if let Some(run) = run {
            args["run"] = run.clone();
        }
        Host::call(self, op, args)
            .map(|answer| answer["run"].clone())
            .map_err(|error| error.key().to_owned())
    }

    fn state_files(&self, folder: &str) -> Vec<String> {
        let folder = self.base.path().join("var/lib/keel-schedule").join(folder);
        let files = fs::read_dir(folder).unwrap();
        files
            .map(|file| file.unwrap().file_name().into_string().unwrap())
            .collect()
    }
}

fn every(minutes: &str, id: &str) -> Value {
    task(
        id,
        json!({ "schedule": format!("{minutes} * * * *"), "timezone": "UTC" }),
    )
}

#[test]
fn a_task_starts_once_at_its_time_as_its_account_and_its_end_is_written_down() {
    let host = Host::at("09:05:00");
    let page = json!({ "schedule": "*/10 * * * *", "timezone": "UTC", "kind": "address", "command": "https://example.com/[1]?a=$b", "memoryMb": 128 });
    let tasks = [every("*/10", FIRST), task(SECOND, page)];
    host.put("alice", None, &tasks).unwrap();
    host.tick_at("09:09:59");
    assert_eq!(host.started(), 0);
    for time in ["09:10:03", "09:10:08"] {
        host.tick_at(time);
        assert_eq!(host.started(), 2);
    }
    let jobs = host.jobs.started.borrow().clone();
    for (job, credential, text, memory) in [
        (&jobs[0], "command", "php cron.php", 512),
        (
            &jobs[1],
            "address",
            "url = \"https://example.com/[1]?a=$b\"\n",
            128,
        ),
    ] {
        let user = JobUser::Account {
            name: "alice".to_owned(),
        };
        assert_eq!((&job.user, &job.network), (&user, &JobNetwork::Full));
        assert_eq!(job.credentials[0].name, credential);
        assert_eq!(job.credentials[0].bytes, text.as_bytes());
        assert!(!job.args.concat().contains(text));
        assert_eq!(job.journal.as_deref(), Some("keel-tasks"));
        assert_eq!(job.limits.memory, memory * 1024 * 1024);
        assert_eq!(job.limits.tasks, Some(64));
        assert_eq!(job.limits.run_time, Duration::from_secs(600));
    }
    let run = &host.seen("alice")["tasks"][0]["run"];
    assert_eq!(
        (&run["state"], &run["manual"]),
        (&json!("going"), &json!(false))
    );
    assert_eq!(run["id"].as_str().unwrap().to_lowercase(), jobs[0].id);

    host.jobs
        .output
        .replace(format!("{}one\u{1b}[2J\ntwo\n", "x".repeat(16 * 1024)));
    host.moment("09:11:00");
    host.jobs.end(&jobs[0].id, JobPhase::Succeeded, None);
    host.jobs
        .end(&jobs[1].id, JobPhase::Failed, Some("exit 22"));
    host.tick();
    assert!(host.rows().is_empty(), "the last words may be on their way");
    host.tick_at("09:11:05");
    assert_eq!(host.told(), ["09:10 done - x1", "09:10 failed - x1"]);
    let rows = host.rows();
    assert_eq!(rows[1]["exitCode"], json!(22));
    assert_eq!(rows[0]["finishedAt"], json!("2027-01-04T09:11:00Z"));
    let output = rows[0]["output"].as_str().unwrap();
    assert!(output.ends_with("one\u{fffd}[2J\ntwo\n") && output.len() <= 16 * 1024);
    assert_eq!(rows[0]["outputCut"], json!(true));
    assert!(host.jobs.states.borrow().is_empty());
    assert_eq!(host.seen("alice")["tasks"][0]["run"], Value::Null);
    assert_eq!(host.started(), 2);
}

#[test]
fn a_time_that_comes_while_the_task_runs_is_counted_and_not_run() {
    let host = Host::at("09:00:30");
    host.put("alice", None, &[every("*", FIRST)]).unwrap();
    for time in ["09:01:02", "09:02:02", "09:03:02"] {
        host.tick_at(time);
    }
    host.moment("09:03:58");
    host.jobs.end(&host.last_job(), JobPhase::Succeeded, None);
    host.tick_at("09:04:02");
    assert_eq!(
        host.started(),
        1,
        "the next one starts after the end is written"
    );
    assert_eq!(host.told(), ["09:01 done - x1"]);
    assert_eq!(host.rows()[0]["overlapped"], json!(2));
    host.tick_at("09:04:07");
    assert_eq!(host.started(), 2);
    assert_eq!(
        host.seen("alice")["tasks"][0]["run"]["plannedAt"],
        json!("2027-01-04T09:04:00Z")
    );
}

#[test]
fn after_a_pause_the_last_time_runs_once_when_it_is_recent_and_the_others_are_one_line() {
    let host = Host::at("07:30:00");
    let tasks = [every("*/5", FIRST), every("0", SECOND)];
    host.put("alice", None, &tasks).unwrap();
    host.tick_at("09:18:00");
    assert_eq!(host.started(), 1);
    assert_eq!(
        host.told(),
        ["09:10 skipped missed x20", "09:00 skipped missed x2"]
    );
    host.tick();
    assert_eq!((host.started(), host.rows().len()), (1, 2));
}

#[test]
fn a_clock_that_goes_back_repeats_nothing() {
    let host = Host::at("09:05:00");
    host.put("alice", None, &[every("*/10", FIRST)]).unwrap();
    host.tick_at("09:10:01");
    host.jobs.end(&host.last_job(), JobPhase::Succeeded, None);
    host.tick_at("09:10:06");
    for time in ["08:00:00", "08:10:01", "09:10:03"] {
        host.tick_at(time);
    }
    assert_eq!((host.started(), host.rows().len()), (1, 1));
    host.tick_at("09:20:00");
    assert_eq!(host.started(), 2);
}

#[test]
fn the_accounts_take_turns_and_what_waits_for_ten_minutes_is_skipped() {
    let mut host = Host::at("09:05:00");
    host.policy = json!({ "at_once": 3 });
    let many: Vec<Value> = [FIRST, SECOND, THIRD].map(|id| every("10", id)).into();
    host.put("alice", None, &many).unwrap();
    host.put("bob", None, &[every("10", FOURTH)]).unwrap();
    host.tick_at("09:10:00");
    let users = |host: &Host| -> Vec<JobUser> {
        let started = host.jobs.started.borrow();
        started.iter().map(|job| job.user.clone()).collect()
    };
    let of = |name: &str| JobUser::Account {
        name: name.to_owned(),
    };
    assert_eq!(users(&host), ["alice", "bob", "alice"].map(of));
    let round = &Host::call(&host, "hosting.schedule.look", json!({})).unwrap()["round"];
    assert_eq!((&round["going"], &round["waiting"]), (&json!(3), &json!(1)));
    let bobs = host.jobs.started.borrow()[1].id.clone();
    host.jobs.end(&bobs, JobPhase::Succeeded, None);
    host.tick_at("09:10:05");
    assert_eq!(host.started(), 3, "alice has two already");
    host.up.set(host.up.get() + WAIT_MAX);
    host.tick_at("09:20:05");
    assert_eq!(host.told(), ["09:10 done - x1", "09:10 skipped queue x1"]);
    let first = host.jobs.started.borrow()[0].id.clone();
    host.jobs.end(&first, JobPhase::Succeeded, None);
    host.tick_at("09:20:10");
    host.tick();
    assert_eq!(host.started(), 3);
}

#[test]
fn a_busy_host_puts_a_run_back_and_a_start_that_failed_is_not_repeated() {
    for (key, is_left, starts) in [
        (ERROR_BUSY, false, 1),
        (ERROR_BUSY, true, 0),
        ("host.error.timeout", true, 0),
        ("host.error.exec_failed", false, 0),
    ] {
        let host = Host::at("09:05:00");
        host.put("alice", None, &[every("10", FIRST)]).unwrap();
        host.jobs.refusal.replace(Some((key, is_left)));
        host.tick_at("09:10:00");
        host.jobs.refusal.replace(None);
        host.tick_at("09:10:05");
        host.tick_at("09:10:10");
        assert_eq!(host.started(), starts, "{key} {is_left}");
        let told: &[&str] = if starts == 1 {
            &[]
        } else {
            &["09:10 failed start x1"]
        };
        assert_eq!(host.told(), told, "{key} {is_left}");
    }
}

#[test]
fn accounts_whose_tasks_cannot_start_keep_no_other_waiting() {
    let host = Host::at("09:05:00");
    let broken = [("alice", FIRST), ("bob", SECOND), ("carol", THIRD)];
    for (name, id) in broken.into_iter().chain([("dave", FOURTH)]) {
        host.put(name, None, &[every("10", id)]).unwrap();
    }
    let state = host.base.path().join("var/lib/keel-schedule/state");
    let in_the_way = broken.map(|(name, _)| state.join(format!("{name}.state.new")));
    for folder in &in_the_way {
        fs::create_dir(folder).unwrap();
    }
    host.tick_at("09:10:00");
    let user = |host: &Host| host.jobs.started.borrow().last().unwrap().user.clone();
    let dave = JobUser::Account {
        name: "dave".to_owned(),
    };
    assert_eq!((host.started(), user(&host)), (1, dave));
    for folder in &in_the_way {
        fs::remove_dir(folder).unwrap();
    }
    host.tick_at("09:10:05");
    assert_eq!(host.started(), 4);
}

#[test]
fn a_run_of_which_nothing_is_known_after_a_power_cut_is_interrupted_and_not_repeated() {
    let host = Host::at("09:05:00");
    host.put("alice", None, &[every("10", FIRST)]).unwrap();
    host.tick_at("09:10:00");
    host.jobs.states.borrow_mut().clear();
    host.boots("two");
    host.tick_at("09:12:00");
    host.tick_at("09:12:05");
    assert_eq!(host.told(), ["09:10 interrupted - x1"]);
    assert_eq!(host.started(), 1);
}

#[test]
fn what_no_longer_fits_the_account_or_the_limits_is_not_started() {
    for (uid, policy, why) in [
        (UID + 1, json!({}), "account"),
        (UID, json!({ "run_minutes": 5 }), "limits"),
    ] {
        let mut host = Host::at("09:05:00");
        host.put("alice", None, &[every("10", FIRST)]).unwrap();
        host.uid.set(uid);
        host.policy = policy;
        host.tick_at("09:10:00");
        host.tick_at("09:10:05");
        assert_eq!(host.started(), 0);
        assert_eq!(host.told(), [format!("09:10 failed {why} x1")]);
    }
}

#[test]
fn a_task_that_is_off_runs_when_it_is_asked_for_and_not_twice_at_once() {
    let host = Host::at("09:05:00");
    let off = |id: &str, changes: Value| {
        let mut task = task(id, changes);
        task["enabled"] = json!(false);
        task
    };
    let tasks = [
        off(FIRST, json!({})),
        off(SECOND, json!({ "schedule": "@reboot" })),
        off(THIRD, json!({ "memoryMb": 4096 })),
    ];
    let print = host.put("alice", None, &tasks).unwrap();
    for (id, key) in [
        (SECOND, ERROR_ARGS),
        (THIRD, ERROR_ARGS),
        (FOURTH, ERROR_NOT_FOUND),
    ] {
        assert_eq!(host.act(RUN, id, None), Err(key.to_owned()), "{id}");
    }
    let run = host.act(RUN, FIRST, None).unwrap();
    let refused = Err(ERROR_RUNNING.to_owned());
    assert_eq!(host.act(RUN, FIRST, None), refused);
    host.tick();
    assert_eq!(host.last_job(), run.as_str().unwrap().to_lowercase());
    assert_eq!(host.act(RUN, FIRST, None), refused);
    let other = json!(FIRST);
    assert_eq!(
        host.act(STOP, FIRST, Some(&other)),
        Err(ERROR_NOT_FOUND.to_owned())
    );
    host.act(STOP, FIRST, Some(&run)).unwrap();
    host.tick_at("09:05:10");
    let waiting = host.act(RUN, FIRST, None).unwrap();
    host.act(STOP, FIRST, Some(&waiting)).unwrap();
    host.tick();
    let rows = host.rows();
    for (row, run) in rows.iter().zip([&run, &waiting]) {
        assert_eq!((&row["run"], &row["manual"]), (run, &json!(true)));
        assert_eq!(row["outcome"], json!("stopped"));
    }
    assert_eq!((rows.len(), host.started()), (2, 1));
    host.put_as("alice", Some(&print), &tasks, true).unwrap();
    assert_eq!(host.act(RUN, FIRST, None), Err(ERROR_POLICY.to_owned()));
}

#[test]
fn a_suspension_ends_what_runs_drops_what_waits_and_is_not_caught_up() {
    let host = Host::at("09:05:00");
    let tasks = [every("*/10", FIRST), every("*/10", SECOND)];
    let print = host.put("alice", None, &tasks).unwrap();
    host.tick_at("09:10:00");
    host.jobs.end(&host.last_job(), JobPhase::Succeeded, None);
    host.tick_at("09:10:05");
    host.act(RUN, SECOND, None).unwrap();
    asked(host.base.path());
    let closed = host.put_as("alice", Some(&print), &tasks, true).unwrap();
    let stop = format!("stop --no-block keel-panel-{UID}.slice");
    assert_eq!(asked(host.base.path()).last(), Some(&stop));
    let going = host.jobs.states.borrow();
    assert!(
        going
            .values()
            .all(|state| state.phase == JobPhase::Cancelled)
    );
    drop(going);
    host.tick_at("09:25:00");
    let print = host.put("alice", Some(&closed), &tasks).unwrap();
    host.tick_at("09:25:05");
    let told = host.told();
    assert_eq!(told[0], "09:10 done - x1");
    assert!(told[1].ends_with(" skipped suspended x1"), "{told:?}");
    assert_eq!(told[2], "09:10 stopped suspended x1");
    assert_eq!((told.len(), host.started()), (3, 2));
    host.tick_at("09:30:00");
    assert_eq!(host.started(), 4);

    assert_eq!(host.put("alice", Some(&print), &[]), Ok("none".to_owned()));
    host.tick_at("09:30:05");
    host.tick();
    assert_eq!(host.told()[3..], ["09:30 stopped removed x1"; 2]);
    assert!(host.state_files("state").is_empty());
}

#[test]
fn the_agent_alone_starts_and_settles_and_only_what_is_due() {
    let host = Host::at("09:05:00");
    host.put("alice", None, &[every("10", FIRST)]).unwrap();
    host.moment("09:10:00");
    let start = |planned: &str| {
        let args = json!({ "account": "alice", "task": FIRST, "plannedAt": planned });
        Host::call(&host, START, args).map_err(|error| error.key().to_owned())
    };
    let due = "2027-01-04T09:10:00Z";
    assert_eq!(start(due), Err(ERROR_POLICY.to_owned()));
    assert_eq!(host.act(SETTLE, FIRST, None), Err(ERROR_POLICY.to_owned()));
    host.is_the_agent.set(true);
    for planned in ["2027-01-04T09:00:00Z", "2027-01-04T10:10:00Z"] {
        assert_eq!(start(planned), Err(ERROR_CONFLICT.to_owned()), "{planned}");
    }
    start(due).unwrap();
    assert_eq!(start(due), Err(ERROR_CONFLICT.to_owned()));
    assert_eq!(host.act(SETTLE, FIRST, None), Err(ERROR_BUSY.to_owned()));
    assert_eq!(host.started(), 1);
}

#[test]
fn a_broken_list_or_state_starts_nothing_until_it_is_replaced_by_name() {
    let host = Host::at("09:05:00");
    let tasks = [every("10", FIRST)];
    let state = host
        .base
        .path()
        .join("var/lib/keel-schedule/state/alice.state");
    let list = host.file("alice.json");
    let print = host.put("alice", None, &tasks).unwrap();
    for broken in [&list, &state] {
        let good = fs::read(broken).unwrap();
        fs::write(broken, "half").unwrap();
        host.tick_at("09:10:00");
        assert_eq!(host.started(), 0);
        let page = Host::call(&host, "hosting.schedule.look", json!({})).unwrap();
        assert_eq!(page["round"]["problems"].as_array().unwrap().len(), 1);
        fs::write(broken, good).unwrap();
    }
    fs::write(&state, "half").unwrap();
    assert!(host.put("alice", Some(&print), &tasks).is_err());
    fs::write(&list, "half").unwrap();
    let put = |over: Option<&str>| {
        let args = json!({ "account": "alice", "over": over, "replace": true, "closed": false, "tasks": tasks });
        Host::call(&host, PUT, args).map_err(|error| error.key().to_owned())
    };
    assert_eq!(put(Some(&print)), Err(ERROR_CONFLICT.to_owned()));
    assert_eq!(fs::read_to_string(&list).unwrap(), "half");
    assert_eq!(put(None).unwrap()["fingerprint"], json!(print));
    assert_eq!(
        fs::read_to_string(host.file("alice.broken")).unwrap(),
        "half"
    );
    assert_eq!(put(None), Err(ERROR_CONFLICT.to_owned()));
    host.tick_at("10:10:00");
    assert_eq!(host.started(), 1);
}

#[test]
fn an_account_that_leaves_or_is_gone_leaves_no_run_behind() {
    let host = Host::at("09:05:00");
    host.put("alice", None, &[every("10", FIRST)]).unwrap();
    host.put("bob", None, &[every("10", SECOND)]).unwrap();
    host.tick_at("09:10:00");
    host.jobs.end(&host.last_job(), JobPhase::Succeeded, None);
    host.tick_at("09:10:05");
    asked(host.base.path());
    let leaving = host.server.leaving();
    for name in ["alice", "bob"] {
        let account = AgentAccount::new(name, UID, format!("/home/{name}"));
        leaving.leave(&host, &account).unwrap();
        leaving.leave(&host, &account).unwrap();
    }
    let mut told = asked(host.base.path());
    told.retain(|told| !told.starts_with("show "));
    let slice = format!("keel-panel-{UID}.slice");
    let ends = [
        format!("kill --signal=KILL {slice}"),
        format!("stop {slice}"),
    ];
    assert_eq!(told[..2], ends);
    assert!(host.jobs.states.borrow().is_empty());
    assert!(host.state_files("accounts").is_empty());
    assert!(host.state_files("state").is_empty());
    assert_eq!(host.state_files("results"), ["series"]);

    host.put("carol", None, &[every("20", FIRST)]).unwrap();
    for file in ["accounts/carol.json", "state/carol.state"] {
        let from = host.base.path().join("var/lib/keel-schedule").join(file);
        let text = fs::read_to_string(&from).unwrap().replace("carol", "gone");
        fs::write(&from, text).unwrap();
        fs::rename(
            &from,
            from.with_file_name(file.replace("carol", "gone").rsplit('/').next().unwrap()),
        )
        .unwrap();
    }
    host.up.set(host.up.get() + SWEEP_EVERY);
    host.tick_at("09:20:00");
    assert!(host.state_files("accounts").is_empty());
    assert!(host.state_files("state").is_empty());
    assert_eq!(host.started(), 2);
}

#[test]
fn a_run_ends_with_the_word_the_agent_has_for_it() {
    use crate::book::{Run, Stop};
    use crate::results::Outcome;
    use crate::runs::Verdict;

    let now = Utc::now();
    let run = |stop: Option<Stop>| Run {
        id: Id::generate(),
        planned_at: now,
        started_at: now,
        manual: false,
        overlapped: 0,
        boot: "one".to_owned(),
        stop,
        refused: false,
    };
    for (phase, reason, stop, is_same_boot, outcome) in [
        (
            JobPhase::Succeeded,
            None,
            Some(Stop::Asked),
            true,
            Outcome::Done,
        ),
        (
            JobPhase::Cancelled,
            None,
            Some(Stop::Asked),
            true,
            Outcome::Stopped,
        ),
        (
            JobPhase::Failed,
            Some("memory"),
            None,
            true,
            Outcome::Memory,
        ),
        (
            JobPhase::Failed,
            Some("run_time"),
            None,
            false,
            Outcome::Time,
        ),
        (
            JobPhase::Failed,
            Some("exit 1"),
            None,
            false,
            Outcome::Failed,
        ),
        (
            JobPhase::Failed,
            Some("signal KILL"),
            None,
            true,
            Outcome::Failed,
        ),
        (
            JobPhase::Failed,
            Some("signal TERM"),
            None,
            false,
            Outcome::Interrupted,
        ),
        (
            JobPhase::Failed,
            Some("signal TERM"),
            Some(Stop::Suspended),
            false,
            Outcome::Stopped,
        ),
        (
            JobPhase::Failed,
            Some("resources"),
            None,
            true,
            Outcome::Failed,
        ),
        (JobPhase::Lost, None, None, true, Outcome::Interrupted),
        (
            JobPhase::Lost,
            None,
            Some(Stop::Asked),
            true,
            Outcome::Stopped,
        ),
    ] {
        let mut state = JobState::new(phase, now);
        state.reason = reason.map(str::to_owned);
        let verdict = Verdict::of(&run(stop), Some(&state), is_same_boot);
        assert_eq!(verdict.outcome, outcome, "{phase:?} {reason:?} {stop:?}");
    }
    assert_eq!(
        serde_json::to_value(Outcome::Interrupted).unwrap(),
        json!("interrupted")
    );
}
