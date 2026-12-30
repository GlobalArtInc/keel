use std::fs::{self, Permissions};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use keel::prelude::*;
use keel::sdk::serde::de::DeserializeOwned;
use keel_host::api::{HostExecutor, Origin};
use keel_testkit::{Harness, tokio};
use keel_vm_agent::job_id;
use keel_vm_agent::names::{HOST_PROBE, MACHINE_FORGET, MACHINE_PUT};
use keel_vm_agent::ops::host::{HostProbe, ProbeArgs};
use keel_vm_agent::ops::machine::{MachineArgs, MachineKept, MachinePutArgs};
use keel_vm_agent::records::Ownership;
use keel_vm_agent::spec::{CpuLevel, DiskSpec, Firmware, MachineSpec};
use keel_vm_agent::testing::{Break, FakeNode};

use crate::support::{PATIENCE, panel, vm};

async fn probe(harness: &Harness) -> Result<HostProbe> {
    harness
        .registry()
        .services()
        .get::<dyn HostExecutor>()
        .expect("a host module")
        .on(Origin::installation("vm", "test"))
        .op(HOST_PROBE, &ProbeArgs {})
        .await
}

async fn change<A: Serialize + Sync, R: DeserializeOwned>(
    harness: &Harness,
    op: &str,
    args: &A,
) -> Result<R> {
    harness
        .registry()
        .services()
        .get::<dyn HostExecutor>()
        .expect("a host module")
        .on(Origin::installation("vm", "test"))
        .op(op, args)
        .await
}

fn put(epoch: i64) -> MachinePutArgs {
    let disk = DiskSpec {
        id: Id::generate(),
        storage: "local".to_owned(),
        size_mib: 20_480,
    };
    MachinePutArgs {
        operation: Id::generate(),
        machine: Id::generate(),
        epoch,
        spec_rev: 1,
        spec: MachineSpec {
            name: "web".to_owned(),
            vcpus: 2,
            memory_mib: 2048,
            cpu_level: CpuLevel::V2,
            firmware: Firmware::Uefi,
            disks: vec![disk],
            interfaces: Vec::new(),
        },
    }
}

async fn with_policy(policy: &str) -> Harness {
    Harness::new()
        .module(&keel_system::cron::MODULE)
        .module(&keel_system::notify::MODULE)
        .module(&keel_system::tasks::MODULE)
        .product(&keel_vm::MANIFEST)
        .module(&JOBS)
        .agent(&format!("policy:\n{policy}\n"))
        .boot()
        .await
}

async fn with_class(root: &Path, class: &str) -> Harness {
    let root = root.display();
    let socket = format!("{root}/libvirt");
    let libvirt = tokio::net::UnixListener::bind(&socket).expect("a socket in place of libvirt");
    let harness = with_policy(&format!(
        "  tools: {{ jobs: {root}/jobs, credentials: {root}/credentials }}\n  products:\n    vm: {{ classes: {{ vm: {{ hypervisor: {socket}, {class} }} }}, drop_in_prefix: keel-vm- }}"
    ))
    .await;
    tokio::time::timeout(PATIENCE, libvirt.accept())
        .await
        .expect("the first poll looks for libvirt at the socket of the policy")
        .expect("a connection of the agent");
    harness
}

#[tokio::test]
async fn an_operation_goes_through_the_agent_under_the_policy_of_the_node() {
    let dir = tempfile::tempdir().expect("a storage");
    let class = format!(
        "storages: {{ local: {} }}, limits: {{ vcpus: 8 }}",
        dir.path().display()
    );
    let harness = with_class(dir.path(), &class).await;
    let probe = probe(&harness).await.expect("an answer of the agent");
    assert_eq!(probe.storages.len(), 1);
    assert_eq!(probe.storages[0].name, "local");
    assert!(probe.storages[0].present);
    assert_eq!(probe.limits.vcpus, 8);
    assert_eq!(
        probe.hypervisor_error.as_deref(),
        Some("host.error.unreachable")
    );
}

#[tokio::test]
async fn a_node_that_grants_no_class_answers_nothing() {
    let harness = with_policy("  products:\n    vm: { drop_in_prefix: keel-vm- }").await;
    let refused = probe(&harness).await.expect_err("a refusal");
    assert_eq!(refused.key(), "host.error.policy");
}

#[tokio::test]
async fn the_agent_keeps_a_machine_and_forgets_none_it_cannot_ask_the_hypervisor_about() {
    let dir = tempfile::Builder::new()
        .permissions(Permissions::from_mode(0o700))
        .tempdir()
        .expect("a node");
    let root = dir.path().canonicalize().expect("the path of the node");
    let storage = root.join("local");
    fs::create_dir(&storage).expect("a storage");
    fs::write(storage.join(".keel-storage"), "local").expect("the mark of a prepared storage");
    let class = format!(
        "state: {root}/agent/vm, storages: {{ local: {root}/local }}",
        root = root.display()
    );
    let harness = with_class(&root, &class).await;
    let args = put(10);
    let kept: MachineKept = change(&harness, MACHINE_PUT, &args)
        .await
        .expect("a record");
    assert_eq!((kept.epoch, kept.ownership), (10, Ownership::Owned));
    let forget = MachineArgs {
        operation: Id::generate(),
        machine: args.machine,
        epoch: 10,
    };
    for _ in 0..2 {
        let refused = change::<_, ()>(&harness, MACHINE_FORGET, &forget).await;
        assert_eq!(refused.unwrap_err().key(), "host.error.unreachable");
    }
    let record = format!("agent/vm/machines/{}.json", args.machine);
    assert!(root.join(record).is_file());
}

