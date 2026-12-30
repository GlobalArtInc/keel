use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use keel::prelude::*;
use keel::sdk::sea_orm::ConnectionTrait;
use keel_system::cron::ERROR_RUNNING;
use keel_system::cron::api::{Outcome, Scheduler};
use keel_system::notify::POLL_JOB;
use keel_testkit::{Builder, Harness, Reply, tokio};
use keel_vm_agent::testing::{self, FakeNode};

pub const MAIN: &str = "00000000000000000000000001";
pub const PATIENCE: Duration = Duration::from_secs(20);
const NETWORK: &str = "0000000000000000000000000B";
const POOL: &str = "0000000000000000000000000C";
const SIXTH_POOL: &str = "0000000000000000000000000D";
const STORAGE: &str = "0000000000000000000000000E";
const PAUSE: Duration = Duration::from_millis(20);
const OPEN: &str = "SELECT key || ' ' || severity || ' ' || (params_json ->> 'name') FROM notify_problem \
    WHERE cleared_at IS NULL ORDER BY 1";

static CARDS: AtomicU32 = AtomicU32::new(0);

#[derive(Clone, Copy)]
pub struct Machine<'a> {
    pub name: &'a str,
    pub state: &'a str,
    pub vcpu: u32,
    pub memory_mib: u64,
    pub disks_mib: &'a [u64],
    pub ips: &'a [&'a str],
}

impl Default for Machine<'_> {
    fn default() -> Self {
        Self {
            name: "web",
            state: "running",
            vcpu: 1,
            memory_mib: 1024,
            disks_mib: &[10_240],
            ips: &[],
        }
    }
}

pub async fn machine(harness: &Harness, account: Id, machine: Machine<'_>) -> Id {
    let id = Id::generate();
    let card = Id::generate();
    let number = CARDS.fetch_add(1, Ordering::Relaxed);
    let Machine {
        name,
        state,
        vcpu,
        memory_mib,
        disks_mib,
        ips,
    } = machine;
    let mut sql = format!(
        "INSERT INTO vm_node_storage (id, cluster_id, name, created_at) \
             VALUES ('{STORAGE}', '{MAIN}', 'fast-shelf', now()) ON CONFLICT DO NOTHING; \
         INSERT INTO vm_node_storage_state (storage_id, node_id, total_mib, free_mib, clones, seen_at) \
             VALUES ('{STORAGE}', '{MAIN}', 1000, 1000, TRUE, now()) ON CONFLICT DO NOTHING; \
         INSERT INTO vm_network (id, cluster_id, name, bridge, vlan, audience, created_at, updated_at) \
             VALUES ('{NETWORK}', '{MAIN}', 'public', 'br-hidden', 4001, 'everyone', now(), now()) \
             ON CONFLICT DO NOTHING; \
         INSERT INTO vm_address_pool (id, network_id, subnet, audience, created_at, updated_at) \
             VALUES ('{POOL}', '{NETWORK}', '192.0.2.0/24', 'everyone', now(), now()), \
                    ('{SIXTH_POOL}', '{NETWORK}', '2001:db8::/64', 'everyone', now(), now()) \
             ON CONFLICT DO NOTHING; \
         INSERT INTO vm_machine (id, instance, account_id, name, cluster_id, node_id, epoch, vcpu, \
                                 memory_mib, cpu_level, firmware, want, state, created_at) \
             VALUES ('{id}', '{id}', '{account}', '{name}', '{MAIN}', '{MAIN}', 77001, {vcpu}, \
                     {memory_mib}, 'x86-64-v2', 'uefi', 'running', '{state}', now()); \
         INSERT INTO vm_interface (id, machine_id, network_id, position, mac, created_at) \
             VALUES ('{card}', '{id}', '{NETWORK}', 0, '02:00:00:00:{:02x}:{:02x}', now());",
        (number >> 8) & 0xff,
        number & 0xff,
    );
    for (position, size) in disks_mib.iter().enumerate() {
        let disk = Id::generate();
        sql.push_str(&format!(
            "INSERT INTO vm_disk (id, machine_id, storage_id, position, size_mib, created_at) \
             VALUES ('{disk}', '{id}', '{STORAGE}', {position}, {size}, now());"
        ));
    }
    for (position, ip) in ips.iter().enumerate() {
        let address = Id::generate();
        let pool = if ip.contains(':') { SIXTH_POOL } else { POOL };
        sql.push_str(&format!(
            "INSERT INTO vm_address (id, pool_id, ip, position, state, account_id) \
             SELECT '{address}', '{pool}', '{ip}', COUNT(*), 'bound', '{account}' \
             FROM vm_address WHERE pool_id = '{pool}'; \
             INSERT INTO vm_interface_address (address_id, interface_id, position, ip) \
             VALUES ('{address}', '{card}', {position}, '{ip}');"
        ));
    }
    execute(harness, &sql).await;
    id
}

