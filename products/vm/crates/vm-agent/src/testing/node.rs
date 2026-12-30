use std::collections::BTreeMap;
use std::fs::{self, Permissions};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::pin::pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::Duration;

use keel::prelude::*;
use keel::types::ErrorCode;
use keel_host::api::{HostExecutor, Origin};
use tempfile::TempDir;
use tokio::sync::watch;

use super::locks::Locks;
use super::qemu_img::WithQemuImg;
use super::volumes::new_directory;
use super::{
    FakeBridges, FakeFacts, FakeFirewall, FakeHypervisor, FakeJobs, FakeNeighbours, FakeVolumes,
    held,
};
use crate::errors::{BUSY, IO, POLICY, TIMEOUT, UNREACHABLE};
use crate::ops::{disk, machine, net};
use crate::policy::NodePolicy;
use crate::volumes::Storage;
use crate::{Parts, operations};

const PRODUCT: &str = "vm";
const STORAGE: &str = "local";
const STATE: &str = "state";
const UNKNOWN_OP: &str = "host.error.unknown_op";
const ANSWER: Duration = Duration::from_secs(60);

static NODES: Mutex<BTreeMap<String, Weak<FakeNode>>> = Mutex::new(BTreeMap::new());
static SERIAL: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Break {
    Before,
    After,
}

pub struct FakeNode {
    agent: Arc<Agent>,
    hypervisor: FakeHypervisor,
    facts: FakeFacts,
    bridges: FakeBridges,
    firewall: FakeFirewall,
    neighbours: FakeNeighbours,
    volumes: FakeVolumes,
    line: watch::Sender<Line>,
    armed: Mutex<Vec<Armed>>,
    calls: Mutex<Vec<String>>,
    key: OnceLock<String>,
}

struct Agent {
    root: PathBuf,
    policy: Mutex<Value>,
    operations: BTreeMap<String, AgentOp>,
    jobs: WithQemuImg,
    locks: Locks,
    caller_uid: u32,
    _dir: TempDir,
}

#[derive(Clone, Copy)]
struct Line {
    plugged: bool,
    cuts: u64,
}

struct Armed {
    op: String,
    left: usize,
    fault: Fault,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Fault {
    LostBefore,
    Busy,
    LostAfter,
}

struct Scope<'a> {
    agent: &'a Agent,
    policy: Value,
}

impl FakeNode {
    pub fn new() -> Arc<Self> {
        Self::with(Vec::new())
    }

    pub fn with(extra: Vec<AgentOp>) -> Arc<Self> {
        let hypervisor = FakeHypervisor::default();
        let facts = FakeFacts::default();
        let connected = hypervisor.clone();
        let bridges = FakeBridges::default();
        let firewall = FakeFirewall::default();
        let neighbours = FakeNeighbours::default();
        let volumes = FakeVolumes::default();
        let parts = Parts {
            machine: machine::Ports {
                patience: Duration::ZERO,
                ..machine::Ports::default()
            },
            disk: disk::Ports {
                volumes: Arc::new(volumes.clone()),
                ..disk::Ports::default()
            },
            net: net::Ports {
                bridges: Arc::new(bridges.clone()),
                firewall: Arc::new(firewall.clone()),
                neighbours: Arc::new(neighbours.clone()),
            },
            ..Parts::new(
                Arc::new(move |_| Box::new(connected.clone())),
                Arc::new(facts.clone()),
            )
        };
        let mut known = BTreeMap::new();
        for op in operations(parts).into_iter().chain(extra) {
            let name = op.name().to_owned();
            let twice = known.insert(name.clone(), op).is_some();
            assert!(!twice, "the operation {name} is contributed twice");
        }
        Arc::new(Self {
            agent: Arc::new(Agent::of(known)),
            hypervisor,
            facts,
            bridges,
            firewall,
            neighbours,
            volumes,
            line: watch::Sender::new(Line {
                plugged: true,
                cuts: 0,
            }),
            armed: Mutex::default(),
            calls: Mutex::default(),
            key: OnceLock::new(),
        })
    }

    pub fn hypervisor(&self) -> &FakeHypervisor {
        &self.hypervisor
    }

    pub fn facts(&self) -> &FakeFacts {
        &self.facts
    }

    pub fn bridges(&self) -> &FakeBridges {
        &self.bridges
    }

    pub fn firewall(&self) -> &FakeFirewall {
        &self.firewall
    }

    pub fn neighbours(&self) -> &FakeNeighbours {
        &self.neighbours
    }