#[tokio::test]
async fn a_change_whose_answer_was_lost_is_repeated_under_its_number_by_the_next_panel() {
    let node = FakeNode::new();
    let first = vm(&node).await;
    let args = put(10);
    node.break_at(MACHINE_PUT, 1, Break::After);
    let lost = change::<_, MachineKept>(&first, MACHINE_PUT, &args).await;
    assert_eq!(lost.unwrap_err().key(), "host.error.unreachable");
    let second = panel(&node).database(first.stop().await).boot().await;
    let kept: MachineKept = change(&second, MACHINE_PUT, &args).await.expect("a record");
    assert_eq!((kept.epoch, kept.spec_rev), (10, 1));
    let forget = MachineArgs {
        operation: Id::generate(),
        machine: args.machine,
        epoch: 10,
    };
    for _ in 0..2 {
        change::<_, ()>(&second, MACHINE_FORGET, &forget)
            .await
            .expect("a machine that was never described is forgotten");
    }
    let late = MachinePutArgs {
        operation: Id::generate(),
        ..args
    };
    let refused = change::<_, MachineKept>(&second, MACHINE_PUT, &late).await;
    assert_eq!(refused.unwrap_err().key(), "vm.machine.error.epoch");
}

const JOB: &str = "vm.test.job";

static JOBS: ModuleDef = ModuleDef {
    id: "vm_test",
    version: "0.0.1",
    sdk: VERSION,
    requires: &[],
    migrations: None,
    init: |r| {
        r.contribute(job());
        Ok(())
    },
};

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct JobArgs {
    id: String,
}

fn job() -> AgentOp {
    AgentOp::read::<JobArgs, JobState>(JOB, |scope, args| scope.jobs().state(&args.id)).policy("vm")
}

#[tokio::test]
async fn the_agent_and_the_fake_node_take_the_id_of_a_job_by_one_rule() {
    let dir = tempfile::Builder::new()
        .permissions(Permissions::from_mode(0o700))
        .tempdir()
        .expect("the records of the jobs");
    let harness = with_class(dir.path(), "").await;
    let agent = harness
        .registry()
        .services()
        .get::<dyn HostExecutor>()
        .expect("a host module");
    let fake: Arc<dyn HostExecutor> = FakeNode::with(vec![job()]);
    let op = Id::generate();
    for (id, key) in [
        (job_id(op, "download"), "host.error.not_found"),
        ("0".repeat(64), "host.error.not_found"),
        ("0".repeat(65), "host.error.args"),
        (op.to_string(), "host.error.args"),
        (job_id(op, "a_b"), "host.error.args"),
        (job_id(op, ""), "host.error.args"),
        (String::new(), "host.error.args"),
    ] {
        for executor in [&agent, &fake] {
            let refused = executor
                .on(Origin::installation("vm", "test"))
                .op::<_, JobState>(JOB, &JobArgs { id: id.clone() })
                .await
                .expect_err("no job is started");
            assert_eq!(refused.key(), key, "{id}");
        }
    }
}

const PING: &str = "vm.test.ping";

fn answering() -> Arc<FakeNode> {
    let ping = AgentOp::read::<ProbeArgs, bool>(PING, |_, _| Ok(true));
    FakeNode::with(vec![ping.policy("vm")])
}

async fn ping(harness: &Harness) -> Result<bool> {
    change(harness, PING, &ProbeArgs {}).await
}

fn pings(node: &FakeNode) -> usize {
    node.calls().iter().filter(|call| *call == PING).count()
}

#[tokio::test]
async fn a_break_before_an_operation_prevents_it_and_a_break_after_loses_its_answer() {
    let node = answering();
    let harness = vm(&node).await;
    for (side, calls) in [(Break::Before, 0), (Break::After, 1)] {
        node.break_at(PING, 1, side);
        let lost = ping(&harness).await.expect_err("a broken call");
        assert_eq!(lost.key(), "host.error.unreachable", "{side:?}");
        assert_eq!(pings(&node), calls, "{side:?}");
    }
    node.unplug();
    let lost = ping(&harness).await.expect_err("an unplugged node");
    assert_eq!(lost.key(), "host.error.unreachable");
    node.plug();
    node.break_at(PING, 2, Break::Before);
    assert!(ping(&harness).await.expect("the next call answers"));
    assert!(ping(&harness).await.is_err());
}

#[tokio::test]
async fn a_node_outlives_a_restart_of_the_panel() {
    let node = answering();
    let first = vm(&node).await;
    ping(&first).await.expect("an answer");
    let database = first.stop().await;
    let second = panel(&node).database(database).boot().await;
    ping(&second).await.expect("an answer");
    assert_eq!(pings(&node), 2);
}
