use std::collections::BTreeSet;
use std::path::Path;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use keel_sdk::prelude::*;
use keel_sdk::sea_orm::{ConnectionTrait, TransactionTrait};
use keel_sdk::system::{Frame, TaskRunner, TaskSpec};
use keel_sdk::types::{TaskProgress, TaskState, TaskTitle, Via};
use keel_sdk::{Registrar, TaskHandle, TaskStop};
use keel_system::tasks::api::{Drain, Quiesced};
use keel_system::tasks::{
    ERROR_FINISHED, ERROR_INTERRUPTED, ERROR_NOT_FOUND, FRAME_KIND, MODULE, SECTION, log_path,
};
use keel_testkit::{EventStream, Harness, Who, tokio};
use tokio::sync::broadcast::Receiver;

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde")]
#[schemars(crate = "keel_sdk::schemars")]
struct Nothing {}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde")]
#[schemars(crate = "keel_sdk::schemars")]
struct Counted {
    counted: u64,
    login: String,
    via: Via,
    task: Option<Id>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde")]
#[schemars(crate = "keel_sdk::schemars")]
struct Paced {
    steps: u64,
    pace: u64,
    hold: Option<u64>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde")]
#[schemars(crate = "keel_sdk::schemars")]
struct Stepped {
    steps: u64,
    from: u64,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde")]
#[schemars(crate = "keel_sdk::schemars")]
struct Cursor {
    next: u64,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde")]
#[schemars(crate = "keel_sdk::schemars")]
struct Sealed {
    label: String,
    #[schemars(extend("x-keel" = json!({ "secret": true })))]
    password: Secret,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde")]
#[schemars(crate = "keel_sdk::schemars")]
struct Unsealed {
    label: String,
    length: usize,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde")]
#[schemars(crate = "keel_sdk::schemars")]
struct Guarded {
    label: String,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde")]
#[schemars(crate = "keel_sdk::schemars")]
struct Passed {
    label: String,
    task: Option<Id>,
}

static TIMELINE: Mutex<Vec<(String, &'static str, Instant)>> = Mutex::new(Vec::new());

fn mark(task: &TaskHandle, what: &'static str) {
    TIMELINE
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push((task.id().to_string(), what, Instant::now()));
}

fn moment(id: Id, what: &str) -> Instant {
    TIMELINE
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .find(|(task, mark, _)| *task == id.to_string() && *mark == what)
        .map(|(_, _, at)| *at)
        .unwrap_or_else(|| panic!("no {what} mark for {id}"))
}

fn moments(id: Id, what: &str) -> usize {
    TIMELINE
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .filter(|(task, mark, _)| *task == id.to_string() && *mark == what)
        .count()
}

static RELEASED: Mutex<BTreeSet<Id>> = Mutex::new(BTreeSet::new());

fn release(id: Id) {
    RELEASED
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(id);
}

fn released(task: &TaskHandle) -> bool {
    RELEASED
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .contains(&task.id())
}

type Sight = (Option<TaskStop>, bool, bool);

const UNDISTURBED: Sight = (None, false, false);
const PRESSED: Sight = (Some(TaskStop::Cancelled), true, true);
const DRAINED: Sight = (Some(TaskStop::Interrupted), false, true);

static WATCHED: Mutex<Vec<(Id, Sight)>> = Mutex::new(Vec::new());

fn sights(id: Id) -> Vec<Sight> {
    WATCHED
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .filter(|(task, _)| *task == id)
        .map(|(_, sight)| *sight)
        .collect()
}

async fn wait_sight(id: Id, sight: Sight) {
    tokio::time::timeout(Duration::from_secs(30), async {
        while sights(id).last() != Some(&sight) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("the job {id} saw {:?}, not {sight:?}", sights(id)));
}

static PROBE: ModuleDef = ModuleDef {
    id: "probe",
    version: "0.1.0",
    sdk: keel_sdk::VERSION,
    requires: &["task"],
    migrations: None,
    init,
};

static LATE: ModuleDef = ModuleDef {
    id: "late",
    version: "0.1.0",
    sdk: keel_sdk::VERSION,
    requires: &["task"],
    migrations: None,
    init: late,
};

fn late(r: &mut Registrar) -> Result<()> {
    r.start(|_| async {
        tokio::time::sleep(Duration::from_millis(1800)).await;
        Ok(())
    });
    Ok(())
}

fn init(r: &mut Registrar) -> Result<()> {
    r.function(
        function::<Nothing, Counted>("probe.count")
            .kind(Kind::Action)
            .level(Level::User)
            .unowned()
            .handler(|call: Call<Nothing>| async move {
                let principal = call.principal();
                let Some(task) = call.task() else {
                    return Ok(Counted {
                        counted: 0,
                        login: principal.login.clone(),
                        via: principal.via.clone(),
                        task: None,
                    });
                };
                for step in 1..=3 {
                    task.progress(step, Some(3), Some(&format!("step {step}")))
                        .await?;
                    if step < 3 {
                        task.log(&format!("counted {step}")).await?;
                    }
                }
                Ok(Counted {
                    counted: 3,
                    login: principal.login.clone(),
                    via: principal.via.clone(),
                    task: Some(task.id()),
                })
            }),
    )
    .function(paced("probe.paced", "slow", true))
    .function(paced("probe.stubborn", "stubborn", false))
    .function(paced("probe.quick", "quick", true))
    .function(watch())
    .function(
        function::<Nothing, Nothing>("probe.fragile")
            .kind(Kind::Action)
            .level(Level::User)
            .unowned()
            .handler(|call: Call<Nothing>| async move {
                assert!(call.task().is_none(), "the glass broke");
                Ok(Nothing {})
            }),
    )
    .function(
        function::<Sealed, Unsealed>("probe.sealed")
            .kind(Kind::Action)
            .level(Level::User)
            .unowned()
            .handler(|call: Call<Sealed>| async move {
                Ok(Unsealed {
                    label: call.params().label.clone(),
                    length: call.params().password.expose().len(),
                })
            }),
    )
    .function(
        function::<Guarded, Passed>("probe.guarded")
            .kind(Kind::Action)
            .level(Level::User)
            .unowned()
            .handler(|call: Call<Guarded>| async move {
                Ok(Passed {
                    label: call.params().label.clone(),
                    task: call.task().map(TaskHandle::id),
                })
            }),
    )
    .function(
        function::<Guarded, Passed>("probe.garbled")
            .kind(Kind::Action)
            .level(Level::User)
            .unowned()
            .handler(|call: Call<Guarded>| async move {
                let task = call
                    .task()
                    .ok_or_else(|| KeelError::internal("probe.error.inline"))?;
                let label = format!("{}\0", call.params().label);
                task.progress(1, None, Some(&label)).await?;
                if call.params().label == "refused" {
                    return Err(KeelError::conflict("probe.error.garbled").param("label", label));
                }
                Ok(Passed { label, task: None })
            }),
    )
    .within("probe.guarded", |call: Call<Value>| async move {
        call.tx()?;
        let label = &call.params()["label"];
        if *label == json!("veto") {
            return Err(KeelError::conflict("probe.error.veto")
                .param("label", label.clone())
                .field("label"));
        }
        Ok(())
    });
    Ok(())
}

fn watch() -> FunctionDef {
    function::<Nothing, Nothing>("probe.watch")
        .kind(Kind::Action)
        .level(Level::User)
        .unowned()
        .handler(|call: Call<Nothing>| async move {
            let task = call
                .task()
                .ok_or_else(|| KeelError::internal("probe.error.inline"))?;
            let mut chosen = None;
            loop {
                let stop = task.stop();
                chosen = chosen.or(stop);
                let sight = (stop, task.is_cancelled(), task.is_stopping());
                WATCHED
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push((task.id(), sight));
                if released(task) {
                    mark(task, "stopped");
                    return Err(task.stopped(chosen.unwrap_or(TaskStop::Interrupted)));
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
}

fn paced(name: &str, class: &str, resumable: bool) -> FunctionDef {
    let builder = function::<Paced, Stepped>(name)
        .kind(Kind::Action)
        .level(Level::User)
        .unowned()
        .class(class);
    let builder = if resumable {
        builder.resumable()
    } else {
        builder
    };
    builder.handler(|call: Call<Paced>| async move {
        let task = call
            .task()
            .ok_or_else(|| KeelError::internal("probe.error.inline"))?;
        let steps = call.params().steps;
        let pace = Duration::from_millis(call.params().pace);
        let hold = call.params().hold;
        let from = task
            .resume_from::<Cursor>()?
            .map(|cursor| cursor.next)
            .unwrap_or_default();
        mark(task, "start");
        for step in from..steps {
            tokio::time::sleep(pace).await;
            if let Some(stop) = task.stop() {
                task.checkpoint(&Cursor { next: step }).await?;
                mark(task, "stopped");
                return Err(task.stopped(stop));
            }
            task.progress(step + 1, Some(steps), Some(&format!("step {step}")))
                .await?;
            task.log(&format!("step {step}")).await?;
            task.checkpoint(&Cursor { next: step + 1 }).await?;
            if hold == Some(step + 1) {
                while !released(task) && !task.is_stopping() {
                    tokio::time::sleep(pace).await;
                }
            }
        }
        mark(task, "end");
        Ok(Stepped { steps, from })
    })
}

fn runner(harness: &Harness) -> Arc<dyn TaskRunner> {
    harness
        .registry()
        .services()
        .get::<dyn TaskRunner>()
        .expect("the tasks module provides the runner")
}

fn drain(harness: &Harness) -> Arc<Drain> {
    harness
        .registry()
        .services()
        .get::<Drain>()
        .expect("the tasks module provides the drain")
}

fn listen(harness: &Harness) -> Receiver<Frame> {
    harness.live_events()
}

fn spec(harness: &Harness, who: Who, function: &str, params: Value, class: &str) -> TaskSpec {
    TaskSpec {
        function: function.to_owned(),
        params,
        principal: harness.principal(who).clone(),
        class: class.to_owned(),
        sequence: Vec::new(),
        resumable: !matches!(
            function,
            "probe.stubborn" | "probe.count" | "probe.sealed" | "probe.guarded" | "probe.garbled"
        ),
        request_id: Some(format!("req-{function}")),
    }
}

async fn spawn(harness: &Harness, spec: TaskSpec) -> Id {
    runner(harness).spawn(spec).await.expect("spawned")
}

async fn spawn_held(harness: &Harness, class: &str, keys: &[&str]) -> Id {
    let params = json!({ "steps": 1, "pace": 10, "hold": 1 });
    let spec = TaskSpec {
        sequence: keys.iter().map(|key| (*key).to_owned()).collect(),
        ..spec(harness, Who::A1, "probe.paced", params, class)
    };
    spawn(harness, spec).await
}

async fn states(harness: &Harness, ids: &[Id]) -> Vec<String> {
    let mut states = Vec::new();
    for id in ids {
        states.push(column(harness, *id, "state").await);
    }
    states
}

async fn wait_state(harness: &Harness, id: Id, state: TaskState) {
    tokio::time::timeout(Duration::from_secs(30), async {
        while column(harness, id, "state").await != state.as_str() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("the job {id} did not become {state}"));
}

async fn wait_final(harness: &Harness, id: Id) -> TaskState {
    tokio::time::timeout(Duration::from_secs(30), drain(harness).wait(id))
        .await
        .expect("the job ends in time")
        .expect("the state is read")
}

async fn wait_progress(harness: &Harness, id: Id, at_least: u64) {
    let sql = format!("SELECT progress_done::text FROM task_job WHERE id = '{id}'");
    for _ in 0..300 {
        let rows = harness.database().rows(&sql).await;
        if rows
            .first()
            .and_then(|done| done.parse::<u64>().ok())
            .is_some_and(|done| done >= at_least)
        {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("the job {id} did not reach {at_least} steps");
}

async fn frames_until(
    listener: &mut Receiver<Frame>,
    id: Id,
    state: TaskState,
) -> Vec<TaskProgress> {
    let mut seen = Vec::new();
    loop {
        let frame = tokio::time::timeout(Duration::from_secs(30), listener.recv())
            .await
            .expect("a frame arrives in time")
            .expect("the bus is open");
        assert_eq!(frame.kind, FRAME_KIND);
        let progress: TaskProgress =
            keel_sdk::serde_json::from_value(frame.data).expect("a progress frame");
        if progress.id != id {
            continue;
        }
        let done = progress.state == state;
        seen.push(progress);
        if done {
            return seen;
        }
    }
}

async fn column(harness: &Harness, id: Id, column: &str) -> String {
    harness
        .database()
        .rows(&format!(
            "SELECT coalesce({column}::text, 'null') FROM task_job WHERE id = '{id}'"
        ))
        .await
        .into_iter()
        .next()
        .unwrap_or_else(|| panic!("no row for {id}"))
}

fn log_lines(data_dir: &Path, id: Id) -> Vec<String> {
    std::fs::read_to_string(log_path(data_dir, id))
        .unwrap_or_default()
        .lines()
        .map(|line| {
            line.split_once(' ')
                .map(|(_, rest)| rest.to_owned())
                .unwrap_or_default()
        })
        .collect()
}

async fn boot() -> Harness {
    Harness::new().module(&MODULE).module(&PROBE).boot().await
}

#[tokio::test]
async fn a_spawned_job_runs_under_the_stored_principal_and_records_progress_steps_and_log_lines() {
    let harness = boot().await;
    let mut listener = listen(&harness);
    let a1 = harness.principal(Who::A1).clone();
    let id = runner(&harness)
        .spawn(spec(&harness, Who::A1, "probe.count", json!({}), "default"))
        .await
        .expect("the job is spawned");
    assert_eq!(wait_final(&harness, id).await, TaskState::Done);
    assert_eq!(
        runner(&harness).state(id).await.expect("the state"),
        TaskState::Done
    );

    let result: Value = keel_sdk::serde_json::from_str(&column(&harness, id, "result_json").await)
        .expect("the result is stored");
    assert_eq!(result["counted"], json!(3));
    assert_eq!(result["login"], json!(a1.login));
    assert_eq!(result["via"], json!("internal"));
    assert_eq!(result["task"], json!(id.to_string()));
    assert_eq!(
        column(&harness, id, "principal_id").await,
        a1.id.to_string()
    );
    assert_eq!(
        column(&harness, id, "account_id").await,
        a1.account_id.to_string()
    );
    assert_eq!(column(&harness, id, "class").await, "default");
    assert_eq!(column(&harness, id, "request_id").await, "req-probe.count");
    assert_eq!(column(&harness, id, "progress_done").await, "3");
    assert_eq!(column(&harness, id, "progress_total").await, "3");
    assert_eq!(column(&harness, id, "message").await, "step 3");
    assert_ne!(column(&harness, id, "started_at").await, "null");
    assert_ne!(column(&harness, id, "finished_at").await, "null");

    let steps = harness
        .database()
        .rows(&format!(
            "SELECT seq || ' ' || done || '/' || coalesce(total::text, '-') || ' ' || coalesce(message, '') FROM task_step WHERE job_id = '{id}' ORDER BY seq"
        ))
        .await;
    assert_eq!(steps, ["1 1/3 step 1", "2 2/3 step 2", "3 3/3 step 3"]);
    assert_eq!(
        log_lines(harness.data_dir(), id),
        ["counted 1", "counted 2"]
    );
    let stamped = std::fs::read_to_string(log_path(harness.data_dir(), id)).expect("the log");
    let stamp = harness
        .clock()
        .now()
        .to_rfc3339_opts(keel_sdk::chrono::SecondsFormat::Millis, true);
    assert!(stamped.starts_with(&stamp), "{stamped}");

    let frames = frames_until(&mut listener, id, TaskState::Done).await;
    let states: Vec<(TaskState, u64)> = frames
        .iter()
        .map(|frame| (frame.state, frame.done))
        .collect();
    assert_eq!(
        states,
        [
            (TaskState::Queued, 0),
            (TaskState::Running, 0),
            (TaskState::Running, 1),
            (TaskState::Running, 2),
            (TaskState::Running, 3),
            (TaskState::Done, 3),
        ]
    );
    assert!(frames.iter().all(|frame| frame.function == "probe.count"));
    let inline = harness.call(Who::A1, "probe.count", json!({})).await;
    assert_eq!(inline.data().expect("inline")["task"], json!(null));
    harness.finish().await;
}

async fn progress_until(stream: &mut EventStream, id: Id, state: TaskState) -> Vec<TaskProgress> {
    let mut seen = Vec::new();
    loop {
        let frame = stream.next_event().await;
        if frame.event.as_deref() != Some(FRAME_KIND) {
            continue;
        }
        assert_eq!(frame.id, None, "{frame:?}");
        let progress: TaskProgress =
            keel_sdk::serde_json::from_value(frame.json()).expect("a progress frame");
        if progress.id != id {
            continue;
        }
        let done = progress.state == state;
        seen.push(progress);
        if done {
            return seen;
        }
    }
}

#[tokio::test]
async fn task_progress_frames_of_a_job_arrive_on_the_owners_stream_in_order() {
    let harness = boot().await;
    let http = harness.http().await;
    let mut owner = http.events(Who::A1, None).await;
    let mut other = http.events(Who::A2, None).await;
    let mut admin = http.events(Who::Admin, None).await;
    for stream in [&mut owner, &mut other, &mut admin] {
        assert_eq!(stream.status(), 200);
        assert!(stream.next().await.is_comment());
    }
    let id = runner(&harness)
        .spawn(spec(&harness, Who::A1, "probe.count", json!({}), "default"))
        .await
        .expect("the job is spawned");
    assert_eq!(wait_final(&harness, id).await, TaskState::Done);
    let frames = progress_until(&mut owner, id, TaskState::Done).await;
    let states: Vec<(TaskState, u64)> = frames
        .iter()
        .map(|frame| (frame.state, frame.done))
        .collect();
    assert_eq!(
        states,
        [
            (TaskState::Queued, 0),
            (TaskState::Running, 0),
            (TaskState::Running, 1),
            (TaskState::Running, 2),
            (TaskState::Running, 3),
            (TaskState::Done, 3),
        ]
    );
    assert!(frames.iter().all(|frame| frame.function == "probe.count"));
    assert_eq!(frames[2].message.as_deref(), Some("step 1"));
    assert_eq!(frames[2].total, Some(3));
    let mirrored = progress_until(&mut admin, id, TaskState::Done).await;
    assert_eq!(
        mirrored, frames,
        "the admin's stream carries the same frames"
    );
    assert!(
        other.quiet(Duration::from_millis(700)).await,
        "another user's stream carries no frame of the job"
    );
    drop((owner, other, admin));
    http.stop().await.expect("the server stops");
    harness.finish().await;
}

#[tokio::test]
async fn a_cancelled_job_stops_at_its_next_checkpoint_and_ends_cancelled() {
    let harness = boot().await;
    let runner = runner(&harness);
    let running = runner
        .spawn(spec(
            &harness,
            Who::A1,
            "probe.paced",
            json!({ "steps": 40, "pace": 50, "hold": 2 }),
            "slow",
        ))
        .await
        .expect("spawned");
    let queued = runner
        .spawn(spec(
            &harness,
            Who::A1,
            "probe.paced",
            json!({ "steps": 2, "pace": 10 }),
            "slow",
        ))
        .await
        .expect("spawned");
    wait_progress(&harness, running, 2).await;
    assert_eq!(
        runner.state(queued).await.expect("state"),
        TaskState::Queued
    );
    runner
        .cancel(queued)
        .await
        .expect("a queued job is cancelled at once");
    assert_eq!(
        runner.state(queued).await.expect("state"),
        TaskState::Cancelled
    );
    let again = runner.cancel(queued).await.expect_err("it has ended");
    assert_eq!(again.key(), ERROR_FINISHED);
    assert_eq!(again.params()["state"], json!("cancelled"));

    runner.cancel(running).await.expect("the flag is set");
    assert_eq!(wait_final(&harness, running).await, TaskState::Cancelled);
    let done: u64 = column(&harness, running, "progress_done")
        .await
        .parse()
        .expect("a number");
    assert!((2..40).contains(&done), "{done}");
    let checkpoint: Value =
        keel_sdk::serde_json::from_str(&column(&harness, running, "checkpoint_json").await)
            .expect("the checkpoint");
    assert_eq!(checkpoint["next"], json!(done));
    assert_eq!(column(&harness, running, "error_json").await, "null");
    assert_eq!(column(&harness, running, "result_json").await, "null");
    assert_eq!(
        log_lines(harness.data_dir(), running).len(),
        usize::try_from(done).expect("fits")
    );
    let stopped = moment(running, "stopped");
    let started = moment(running, "start");
    assert!(stopped > started);
    let unknown = runner
        .cancel(Id::generate())
        .await
        .expect_err("no such job");
    assert_eq!(unknown.key(), "task.error.not_found");
    harness.finish().await;
}

#[tokio::test]
async fn a_job_running_at_stop_is_interrupted_and_a_resumable_one_restarts_from_its_checkpoint() {
    let dir = tempfile::tempdir().expect("a data directory");
    let first = Harness::new()
        .module(&MODULE)
        .module(&PROBE)
        .data_dir(dir.path())
        .boot()
        .await;
    let runner = runner(&first);
    let resumable = runner
        .spawn(spec(
            &first,
            Who::A1,
            "probe.paced",
            json!({ "steps": 6, "pace": 100, "hold": 2 }),
            "slow",
        ))
        .await
        .expect("spawned");
    let stubborn = runner
        .spawn(spec(
            &first,
            Who::A2,
            "probe.stubborn",
            json!({ "steps": 6, "pace": 100, "hold": 2 }),
            "stubborn",
        ))
        .await
        .expect("spawned");
    wait_progress(&first, resumable, 2).await;
    wait_progress(&first, stubborn, 2).await;
    let database = first.stop().await;

    let states = database
        .rows(&format!(
            "SELECT id || ' ' || state || ' ' || progress_done || ' ' || coalesce(error_json->>'key', '-') FROM task_job WHERE id IN ('{resumable}', '{stubborn}') ORDER BY id"
        ))
        .await;
    for line in &states {
        assert!(line.contains(" interrupted "), "{line}");
        assert!(line.ends_with(ERROR_INTERRUPTED), "{line}");
    }
    let resumed_from: u64 = database
        .rows(&format!(
            "SELECT progress_done::text FROM task_job WHERE id = '{resumable}'"
        ))
        .await[0]
        .parse()
        .expect("a number");
    assert!((2..6).contains(&resumed_from), "{resumed_from}");
    assert_eq!(
        database
            .rows(&format!(
                "SELECT checkpoint_json->>'next' FROM task_job WHERE id = '{resumable}'"
            ))
            .await,
        [resumed_from.to_string()]
    );

    let crashed = database
        .rows(&format!(
            "UPDATE task_job SET state = 'running', error_json = NULL, finished_at = NULL WHERE id IN ('{resumable}', '{stubborn}') RETURNING id"
        ))
        .await;
    assert_eq!(crashed.len(), 2);

    let second = Harness::new()
        .module(&MODULE)
        .module(&PROBE)
        .data_dir(dir.path())
        .database(database)
        .boot()
        .await;
    assert_eq!(wait_final(&second, resumable).await, TaskState::Done);
    assert_eq!(wait_final(&second, stubborn).await, TaskState::Interrupted);
    let result: Value =
        keel_sdk::serde_json::from_str(&column(&second, resumable, "result_json").await)
            .expect("the result");
    assert_eq!(result["from"], json!(resumed_from));
    assert_eq!(result["steps"], json!(6));
    assert_eq!(column(&second, resumable, "progress_done").await, "6");
    assert_eq!(column(&second, resumable, "error_json").await, "null");
    let lines = log_lines(dir.path(), resumable);
    let expected: Vec<String> = (0..6).map(|step| format!("step {step}")).collect();
    assert_eq!(lines, expected);

    let stubborn_error: Value =
        keel_sdk::serde_json::from_str(&column(&second, stubborn, "error_json").await)
            .expect("the error");
    assert_eq!(stubborn_error["key"], json!(ERROR_INTERRUPTED));
    assert_eq!(column(&second, stubborn, "result_json").await, "null");
    let stubborn_done: u64 = column(&second, stubborn, "progress_done")
        .await
        .parse()
        .expect("a number");
    assert!((2..6).contains(&stubborn_done), "{stubborn_done}");
    assert_eq!(
        log_lines(dir.path(), stubborn).len(),
        usize::try_from(stubborn_done).expect("fits")
    );
    second.finish().await;
}

#[tokio::test]
async fn stop_lets_a_running_job_reach_its_checkpoint_and_leaves_queued_jobs_for_the_next_start() {
    let dir = tempfile::tempdir().expect("a data directory");
    let first = Harness::new()
        .module(&MODULE)
        .module(&PROBE)
        .data_dir(dir.path())
        .boot()
        .await;
    let runner = runner(&first);
    let running = runner
        .spawn(spec(
            &first,
            Who::A1,
            "probe.paced",
            json!({ "steps": 8, "pace": 100, "hold": 1 }),
            "slow",
        ))
        .await
        .expect("spawned");
    let waiting = runner
        .spawn(spec(
            &first,
            Who::A1,
            "probe.paced",
            json!({ "steps": 3, "pace": 10 }),
            "slow",
        ))
        .await
        .expect("spawned");
    wait_progress(&first, running, 1).await;
    let database = first.stop().await;

    let stopped = moment(running, "stopped");
    let states = database
        .rows(&format!(
            "SELECT id || ' ' || state || ' ' || progress_done || ' ' || coalesce(checkpoint_json->>'next', '-') FROM task_job WHERE id IN ('{running}', '{waiting}') ORDER BY created_at, id"
        ))
        .await;
    let interrupted = states
        .iter()
        .find(|line| line.starts_with(&running.to_string()))
        .expect("the running row");
    let parts: Vec<&str> = interrupted.split(' ').collect();
    assert_eq!(parts[1], "interrupted");
    assert_eq!(
        parts[2], parts[3],
        "the checkpoint matches the progress: {interrupted}"
    );
    let done: u64 = parts[2].parse().expect("a number");
    assert!((1..8).contains(&done), "{interrupted}");
    assert_eq!(
        states
            .iter()
            .find(|line| line.starts_with(&waiting.to_string()))
            .map(|line| line.split(' ').nth(1).unwrap_or_default()),
        Some("queued")
    );
    assert!(stopped.elapsed() < Duration::from_secs(10));

    let second = Harness::new()
        .module(&MODULE)
        .module(&PROBE)
        .data_dir(dir.path())
        .database(database)
        .boot()
        .await;
    assert_eq!(wait_final(&second, waiting).await, TaskState::Done);
    assert_eq!(wait_final(&second, running).await, TaskState::Done);
    tokio::time::timeout(Duration::from_secs(30), drain(&second).drain())
        .await
        .expect("the queue drains")
        .expect("the drain is read");
    let expected: Vec<String> = (0..8).map(|step| format!("step {step}")).collect();
    assert_eq!(log_lines(dir.path(), running), expected);
    let result: Value =
        keel_sdk::serde_json::from_str(&column(&second, running, "result_json").await)
            .expect("the result");
    assert_eq!(result["from"], json!(done));
    second.finish().await;
}

#[tokio::test]
async fn jobs_of_two_classes_run_concurrently_while_jobs_of_one_class_run_in_order() {
    let harness = boot().await;
    let runner = runner(&harness);
    let slow_one = runner
        .spawn(spec(
            &harness,
            Who::A1,
            "probe.paced",
            json!({ "steps": 2, "pace": 10, "hold": 1 }),
            "slow",
        ))
        .await
        .expect("spawned");
    wait_progress(&harness, slow_one, 1).await;
    let slow_two = runner
        .spawn(spec(
            &harness,
            Who::A1,
            "probe.paced",
            json!({ "steps": 1, "pace": 10 }),
            "slow",
        ))
        .await
        .expect("spawned");
    let quick = runner
        .spawn(spec(
            &harness,
            Who::A2,
            "probe.quick",
            json!({ "steps": 1, "pace": 10 }),
            "quick",
        ))
        .await
        .expect("spawned");
    assert_eq!(wait_final(&harness, quick).await, TaskState::Done);
    assert_eq!(
        runner.state(slow_one).await.expect("state"),
        TaskState::Running
    );
    assert_eq!(
        runner.state(slow_two).await.expect("state"),
        TaskState::Queued
    );
    release(slow_one);
    assert_eq!(wait_final(&harness, slow_one).await, TaskState::Done);
    assert_eq!(wait_final(&harness, slow_two).await, TaskState::Done);
    assert!(moment(quick, "end") < moment(slow_one, "end"));
    assert!(moment(slow_two, "start") >= moment(slow_one, "end"));
    tokio::time::timeout(Duration::from_secs(30), drain(&harness).drain())
        .await
        .expect("the queue drains")
        .expect("the drain is read");
    harness.finish().await;
}

#[tokio::test]
async fn jobs_of_one_class_spawned_within_one_clock_tick_run_in_spawn_order() {
    let harness = boot().await;
    let runner = runner(&harness);
    let mut ids = Vec::new();
    for _ in 0..6 {
        let id = runner
            .spawn(spec(
                &harness,
                Who::A1,
                "probe.paced",
                json!({ "steps": 1, "pace": 10 }),
                "slow",
            ))
            .await
            .expect("spawned");
        ids.push(id);
    }
    for id in &ids {
        assert_eq!(wait_final(&harness, *id).await, TaskState::Done);
    }
    let created: Vec<String> = harness
        .database()
        .rows("SELECT DISTINCT created_at::text FROM task_job")
        .await;
    assert_eq!(created.len(), 1, "{created:?}");
    let keyed = harness
        .database()
        .rows("SELECT id FROM task_job WHERE sequence IS NOT NULL")
        .await;
    assert!(keyed.is_empty(), "{keyed:?}");
    for pair in ids.windows(2) {
        assert!(
            moment(pair[0], "end") <= moment(pair[1], "start"),
            "{} ran before {}",
            pair[1],
            pair[0]
        );
    }
    tokio::time::timeout(Duration::from_secs(30), drain(&harness).drain())
        .await
        .expect("the queue drains")
        .expect("the drain is read");
    harness.finish().await;
}

#[tokio::test]
async fn the_button_reads_as_cancelled_a_drain_as_interrupted_and_both_as_cancelled() {
    let harness = boot().await;
    let runner = runner(&harness);
    let watch = |class| spec(&harness, Who::A1, "probe.watch", json!({}), class);
    let pressed = spawn(&harness, watch("pressed")).await;
    let drained = spawn(&harness, watch("drained")).await;
    wait_sight(pressed, UNDISTURBED).await;
    wait_sight(drained, UNDISTURBED).await;
    runner.cancel(pressed).await.expect("the button is pressed");
    wait_sight(pressed, PRESSED).await;
    let quiescing = quiescing(&harness);
    wait_sight(drained, DRAINED).await;
    runner.cancel(drained).await.expect("the button is pressed");
    wait_sight(drained, PRESSED).await;
    release(pressed);
    release(drained);
    let quiesced = quiescing.await.expect("the drain ends");
    assert!(quiesced.still_running.is_empty(), "{quiesced:?}");
    harness.finish().await;
}

#[tokio::test]
async fn a_button_pressed_after_the_job_chose_interrupted_ends_it_cancelled_when_the_queue_resumes()
{
    let harness = boot().await;
    let watch = spec(&harness, Who::A1, "probe.watch", json!({}), "watch");
    let id = spawn(&harness, watch).await;
    wait_sight(id, UNDISTURBED).await;
    let quiescing = quiescing(&harness);
    wait_sight(id, DRAINED).await;
    runner(&harness)
        .cancel(id)
        .await
        .expect("the button is pressed");
    wait_sight(id, PRESSED).await;
    release(id);
    let quiesced = quiescing.await.expect("the drain ends");
    assert!(quiesced.still_running.is_empty(), "{quiesced:?}");
    assert_eq!(column(&harness, id, "state").await, "interrupted");
    let error = column(&harness, id, "error_json->>'key'").await;
    assert_eq!(error, ERROR_INTERRUPTED);

    let seen = sights(id).len();
    drain(&harness).resume().expect("the runner started");
    wait_state(&harness, id, TaskState::Cancelled).await;
    assert_eq!(sights(id)[seen..], [PRESSED]);
    assert_eq!(column(&harness, id, "error_json").await, "null");
    harness.finish().await;
}

#[tokio::test]
async fn a_button_pressed_on_an_interrupted_job_is_kept_for_the_resume_unless_the_job_has_ended() {
    let harness = boot().await;
    let runner = runner(&harness);
    let params = json!({ "steps": 3, "pace": 10, "hold": 2 });
    let paced = |func, class| spec(&harness, Who::A1, func, params.clone(), class);
    let resumable = spawn(&harness, paced("probe.paced", "slow")).await;
    let stubborn = spawn(&harness, paced("probe.stubborn", "stubborn")).await;
    wait_progress(&harness, resumable, 2).await;
    wait_progress(&harness, stubborn, 2).await;
    let quiesced = quiescing(&harness).await.expect("the drain ends");
    assert!(quiesced.still_running.is_empty(), "{quiesced:?}");

    runner
        .cancel(resumable)
        .await
        .expect("the button is pressed");
    let ended = runner.cancel(stubborn).await.expect_err("it has ended");
    assert_eq!(ended.key(), ERROR_FINISHED);
    let both = [resumable, stubborn];
    assert_eq!(states(&harness, &both).await, ["interrupted"; 2]);

    drain(&harness).resume().expect("the runner started");
    wait_state(&harness, resumable, TaskState::Cancelled).await;
    assert_eq!(moments(resumable, "stopped"), 2);
    assert_eq!(column(&harness, resumable, "progress_done").await, "2");
    assert_eq!(column(&harness, stubborn, "state").await, "interrupted");
    harness.finish().await;
}

#[tokio::test]
async fn a_queued_job_that_began_is_cancelled_through_its_handler_after_a_restart_too() {
    let first = boot().await;
    let params = json!({ "steps": 3, "pace": 10, "hold": 2 });
    let id = spawn(&first, spec(&first, Who::A1, "probe.paced", params, "slow")).await;
    wait_progress(&first, id, 2).await;
    let quiesced = quiescing(&first).await.expect("the drain ends");
    assert!(quiesced.still_running.is_empty(), "{quiesced:?}");
    let queued = first
        .database()
        .rows(&format!(
            "UPDATE task_job SET state = 'queued', error_json = NULL, finished_at = NULL WHERE id = '{id}' AND state = 'interrupted' RETURNING id"
        ))
        .await;
    assert_eq!(queued, [id.to_string()]);
    runner(&first)
        .cancel(id)
        .await
        .expect("the button is pressed");
    assert_eq!(column(&first, id, "state").await, "queued");
    let database = first.stop().await;

    let second = Harness::new()
        .module(&MODULE)
        .module(&PROBE)
        .database(database)
        .boot()
        .await;
    wait_state(&second, id, TaskState::Cancelled).await;
    assert_eq!((moments(id, "start"), moments(id, "stopped")), (2, 2));
    assert_eq!(column(&second, id, "progress_done").await, "2");
    second.finish().await;
}

#[tokio::test]
async fn a_job_whose_handler_panics_fails_and_leaves_its_class_to_the_next() {
    let harness = boot().await;
    let of_class = |func| spec(&harness, Who::A1, func, json!({}), "fragile");
    let broken = spawn(&harness, of_class("probe.fragile")).await;
    let next = spawn(&harness, of_class("probe.count")).await;
    assert_eq!(wait_final(&harness, next).await, TaskState::Done);
    assert_eq!(column(&harness, broken, "state").await, "failed");
    let error = column(&harness, broken, "error_json").await;
    assert!(error.contains("keel.error.internal"), "{error}");
    assert!(!error.contains("the glass broke"), "{error}");
    harness.finish().await;
}

fn quiescing(harness: &Harness) -> tokio::task::JoinHandle<Quiesced> {
    let drain = drain(harness);
    tokio::spawn(async move {
        drain
            .quiesce(Id::generate())
            .await
            .expect("the runner started")
    })
}

#[tokio::test]
async fn after_a_resume_a_resumable_job_goes_on_from_its_checkpoint_and_another_stays_interrupted()
{
    let harness = boot().await;
    let params = json!({ "steps": 3, "pace": 10, "hold": 2 });
    let paced = |func, class| spec(&harness, Who::A1, func, params.clone(), class);
    let resumable = spawn(&harness, paced("probe.paced", "slow")).await;
    let stubborn = spawn(&harness, paced("probe.stubborn", "stubborn")).await;
    wait_progress(&harness, resumable, 2).await;
    wait_progress(&harness, stubborn, 2).await;
    let quiesced = quiescing(&harness).await.expect("the drain ends");
    assert!(quiesced.still_running.is_empty(), "{quiesced:?}");
    let both = [resumable, stubborn];
    assert_eq!(states(&harness, &both).await, ["interrupted"; 2]);

    let drain = drain(&harness);
    drain.resume().expect("the runner started");
    wait_state(&harness, resumable, TaskState::Done).await;
    assert_eq!(
        column(&harness, resumable, "result_json->>'from'").await,
        "2"
    );
    assert_eq!(column(&harness, resumable, "error_json").await, "null");
    assert_eq!(column(&harness, stubborn, "state").await, "interrupted");

    let database = harness.stop().await;
    drain.resume().expect("the runner started");
    assert!(
        drain.is_quiesced().expect("the runner started"),
        "a shutdown is not lifted"
    );
    database.finish().await;
}

#[tokio::test]
async fn a_resumable_job_that_returns_after_the_resume_is_queued_again_once() {
    let harness = boot().await;
    let watch = spec(&harness, Who::A1, "probe.watch", json!({}), "watch");
    let late = spawn(&harness, watch).await;
    wait_sight(late, UNDISTURBED).await;
    let quiescing = quiescing(&harness);
    wait_sight(late, DRAINED).await;
    drain(&harness).resume().expect("the runner started");
    quiescing.abort();
    let pass = spawn_as(&harness, harness.principal(Who::Admin).clone()).await;
    assert_eq!(wait_final(&harness, pass).await, TaskState::Done);
    assert_eq!(column(&harness, late, "state").await, "running");

    release(late);
    tokio::time::timeout(Duration::from_secs(30), async {
        while moments(late, "stopped") < 2 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the job runs again");
    wait_state(&harness, late, TaskState::Interrupted).await;
    let pass = spawn_as(&harness, harness.principal(Who::Admin).clone()).await;
    assert_eq!(wait_final(&harness, pass).await, TaskState::Done);
    assert_eq!(column(&harness, late, "state").await, "interrupted");
    assert_eq!(moments(late, "stopped"), 2, "no drain stopped it again");
    harness.finish().await;
}

#[tokio::test]
async fn the_ceiling_holds_the_queue_a_class_takes_half_of_it_and_an_update_starts_regardless() {
    let harness = Harness::new()
        .module(&MODULE)
        .module(&PROBE)
        .section(SECTION, json!({ "max_running": 4 }))
        .boot()
        .await;
    let mut ids = Vec::new();
    for class in ["a", "a", "a", "b", "b", "c", "update"] {
        let key = ids.len().to_string();
        ids.push(spawn_held(&harness, class, &[&key]).await);
    }
    wait_progress(&harness, ids[6], 1).await;
    assert_eq!(
        states(&harness, &ids).await,
        [
            "running", "running", "queued", "running", "running", "queued", "running"
        ]
    );
    release(ids[0]);
    wait_progress(&harness, ids[2], 1).await;
    assert_eq!(column(&harness, ids[5], "state").await, "queued");
    release(ids[3]);
    wait_progress(&harness, ids[5], 1).await;
    for id in &ids {
        release(*id);
    }
    for id in &ids {
        assert_eq!(wait_final(&harness, *id).await, TaskState::Done);
    }
    harness.finish().await;
}

#[tokio::test]
async fn jobs_of_one_class_overlap_by_key_and_a_job_of_two_keys_waits_for_both_unovertaken() {
    let harness = boot().await;
    let one = spawn_held(&harness, "machine", &["1"]).await;
    let two = spawn_held(&harness, "machine", &["2"]).await;
    let both = spawn_held(&harness, "machine", &["1", "2"]).await;
    let after = spawn_held(&harness, "machine", &["2"]).await;
    let other = spawn_held(&harness, "machine", &["3"]).await;
    wait_progress(&harness, other, 1).await;
    assert_eq!(
        states(&harness, &[one, two, both, after]).await,
        ["running", "running", "queued", "queued"]
    );
    release(two);
    assert_eq!(wait_final(&harness, two).await, TaskState::Done);
    let pass = spawn_held(&harness, "machine", &["4"]).await;
    wait_progress(&harness, pass, 1).await;
    assert_eq!(states(&harness, &[both, after]).await, ["queued"; 2]);
    release(one);
    wait_progress(&harness, both, 1).await;
    assert_eq!(column(&harness, after, "state").await, "queued");
    release(both);
    wait_progress(&harness, after, 1).await;
    for id in [after, other, pass] {
        release(id);
        assert_eq!(wait_final(&harness, id).await, TaskState::Done);
    }
    harness.finish().await;
}

#[tokio::test]
async fn a_claim_the_database_refuses_is_tried_once_a_poll_until_it_is_accepted() {
    let harness = boot().await;
    harness
        .db()
        .execute_unprepared(
            "CREATE SEQUENCE refused; \
             CREATE FUNCTION refuse() RETURNS trigger LANGUAGE plpgsql AS $$ \
             BEGIN PERFORM nextval('refused'); RAISE EXCEPTION 'no claim today'; END $$; \
             CREATE TRIGGER refuse BEFORE UPDATE ON task_job FOR EACH ROW \
             WHEN (NEW.state = 'running') EXECUTE FUNCTION refuse()",
        )
        .await
        .expect("the trigger is made");
    let id = spawn_as(&harness, harness.principal(Who::Admin).clone()).await;
    let before = refusals(&harness).await;
    tokio::time::sleep(Duration::from_secs(3)).await;
    let tried = refusals(&harness).await - before;
    assert!((1..=10).contains(&tried), "{tried} claims in three seconds");
    assert_eq!(column(&harness, id, "state").await, "queued");
    harness
        .db()
        .execute_unprepared("DROP TRIGGER refuse ON task_job")
        .await
        .expect("the trigger is dropped");
    assert_eq!(wait_final(&harness, id).await, TaskState::Done);
    harness.finish().await;
}

async fn refusals(harness: &Harness) -> i64 {
    let rows = harness
        .database()
        .rows("SELECT (CASE WHEN is_called THEN last_value ELSE 0 END)::text FROM refused")
        .await;
    rows[0].parse().expect("a number")
}

#[tokio::test]
async fn a_section_out_of_its_bounds_or_with_an_unknown_field_fails_the_start() {
    for (section, named) in [
        (json!({ "max_running": 3 }), "task.max_running"),
        (json!({ "max_running": 1025 }), "task.max_running"),
        (json!({ "max_runing": 4 }), "max_runing"),
    ] {
        let Err(error) = Harness::new()
            .module(&MODULE)
            .section(SECTION, section)
            .try_boot()
            .await
        else {
            panic!("the composition booted with a wrong section: {named}");
        };
        assert!(error.to_string().contains(named), "{error}");
    }
}

#[tokio::test]
async fn two_kernels_on_one_database_run_one_worker_and_the_second_takes_over_when_the_first_stops()
{
    let dir = tempfile::tempdir().expect("a data directory");
    let first = Harness::new()
        .module(&MODULE)
        .module(&PROBE)
        .data_dir(dir.path())
        .boot()
        .await;
    let second = Harness::new()
        .module(&MODULE)
        .module(&PROBE)
        .data_dir(dir.path())
        .database(first.database_handle())
        .boot()
        .await;
    let mut on_first = listen(&first);
    let mut on_second = listen(&second);

    let id = runner(&second)
        .spawn(spec(&second, Who::A1, "probe.count", json!({}), "default"))
        .await
        .expect("spawned through the waiting kernel");
    assert_eq!(wait_final(&second, id).await, TaskState::Done);
    let frames = frames_until(&mut on_first, id, TaskState::Done).await;
    assert_eq!(frames[0].state, TaskState::Running);
    let queued = tokio::time::timeout(Duration::from_secs(5), on_second.recv())
        .await
        .expect("the spawn frame")
        .expect("the bus is open");
    assert_eq!(queued.kind, FRAME_KIND);
    let queued: TaskProgress =
        keel_sdk::serde_json::from_value(queued.data).expect("a progress frame");
    assert_eq!((queued.id, queued.state), (id, TaskState::Queued));
    assert!(
        on_second.try_recv().is_err(),
        "the waiting kernel published nothing beyond the spawn"
    );

    let database = first.stop().await;
    let taken_over = runner(&second)
        .spawn(spec(&second, Who::A2, "probe.count", json!({}), "default"))
        .await
        .expect("spawned after the takeover");
    assert_eq!(wait_final(&second, taken_over).await, TaskState::Done);
    let frames = frames_until(&mut on_second, taken_over, TaskState::Done).await;
    let states: Vec<TaskState> = frames.iter().map(|frame| frame.state).collect();
    assert_eq!(
        states,
        [
            TaskState::Queued,
            TaskState::Running,
            TaskState::Running,
            TaskState::Running,
            TaskState::Running,
            TaskState::Done,
        ]
    );
    second.release().await;
    database.finish().await;
}

fn snapshots_dir() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/snapshots")
}

struct JobFixture;

#[async_trait]
impl keel_testkit::Fixture for JobFixture {
    async fn create(&self, harness: &Harness, account: Id) -> String {
        let (_, principal) = harness
            .fixtures()
            .all()
            .find(|(who, principal)| {
                principal.account_id == account && *who != Who::Guest && *who != Who::Owner
            })
            .unwrap_or_else(|| panic!("no fixture principal lives in account {account}"));
        let id = Id::generate();
        let principal_json = keel_sdk::serde_json::to_string(principal).expect("a principal");
        let inserted = harness
            .database()
            .rows(&format!(
                "INSERT INTO task_job (id, class, function, params_json, params_masked_json, principal_id, principal_json, account_id, state, resumable, progress_done, progress_total, created_at, started_at, finished_at) VALUES ('{id}', 'default', 'probe.count', '{{}}', '{{}}', '{}', '{}', '{account}', 'done', false, 3, 3, now(), now(), now()) RETURNING id",
                principal.id,
                principal_json.replace('\'', "''")
            ))
            .await;
        inserted.into_iter().next().expect("the fixture row")
    }
}

#[tokio::test]
async fn task_get_shows_the_last_step_the_log_tail_and_task_cancel_ends_a_paced_job_cancelled() {
    let harness = boot().await;
    let runner = runner(&harness);
    let counted = runner
        .spawn(spec(&harness, Who::A1, "probe.count", json!({}), "default"))
        .await
        .expect("spawned");
    assert_eq!(wait_final(&harness, counted).await, TaskState::Done);

    let got = harness
        .call(Who::A1, "task.get", json!({ "id": counted }))
        .await;
    let detail = got.data().unwrap_or_else(|| panic!("{:?}", got.error()));
    assert_eq!(detail["id"], json!(counted.to_string()));
    assert_eq!(detail["function"], json!("probe.count"));
    assert_eq!(detail["state"], json!("done"));
    assert_eq!(detail["progress"], json!("3/3"));
    assert_eq!(detail["done"], json!(3));
    assert_eq!(detail["total"], json!(3));
    assert_eq!(detail["message"], json!("step 3"));
    assert_eq!(detail["result"]["counted"], json!(3));
    assert_eq!(detail["params"], json!({}));
    assert_eq!(detail["error"], Value::Null);
    assert!(detail.get("accountId").is_none(), "{detail}");
    let tail = detail["logTail"].as_array().expect("the log tail");
    assert_eq!(tail.len(), 2);
    assert!(
        tail[0]
            .as_str()
            .is_some_and(|line| line.ends_with(" counted 1"))
    );
    assert!(
        tail[1]
            .as_str()
            .is_some_and(|line| line.ends_with(" counted 2"))
    );
    let as_admin = harness
        .call(Who::Admin, "task.get", json!({ "id": counted }))
        .await;
    assert_eq!(
        as_admin.data().expect("the admin reads it")["accountId"],
        json!(harness.principal(Who::A1).account_id.to_string())
    );
    let foreign = harness
        .call(Who::A2, "task.get", json!({ "id": counted }))
        .await;
    assert_eq!(foreign.status(), 404);

    let listed = harness.call(Who::A1, "task.list", json!({})).await;
    let page = listed.data().expect("the list answers");
    assert_eq!(page["total"], json!(1));
    assert_eq!(page["data"][0]["progress"], json!("3/3"));
    assert_eq!(page["data"][0]["state"], json!("done"));
    assert!(page["data"][0].get("accountId").is_none());

    let paced = runner
        .spawn(spec(
            &harness,
            Who::A1,
            "probe.paced",
            json!({ "steps": 40, "pace": 50, "hold": 1 }),
            "slow",
        ))
        .await
        .expect("spawned");
    wait_progress(&harness, paced, 1).await;
    let cancelled = harness
        .call(Who::A1, "task.cancel", json!({ "id": paced }))
        .await;
    let answer = cancelled
        .data()
        .unwrap_or_else(|| panic!("{:?}", cancelled.error()));
    assert_eq!(answer["id"], json!(paced.to_string()));
    assert!(
        matches!(answer["state"].as_str(), Some("running" | "cancelled")),
        "{answer}"
    );
    assert_eq!(wait_final(&harness, paced).await, TaskState::Cancelled);
    let again = harness
        .call(Who::A1, "task.cancel", json!({ "id": paced }))
        .await;
    assert_eq!(again.status(), 409);
    assert_eq!(again.error().expect("a conflict").key, ERROR_FINISHED);
    let filtered = harness
        .call(
            Who::A1,
            "task.list",
            json!({ "filters": [{ "key": "state", "op": "eq", "value": "cancelled" }] }),
        )
        .await;
    let page = filtered.data().expect("the filter applies");
    assert_eq!(page["total"], json!(1));
    assert_eq!(page["data"][0]["id"], json!(paced.to_string()));
    harness.finish().await;
}

#[tokio::test]
async fn a_title_comes_and_goes_with_the_transaction_of_its_job_and_a_broken_one_is_not_shown() {
    let harness = boot().await;
    let runner = runner(&harness);
    let counting = || spec(&harness, Who::A1, "probe.count", json!({}), "default");
    let title = TaskTitle::new("probe.titled.count")
        .and_then(|title| title.with("name", "web\0"))
        .expect("a title");
    let mut enqueued = Vec::new();
    for commits in [false, true] {
        let tx = harness.db().begin().await.expect("a transaction");
        let db = Db::from_transaction(tx);
        let id = runner.enqueue(&db, counting()).await.expect("enqueued");
        let titled = runner.title(&db, id, title.clone()).await;
        titled.expect("the job is titled");
        let tx = db.into_transaction().expect("a single holder");
        let tx = tx.expect("a transaction");
        let ended = if commits {
            tx.commit().await
        } else {
            tx.rollback().await
        };
        ended.expect("the transaction ends");
        enqueued.push(id);
    }
    let (lost, titled) = (enqueued[0], enqueued[1]);
    let db = Db::from_connection(harness.db().clone());
    let gone = runner.title(&db, lost, title).await;
    assert_eq!(gone.expect_err("no such job").key(), ERROR_NOT_FOUND);
    runner.wake(titled).await.expect("the worker is woken");
    let plain = spawn(&harness, counting()).await;
    for id in [titled, plain] {
        assert_eq!(wait_final(&harness, id).await, TaskState::Done);
    }

    let shown = async |id: Id| {
        let listed = harness.call(Who::A1, "task.list", json!({})).await;
        let page = listed.data().expect("the list answers");
        let rows = page["data"].as_array().expect("the rows");
        assert_eq!(rows.len(), 2, "{page}");
        let row = rows.iter().find(|row| row["id"] == json!(id));
        let row = row.expect("the job is listed");
        let got = harness.call(Who::A1, "task.get", json!({ "id": id })).await;
        let detail = got.data().expect("the job is read");
        assert_eq!(row.get("title"), detail.get("title"));
        row.get("title").cloned()
    };
    let told = json!({ "key": "probe.titled.count", "params": { "name": "web\u{fffd}" } });
    assert_eq!(shown(titled).await, Some(told));
    assert_eq!(shown(plain).await, None);
    let broken = format!(
        "UPDATE task_job SET title_json = '{{\"key\": \"broken\"}}' WHERE id = '{titled}' RETURNING id"
    );
    assert_eq!(harness.database().rows(&broken).await.len(), 1);
    assert_eq!(shown(titled).await, None);
    harness.finish().await;
}

#[tokio::test]
async fn task_get_masks_the_secret_fields_of_the_parameters_while_the_job_ran_them_raw() {
    let harness = boot().await;
    let runner = runner(&harness);
    let id = runner
        .spawn(spec(
            &harness,
            Who::A1,
            "probe.sealed",
            json!({ "label": "plain", "password": "hunter2" }),
            "default",
        ))
        .await
        .expect("spawned");
    assert_eq!(wait_final(&harness, id).await, TaskState::Done);
    let result: Value = keel_sdk::serde_json::from_str(&column(&harness, id, "result_json").await)
        .expect("the result");
    assert_eq!(result, json!({ "label": "plain", "length": 7 }));
    assert_eq!(
        column(&harness, id, "params_json->>'password'").await,
        "hunter2"
    );
    assert_eq!(
        column(&harness, id, "params_masked_json->>'password'").await,
        "***"
    );
    assert_eq!(
        column(&harness, id, "params_masked_json->>'label'").await,
        "plain"
    );
    for who in [Who::A1, Who::Reseller, Who::Admin] {
        let got = harness.call(who, "task.get", json!({ "id": id })).await;
        let detail = got
            .data()
            .unwrap_or_else(|| panic!("{who}: {:?}", got.error()));
        assert_eq!(
            detail["params"],
            json!({ "label": "plain", "password": "***" }),
            "{who}"
        );
        assert!(!detail.to_string().contains("hunter2"), "{who}: {detail}");
    }
    let unknown = runner
        .spawn(spec(
            &harness,
            Who::A1,
            "probe.nothing",
            json!({ "password": "hunter2" }),
            "default",
        ))
        .await
        .expect_err("an unknown function cannot be spawned");
    assert_eq!(unknown.key(), "keel.error.function_not_found");
    assert_eq!(unknown.params()["function"], json!("probe.nothing"));
    assert_eq!(
        harness
            .database()
            .rows("SELECT count(*)::text FROM task_job WHERE function = 'probe.nothing'")
            .await,
        ["0"]
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_nul_in_a_step_a_result_or_an_error_of_a_job_is_replaced_and_the_job_ends() {
    let harness = boot().await;
    for (label, state, outcome) in [
        ("kept", TaskState::Done, "result_json ->> 'label'"),
        (
            "refused",
            TaskState::Failed,
            "error_json -> 'params' ->> 'label'",
        ),
    ] {
        let id = runner(&harness)
            .spawn(spec(
                &harness,
                Who::A1,
                "probe.garbled",
                json!({ "label": label }),
                "garbled",
            ))
            .await
            .expect("the job is queued");
        assert_eq!(wait_final(&harness, id).await, state);
        let replaced = format!("{label}\u{fffd}");
        assert_eq!(
            column(&harness, id, &format!("({outcome})")).await,
            replaced
        );
        assert_eq!(column(&harness, id, "message").await, replaced);
    }
    harness.finish().await;
}

#[tokio::test]
async fn a_job_vetoed_by_a_within_hook_ends_failed_with_the_field_error() {
    let harness = boot().await;
    let mut listener = listen(&harness);
    let runner = runner(&harness);
    let vetoed = runner
        .spawn(spec(
            &harness,
            Who::A1,
            "probe.guarded",
            json!({ "label": "veto" }),
            "default",
        ))
        .await
        .expect("spawned");
    assert_eq!(wait_final(&harness, vetoed).await, TaskState::Failed);
    let error: Value =
        keel_sdk::serde_json::from_str(&column(&harness, vetoed, "error_json").await)
            .expect("the error is stored");
    assert_eq!(error["code"], json!("validation"));
    assert_eq!(error["fields"][0]["path"], json!("label"));
    assert_eq!(error["fields"][0]["key"], json!("probe.error.veto"));
    assert_eq!(error["fields"][0]["params"]["label"], json!("veto"));
    assert_eq!(column(&harness, vetoed, "result_json").await, "null");
    assert_ne!(column(&harness, vetoed, "finished_at").await, "null");
    let states: Vec<TaskState> = frames_until(&mut listener, vetoed, TaskState::Failed)
        .await
        .iter()
        .map(|frame| frame.state)
        .collect();
    assert_eq!(
        states,
        [TaskState::Queued, TaskState::Running, TaskState::Failed]
    );
    let got = harness
        .call(Who::A1, "task.get", json!({ "id": vetoed }))
        .await;
    let detail = got.data().unwrap_or_else(|| panic!("{:?}", got.error()));
    assert_eq!(detail["state"], json!("failed"));
    assert_eq!(
        detail["error"]["fields"][0]["key"],
        json!("probe.error.veto")
    );
    assert_eq!(detail["result"], json!(null));

    let passed = runner
        .spawn(spec(
            &harness,
            Who::A1,
            "probe.guarded",
            json!({ "label": "fine" }),
            "default",
        ))
        .await
        .expect("spawned");
    assert_eq!(wait_final(&harness, passed).await, TaskState::Done);
    let result: Value =
        keel_sdk::serde_json::from_str(&column(&harness, passed, "result_json").await)
            .expect("the result is stored");
    assert_eq!(
        result,
        json!({ "label": "fine", "task": passed.to_string() })
    );
    assert_eq!(column(&harness, passed, "error_json").await, "null");
    harness.finish().await;
}

#[tokio::test]
async fn the_task_card_lists_the_callers_own_tasks_the_subtree_of_a_reseller_and_every_task_for_an_administrator()
 {
    let harness = boot().await;
    let mut accounts = std::collections::HashMap::new();
    for who in [Who::A1, Who::A2, Who::Unrelated] {
        let id = runner(&harness)
            .spawn(spec(&harness, who, "probe.count", json!({}), "default"))
            .await
            .expect("the job is spawned");
        assert_eq!(wait_final(&harness, id).await, TaskState::Done);
        accounts.insert(who, id.to_string());
    }
    let seen = |who: Who| {
        let harness = &harness;
        async move {
            let reply = harness.call(who, "task.list", json!({})).await;
            let page = reply
                .data()
                .unwrap_or_else(|| panic!("task.list as {who}: {:?}", reply.error()))
                .clone();
            let mut ids: Vec<String> = page["data"]
                .as_array()
                .expect("rows")
                .iter()
                .map(|row| row["id"].as_str().expect("an id").to_owned())
                .collect();
            ids.sort();
            ids
        }
    };
    let ids = |who: &[Who]| {
        let mut ids: Vec<String> = who.iter().map(|who| accounts[who].clone()).collect();
        ids.sort();
        ids
    };
    assert_eq!(seen(Who::A1).await, ids(&[Who::A1]));
    assert_eq!(seen(Who::A2).await, ids(&[Who::A2]));
    assert_eq!(seen(Who::Unrelated).await, ids(&[Who::Unrelated]));
    assert_eq!(seen(Who::Reseller).await, ids(&[Who::A1, Who::A2]));
    assert_eq!(
        seen(Who::Admin).await,
        ids(&[Who::A1, Who::A2, Who::Unrelated])
    );
    let columns = harness
        .call(Who::A1, "task.list", json!({}))
        .await
        .data()
        .expect("the list answers")["data"][0]
        .as_object()
        .expect("a row")
        .keys()
        .cloned()
        .collect::<Vec<_>>();
    for key in ["function", "createdAt", "finishedAt", "state"] {
        assert!(columns.contains(&key.to_owned()), "{key} is in {columns:?}");
    }
    harness.finish().await;
}

#[tokio::test]
async fn the_standard_invariants_hold_for_task_list_and_task_cancel() {
    let harness = boot().await;
    harness
        .assert_reseller_sees_only_subtree("task.list", &JobFixture)
        .await;
    harness
        .assert_user_cannot_edit_foreign_row("task.cancel", &JobFixture)
        .await;
    harness.finish().await;
}

#[tokio::test]
async fn the_task_descriptors_match_their_snapshots_and_the_menu_carries_the_node() {
    let harness = Harness::new().module(&MODULE).boot().await;
    assert_eq!(harness.modules(), ["keel", "task", "testkit"]);
    for level in Level::ALL {
        let names = harness.snapshot_descriptors(level, snapshots_dir());
        let tasks: Vec<&str> = names
            .iter()
            .map(String::as_str)
            .filter(|name| name.starts_with("task."))
            .collect();
        if level < Level::User {
            assert!(tasks.is_empty(), "{level}: {tasks:?}");
        } else {
            let mut expected = keel_system::tasks::FUNCTIONS.to_vec();
            expected.sort_unstable();
            assert_eq!(tasks, expected, "{level}");
        }
    }
    let http = harness.http().await;
    let booted = http.get(Who::A1, "/api/v1/boot").await;
    assert_eq!(booted.status, 200, "{}", booted.body);
    let boot = booted.json();
    let node = crate::menu::node(&boot, keel_system::tasks::MENU_PATH)
        .unwrap_or_else(|| panic!("no tasks node in {}", boot["menu"]));
    assert_eq!(node["func"], json!("task.list"));
    assert_eq!(node["label"], json!("task.list.title"));
    assert_eq!(node["kind"], json!("list"));
    let guest = http.get(Who::Guest, "/api/v1/boot").await;
    assert!(
        !guest.body.contains("task.list"),
        "a guest sees the tasks node: {}",
        guest.body
    );
    http.stop().await.expect("the server stops");
    harness.finish().await;
}

async fn switch(harness: &Harness, func: &str, account: Id) {
    let reply = harness
        .call(Who::Admin, func, json!({ "id": account }))
        .await;
    assert!(reply.data().is_some(), "{func}: {:?}", reply.error());
}

async fn spawn_as(harness: &Harness, principal: Principal) -> Id {
    runner(harness)
        .spawn(TaskSpec {
            principal,
            ..spec(harness, Who::A1, "probe.count", json!({}), "default")
        })
        .await
        .expect("spawned")
}

#[tokio::test]
async fn a_job_the_customer_queued_waits_for_resume_while_an_administrator_s_runs_and_the_account_still_deletes()
 {
    let harness = boot().await;
    let account = harness.fixtures().accounts.a1;
    let customer = harness.principal(Who::A1).clone();
    let mut entered = customer.clone();
    let mut actor = harness.principal(Who::Admin).clone();
    actor.via = Via::Su;
    entered.actor = Some(Box::new(actor));
    switch(&harness, "keel.account.suspend", account).await;
    let waiting = spawn_as(&harness, customer.clone()).await;
    let delegated = spawn_as(&harness, entered).await;
    let own = spawn_as(&harness, harness.principal(Who::Admin).clone()).await;
    assert_eq!(wait_final(&harness, delegated).await, TaskState::Done);
    assert_eq!(wait_final(&harness, own).await, TaskState::Done);
    assert_eq!(column(&harness, waiting, "state").await, "queued");
    switch(&harness, "keel.account.resume", account).await;
    assert_eq!(wait_final(&harness, waiting).await, TaskState::Done);

    switch(&harness, "keel.account.suspend", account).await;
    let stranded = spawn_as(&harness, customer).await;
    let deletion = harness
        .call(Who::Admin, "keel.account.delete", json!({ "id": account }))
        .await;
    let task: Id = deletion
        .data()
        .and_then(|data| data["task"]["id"].as_str())
        .and_then(|id| id.parse().ok())
        .unwrap_or_else(|| panic!("a task was expected, got {:?}", deletion.envelope));
    assert_eq!(wait_final(&harness, task).await, TaskState::Done);
    let sentinel = spawn_as(&harness, harness.principal(Who::Admin).clone()).await;
    assert_eq!(wait_final(&harness, sentinel).await, TaskState::Done);
    assert_eq!(column(&harness, stranded, "state").await, "cancelled");
    harness.finish().await;
}

#[tokio::test]
async fn a_job_of_an_active_account_under_a_missing_ancestor_waits() {
    let harness = boot().await;
    let account = harness.fixtures().accounts.a1;
    let moved = harness
        .database()
        .rows(&format!(
            "UPDATE keel_account SET path = replace(path, '/{account}/', '/01J8A0000000000000000000ZZ/{account}/') \
             WHERE id = '{account}' AND state = 'active' RETURNING id"
        ))
        .await;
    assert_eq!(moved, [account.to_string()]);
    let waiting = spawn_as(&harness, harness.principal(Who::A1).clone()).await;
    let sentinel = spawn_as(&harness, harness.principal(Who::Admin).clone()).await;
    assert_eq!(wait_final(&harness, sentinel).await, TaskState::Done);
    assert_eq!(column(&harness, waiting, "state").await, "queued");
    harness.finish().await;
}

#[tokio::test]
async fn a_job_that_began_before_a_suspension_finishes_after_a_restart() {
    let dir = tempfile::tempdir().expect("a data directory");
    let first = Harness::new()
        .module(&MODULE)
        .module(&PROBE)
        .data_dir(dir.path())
        .boot()
        .await;
    let account = first.fixtures().accounts.a1;
    let begun = runner(&first)
        .spawn(spec(
            &first,
            Who::A1,
            "probe.paced",
            json!({ "steps": 4, "pace": 50, "hold": 2 }),
            "slow",
        ))
        .await
        .expect("spawned");
    wait_progress(&first, begun, 2).await;
    let database = first.stop().await;
    let suspended = database
        .rows(&format!(
            "UPDATE keel_account SET state = 'suspended' WHERE id = '{account}' RETURNING state"
        ))
        .await;
    assert_eq!(suspended, ["suspended"]);

    let second = Harness::new()
        .module(&MODULE)
        .module(&PROBE)
        .module(&LATE)
        .data_dir(dir.path())
        .database(database)
        .boot()
        .await;
    let fresh = spawn_as(&second, second.principal(Who::A1).clone()).await;
    let sentinel = spawn_as(&second, second.principal(Who::Admin).clone()).await;
    assert_eq!(wait_final(&second, sentinel).await, TaskState::Done);
    wait_state(&second, begun, TaskState::Done).await;
    assert_eq!(column(&second, fresh, "state").await, "queued");
    second.finish().await;
}