    pub fn jobs(&self) -> &FakeJobs {
        &self.agent.jobs.0
    }

    pub fn volumes(&self) -> &FakeVolumes {
        &self.volumes
    }

    pub fn storage(&self) -> PathBuf {
        self.agent.root.join(STORAGE)
    }

    pub fn state(&self) -> PathBuf {
        self.agent.root.join(STATE)
    }

    pub fn change_policy(&self, change: impl FnOnce(&mut Value)) {
        change(&mut held(&self.agent.policy));
    }

    pub fn break_at(&self, op: &str, nth: usize, side: Break) {
        assert!(nth > 0, "the next call of {op} is the first");
        self.arm(op, nth, Fault::from(side));
    }

    pub fn busy_next(&self, op: &str) {
        self.arm(op, 1, Fault::Busy);
    }

    pub fn unplug(&self) {
        self.line.send_modify(|line| {
            line.plugged = false;
            line.cuts += 1;
        });
    }

    pub fn plug(&self) {
        self.line.send_modify(|line| line.plugged = true);
    }

    pub fn calls(&self) -> Vec<String> {
        held(&self.calls).clone()
    }

    pub fn register(self: &Arc<Self>) -> String {
        let key = self.key.get_or_init(|| {
            let key = format!("node-{}", SERIAL.fetch_add(1, Ordering::Relaxed));
            held(&NODES).insert(key.clone(), Arc::downgrade(self));
            key
        });
        key.clone()
    }

    pub(super) fn registered(key: &str) -> Option<Arc<Self>> {
        held(&NODES).get(key).and_then(Weak::upgrade)
    }

    fn arm(&self, op: &str, left: usize, fault: Fault) {
        held(&self.armed).push(Armed {
            op: op.to_owned(),
            left,
            fault,
        });
    }

    fn due(&self, op: &str) -> Option<Fault> {
        let mut armed = held(&self.armed);
        for armed in armed.iter_mut().filter(|armed| armed.op == op) {
            armed.left -= 1;
        }
        armed
            .extract_if(.., |armed| armed.left == 0)
            .map(|armed| armed.fault)
            .min()
    }
}

impl From<Break> for Fault {
    fn from(side: Break) -> Self {
        match side {
            Break::Before => Fault::LostBefore,
            Break::After => Fault::LostAfter,
        }
    }
}

impl Drop for FakeNode {
    fn drop(&mut self) {
        if let Some(key) = self.key.get() {
            held(&NODES).remove(key);
        }
    }
}

#[async_trait]
impl HostExecutor for FakeNode {
    async fn execute(&self, _: &Origin, op: &str, args: Value) -> Result<Value> {
        let mut line = self.line.subscribe();
        let Line { plugged, cuts } = *line.borrow();
        if !plugged {
            return Err(unreachable("the node is unplugged"));
        }
        let due = self.due(op);
        if due == Some(Fault::LostBefore) {
            return Err(unreachable("the connection broke before the operation"));
        }
        held(&self.calls).push(op.to_owned());
        if due == Some(Fault::Busy) {
            return Err(failure(BUSY, "the test keeps the node busy"));
        }
        let work = tokio::spawn(answer(Arc::clone(&self.agent), op.to_owned(), args));
        let cut = async {
            let known = line.wait_for(|line| line.cuts != cuts).await;
            drop(known);
        };
        let outcome = tokio::select! {
            biased;
            () = cut => return Err(unreachable("the node was unplugged during the operation")),
            done = work => done.unwrap_or_else(|error| Err(unfinished(&error))),
        };
        if due == Some(Fault::LostAfter) {
            return Err(unreachable("the connection broke after the operation"));
        }
        outcome.map_err(|error| failure(error.key(), error.detail()))
    }
}

async fn answer(agent: Arc<Agent>, op: String, args: Value) -> Result<Value, AgentOpError> {
    let operation = agent.operations.get(&op).cloned().ok_or_else(|| {
        AgentOpError::new(
            UNKNOWN_OP,
            format!("{op} is not an operation of the catalogue"),
        )
    })?;
    let args = if args.is_null() { json!({}) } else { args };
    let limit = operation.answer_limit().unwrap_or(ANSWER);
    let lock = agent
        .locks
        .of(operation.class(), operation.access(&args)?)?;
    let mut expired = pin!(tokio::time::sleep(limit));
    let guard = match lock {
        Some(lock) => tokio::select! {
            biased;
            () = &mut expired => {
                return Err(AgentOpError::new(
                    BUSY,
                    format!("the operation did not start within {limit:?}"),
                ));
            }
            guard = lock.lock_owned() => Some(guard),
        },
        None => None,
    };
    let work = tokio::task::spawn_blocking(move || {
        let policy = held(&agent.policy).clone();
        let scope = Scope {
            agent: &agent,
            policy,
        };
        let outcome = operation.run(&scope, args);
        drop(guard);
        outcome
    });
    tokio::select! {
        biased;
        done = work => done.unwrap_or_else(|error| Err(unfinished(&error))),
        () = &mut expired => Err(AgentOpError::new(
            TIMEOUT,
            format!("the operation did not return within {limit:?}; it goes on"),
        )),
    }
}