pub async fn execute(harness: &Harness, sql: &str) {
    harness
        .db()
        .execute_unprepared(sql)
        .await
        .unwrap_or_else(|error| panic!("{sql}: {error}"));
}

pub fn without_agent() -> Builder {
    let socket = std::env::temp_dir()
        .join(Id::generate().to_string())
        .join("agent.sock");
    Harness::new()
        .module(&keel_system::cron::MODULE)
        .module(&keel_system::notify::MODULE)
        .module(&keel_system::tasks::MODULE)
        .product(&keel_vm::MANIFEST)
        .section(keel_host::MODULE.id, json!({ "socket": socket }))
}

pub async fn vm(node: &Arc<FakeNode>) -> Harness {
    panel(node).boot().await
}

pub fn panel(node: &Arc<FakeNode>) -> Builder {
    Harness::new()
        .module(&keel_system::cron::MODULE)
        .module(&keel_system::notify::MODULE)
        .module(&keel_system::tasks::MODULE)
        .product(on_fake_host())
        .section(testing::HOST.id, json!({ "node": node.register() }))
}

pub fn data(reply: &Reply) -> &Value {
    reply
        .data()
        .unwrap_or_else(|| panic!("an answer was expected, got {:?}", reply.error()))
}

pub async fn rows(harness: &Harness, sql: &str) -> Vec<String> {
    harness.database().rows(sql).await
}

pub async fn eventually(what: &str, mut done: impl AsyncFnMut() -> bool) {
    let deadline = tokio::time::Instant::now() + PATIENCE;
    while !done().await {
        let late = tokio::time::Instant::now() >= deadline;
        assert!(!late, "{what} did not happen within {PATIENCE:?}");
        tokio::time::sleep(PAUSE).await;
    }
}

pub async fn online(harness: &Harness) {
    eventually("the first answer of the node", async || {
        rows(harness, "SELECT state FROM vm_node").await == ["online"]
    })
    .await;
}

pub async fn problems(harness: &Harness) -> Vec<String> {
    let scheduler = harness
        .registry()
        .services()
        .get::<Scheduler>()
        .expect("the cron module provides the scheduler");
    eventually("the lock of the scheduler", async || scheduler.is_leader()).await;
    let run = loop {
        match scheduler.run_now(POLL_JOB).await {
            Ok(started) => break started.run,
            Err(error) if error.key() == ERROR_RUNNING => tokio::time::sleep(PAUSE).await,
            Err(error) => panic!("the problems were not asked for: {error:?}"),
        }
    };
    assert_eq!(scheduler.wait(run).await.expect("the end"), Outcome::Ok);
    rows(harness, OPEN).await
}

fn on_fake_host() -> &'static ProductManifest {
    let shipped = &keel_vm::MANIFEST;
    let modules: Vec<&'static ModuleDef> = shipped
        .modules
        .iter()
        .map(|module| match module.id {
            id if id == testing::HOST.id => &testing::HOST,
            _ => *module,
        })
        .collect();
    Box::leak(Box::new(ProductManifest {
        id: shipped.id,
        name: shipped.name,
        version: shipped.version,
        api: shipped.api,
        brand: shipped.brand,
        modules: Vec::leak(modules),
        companion: shipped.companion,
        bridges: shipped.bridges,
        menu: shipped.menu,
        levels: shipped.levels,
        account_kinds: shipped.account_kinds,
        i18n: shipped.i18n,
        assets: shipped.assets,
        setup: shipped.setup,
    }))
}