impl Agent {
    fn of(operations: BTreeMap<String, AgentOp>) -> Self {
        let dir = tempfile::Builder::new()
            .permissions(Permissions::from_mode(0o700))
            .tempdir()
            .expect("the directory of the fake node");
        let root = dir
            .path()
            .canonicalize()
            .expect("the path of the fake node");
        new_directory(&root.join(STORAGE));
        let owner = fs::metadata(&root).expect("the owner of the fake node");
        let agent = Self {
            policy: Mutex::new(policy(&root)),
            operations,
            jobs: WithQemuImg(FakeJobs::default()),
            locks: Locks::default(),
            caller_uid: owner.uid(),
            root,
            _dir: dir,
        };
        let scope = Scope {
            policy: policy(&agent.root),
            agent: &agent,
        };
        NodePolicy::of(&scope)
            .and_then(|policy| Storage::prepare(&FakeVolumes::default(), &policy, STORAGE))
            .expect("the storage of the fake node is prepared");
        agent
    }
}

impl AgentScope for Scope<'_> {
    fn product(&self) -> &str {
        PRODUCT
    }

    fn policy(&self) -> &Value {
        &self.policy
    }

    fn resolve(&self, root: &str, _: &str) -> Result<PathBuf, AgentOpError> {
        Err(AgentOpError::new(
            POLICY,
            format!("{root} is not a file root of the policy"),
        ))
    }

    fn caller_uid(&self) -> u32 {
        self.agent.caller_uid
    }

    fn jobs(&self) -> &dyn AgentJobs {
        &self.agent.jobs
    }
}

fn policy(root: &Path) -> Value {
    json!({
        "state": root.join(STATE),
        "storages": { STORAGE: root.join(STORAGE) },
        "bridges": { "br0": { "untagged": true, "vlans": ["120"] } },
    })
}

fn unfinished(error: &tokio::task::JoinError) -> AgentOpError {
    AgentOpError::new(IO, format!("the operation did not finish: {error}"))
}

fn unreachable(detail: &str) -> KeelError {
    failure(UNREACHABLE, detail)
}

pub(super) fn failure(key: &str, detail: &str) -> KeelError {
    let code = match key {
        "host.error.policy" => ErrorCode::Forbidden,
        "host.error.args" | "host.error.render_failed" | "host.error.validate_failed" => {
            ErrorCode::Validation
        }
        "host.error.not_found" => ErrorCode::NotFound,
        "host.error.busy" => ErrorCode::Conflict,
        "host.error.unavailable" | "host.error.unreachable" | "host.error.timeout" => {
            ErrorCode::Unavailable
        }
        _ => ErrorCode::Internal,
    };
    KeelError::with_key(code, key).param("detail", detail)
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicUsize;
    use std::sync::mpsc;
    use std::time::Instant;

    use super::*;

    const HOLD: &str = "vm.test.hold";
    const TOUCH: &str = "vm.test.touch";
    const WAIT: &str = "vm.test.wait";

    #[derive(Deserialize, JsonSchema)]
    #[serde(crate = "keel::sdk::serde")]
    #[schemars(crate = "keel::sdk::schemars")]
    struct HoldArgs {
        key: String,
        patience_ms: u64,
    }

    #[derive(Default)]
    struct Count {
        now: AtomicUsize,
        peak: AtomicUsize,
    }

    fn hold(count: &Arc<Count>) -> AgentOp {
        let count = Arc::clone(count);
        let key = |args: &HoldArgs| args.key.clone();
        AgentOp::on_object::<HoldArgs, ()>(HOLD, key, move |_, args| {
            let now = count.now.fetch_add(1, Ordering::SeqCst) + 1;
            count.peak.fetch_max(now, Ordering::SeqCst);
            let until = Instant::now() + Duration::from_millis(args.patience_ms);
            while count.peak.load(Ordering::SeqCst) < 2 && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(1));
            }
            count.now.fetch_sub(1, Ordering::SeqCst);
            Ok(())
        })
    }

    async fn ask(node: &FakeNode, op: &str, args: Value) -> Result<Value> {
        node.execute(&Origin::installation(PRODUCT, "test"), op, args)
            .await
    }

    async fn peak(keys: [&str; 2], patience_ms: u64) -> usize {
        let count = Arc::<Count>::default();
        let node = FakeNode::with(vec![hold(&count)]);
        let args = keys.map(|key| json!({ "key": key, "patience_ms": patience_ms }));
        let [first, second] = args.map(|args| ask(&node, HOLD, args));
        let (first, second) = tokio::join!(first, second);
        first.unwrap();
        second.unwrap();
        count.peak.load(Ordering::SeqCst)
    }

    #[tokio::test]
    async fn one_object_takes_one_change_at_a_time_and_two_objects_take_two() {
        assert_eq!(peak(["a", "a"], 50).await, 1);
        assert_eq!(peak(["a", "b"], 10_000).await, 2);
    }

    #[tokio::test]
    async fn an_operation_that_waited_out_its_limit_never_runs_and_one_that_began_goes_on() {
        let short = Duration::from_millis(10);
        let touched = Arc::<AtomicUsize>::default();
        let (begun, beginning) = mpsc::channel::<()>();
        let (release, released) = mpsc::channel::<()>();
        let released = Mutex::new(released);
        let counted = Arc::clone(&touched);
        let object = |_: &HoldArgs| "one".to_owned();
        let node = FakeNode::with(vec![
            AgentOp::on_object::<HoldArgs, ()>(WAIT, object, move |_, _| {
                begun.send(()).unwrap();
                held(&released).recv().unwrap();
                Ok(())
            })
            .answers_within(Duration::from_millis(500)),
            AgentOp::on_object::<HoldArgs, ()>(TOUCH, object, move |_, _| {
                counted.fetch_add(1, Ordering::SeqCst);
                Ok(())
            })
            .answers_within(short),
        ]);
        let args = json!({ "key": "one", "patience_ms": 0 });
        let waiting = {
            let (node, args) = (Arc::clone(&node), args.clone());
            tokio::spawn(async move { ask(&node, WAIT, args).await })
        };
        tokio::task::spawn_blocking(move || beginning.recv().unwrap())
            .await
            .unwrap();
        let busy = ask(&node, TOUCH, args.clone()).await.unwrap_err();
        assert_eq!(busy.key(), "host.error.busy");
        assert_eq!(busy.code(), ErrorCode::Conflict);
        let late = waiting.await.unwrap().unwrap_err();
        assert_eq!(late.key(), "host.error.timeout");
        assert_eq!(
            ask(&node, TOUCH, args.clone()).await.unwrap_err().key(),
            "host.error.busy"
        );
        assert_eq!(touched.load(Ordering::SeqCst), 0);
        release.send(()).unwrap();
        while ask(&node, TOUCH, args.clone())
            .await
            .is_err_and(|error| error.key() == BUSY)
        {}
        let ran = async {
            while touched.load(Ordering::SeqCst) == 0 {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(10), ran)
            .await
            .unwrap();
        assert_eq!(touched.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn a_node_kept_busy_refuses_one_call_and_does_not_run_it() {
        let touched = Arc::<AtomicUsize>::default();
        let counted = Arc::clone(&touched);
        let node = FakeNode::with(vec![AgentOp::new::<Value, ()>(TOUCH, move |_, _| {
            counted.fetch_add(1, Ordering::SeqCst);
            Ok(())
        })]);
        node.busy_next(TOUCH);
        let busy = ask(&node, TOUCH, json!({})).await.unwrap_err();
        assert_eq!(busy.key(), "host.error.busy");
        assert_eq!(touched.load(Ordering::SeqCst), 0);
        ask(&node, TOUCH, json!({})).await.unwrap();
        assert_eq!(touched.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn an_unknown_operation_and_unknown_arguments_are_refused_as_the_agent_refuses_them() {
        let node = FakeNode::new();
        let unknown = ask(&node, "vm.host.reboot", json!({})).await.unwrap_err();
        assert_eq!(unknown.key(), "host.error.unknown_op");
        let extra = ask(&node, crate::names::HOST_PROBE, json!({ "path": "/" }))
            .await
            .unwrap_err();
        assert_eq!(extra.key(), "host.error.args");
        assert_eq!(extra.code(), ErrorCode::Validation);
    }
}
