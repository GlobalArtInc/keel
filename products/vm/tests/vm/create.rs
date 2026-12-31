use std::collections::BTreeSet;

use keel::prelude::*;
use keel::sdk::sea_orm::{ConnectionTrait, TransactionTrait};
use keel::sdk::serde_json;
use keel::sdk::system::SecretCipher;
use keel::types::{CallError, ErrorCode};
use keel_system::audit::api::Flush;
use keel_testkit::{CallOptions, Reply, Who, tokio};
use keel_vm_agent::testing::FakeImage;
use keel_vm_machines::limits::{DISK, IPV4, MACHINES};
use keel_vm_machines::secret;

use crate::addresses::merge;
use crate::advance::{DISK_MIB, Stand};
use crate::images::{image, refused};
use crate::machines::limit;
use crate::support::{MAIN, data, eventually, execute, rows};

const CREATE: &str = "vm.machine.create";
const NOT_FOUND: &str = "keel.error.not_found";
const NO_ROOM: &str = "vm.machine.error.no_room";
pub const KEY: &str =
    "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIAABAgMEBQYHCAkKCwwNDg8QERITFBUWFxgZGhscHR4f laptop";
pub const USER_DATA: &str = "#cloud-config\npackages: [the-hidden-package]\n";
const MIB: u64 = 1024 * 1024;
const WRITTEN: &str = "SELECT concat_ws(' ', (SELECT count(*) FROM vm_machine), \
    (SELECT count(*) FROM vm_disk), (SELECT count(*) FROM vm_interface), \
    (SELECT count(*) FROM vm_interface_address), (SELECT count(*) FROM vm_machine_secret), \
    (SELECT count(*) FROM vm_operation), (SELECT count(*) FROM vm_machine_event), \
    (SELECT count(*) FROM vm_address), (SELECT count(*) FROM vm_address_lease), \
    (SELECT count(*) FROM keel_outbox WHERE type = 'vm.machine.created'))";
const NOTHING: &str = "0 0 0 0 0 0 0 0 0 0";
const MACHINE: &str = "SELECT concat_ws(' ', account_id, name, cluster_id, node_id, image_name, epoch, spec_rev, \
    vcpu, memory_mib, cpu_level, firmware, want, state, seed_sealed) FROM vm_machine";
const CARD: &str = "SELECT concat_ws(' ', disk.size_mib, storage.name, network.name, card.mac ~ '^02(:[0-9a-f]{2}){5}$') \
    FROM vm_disk disk JOIN vm_node_storage storage ON storage.id = disk.storage_id \
    JOIN vm_interface card ON card.machine_id = disk.machine_id JOIN vm_network network ON network.id = card.network_id";
const ADDRESSES: &str = "SELECT concat_ws(' ', held.position, held.ip, address.state, address.account_id, lease.holder) \
    FROM vm_interface_address held JOIN vm_address address ON address.id = held.address_id \
    JOIN vm_address_lease lease ON lease.address_id = address.id ORDER BY held.position";
const OPERATION: &str = "SELECT concat_ws(' ', operation.kind, operation.state, operation.step IS NULL, \
    task.function, task.class = 'vm:' || operation.node_id, task.params_json ->> 'operation' = operation.id, \
    operation.principal) FROM vm_operation operation JOIN task_job task ON task.id = operation.task_id";
const NUMBERS: &str = "SELECT numbers::text FROM vm_operation";
const EVENT: &str = "SELECT concat_ws(' ', event.kind, event.operation_id = operation.id, event.node_id, event.principal) \
    FROM vm_machine_event event JOIN vm_operation operation ON operation.machine_id = event.machine_id";
const NO_WORK: &str = "CREATE FUNCTION vm_test_hold() RETURNS trigger LANGUAGE plpgsql AS \
        $$ BEGIN NEW.state := 'interrupted'; RETURN NEW; END $$; \
    CREATE TRIGGER vm_test_hold BEFORE INSERT ON task_job FOR EACH ROW \
        WHEN (NEW.function = 'vm.machine.run') EXECUTE FUNCTION vm_test_hold()";
const WAITING: &str = "SELECT count(*)::text FROM pg_stat_activity \
    WHERE datname = current_database() AND wait_event_type = 'Lock' AND query LIKE '%vm:cluster:%'";

pub struct Site {
    pub stand: Stand,
    pub image: Id,
    pub network: Id,
    pub pool: Id,
    pub pool6: Id,
}

impl Site {
    pub async fn new() -> Self {
        let site = Self::at_work().await;
        site.without_work().await;
        site
    }

    pub async fn without_work(&self) {
        execute(&self.stand.panel, NO_WORK).await;
    }

    pub async fn at_work() -> Self {
        let stand = Stand::tended().await;
        let file = FakeImage::new("base", DISK_MIB);
        let image = stand.image("base", &file).await;
        stand.arrives(&file, &["local ready -"]).await;
        let accounts = stand.panel.fixtures().accounts.clone();
        for account in [accounts.reseller, accounts.a1, accounts.a2] {
            limit(&stand.panel, account, MACHINES, 10).await;
        }
        let network = network(&stand, "public", json!({})).await;
        let pool = pool(&stand, network, "192.0.2.0/29", json!({})).await;
        let pool6 = pool_of(&stand, network, "2001:db8::/64").await;
        Self {
            stand: stand.polled_by_hand().await,
            image,
            network,
            pool,
            pool6,
        }
    }

    pub async fn create(&self, who: Who, changes: Value) -> Reply {
        self.stand
            .panel
            .call(who, CREATE, self.asked(changes))
            .await
    }

    pub fn asked(&self, changes: Value) -> Value {
        let mut params = json!({
            "source": { "kind": "image", "image": self.image },
            "name": "web",
            "vcpu": 2,
            "memoryMib": 2048,
            "diskMib": DISK_MIB,
            "network": self.network,
            "pool4": self.pool,
            "pool6": self.pool6,
            "keys": KEY,
            "password": false,
        });
        merge(&mut params, changes);
        params
    }

    async fn written(&self) -> String {
        rows(&self.stand.panel, WRITTEN).await.remove(0)
    }

    pub async fn row(&self, sql: &str) -> String {
        let mut found = rows(&self.stand.panel, sql).await;
        assert_eq!(found.len(), 1, "{sql}");
        found.remove(0)
    }
}

async fn made(stand: &Stand, function: &str, mut params: Value, changes: Value) -> Id {
    merge(&mut params, changes);
    let reply = stand.panel.call(Who::Admin, function, params).await;
    let id = data(&reply)["id"].as_str().expect("the id of a row");
    id.parse().expect("an id")
}

pub async fn network(stand: &Stand, name: &str, changes: Value) -> Id {
    let vlan = if name == "public" {
        Value::Null
    } else {
        json!(120)
    };
    let params = json!({ "cluster": MAIN, "name": name, "bridge": "br0", "vlan": vlan, "audience": "everyone" });
    made(stand, "vm.network.create", params, changes).await
}

pub async fn pool(stand: &Stand, network: Id, subnet: &str, changes: Value) -> Id {
    let params = json!({ "network": network, "subnet": subnet, "audience": "everyone" });
    made(stand, "vm.address.pool.create", params, changes).await
}

pub async fn pool_of(stand: &Stand, network: Id, subnet: &str) -> Id {
    pool(stand, network, subnet, json!({})).await
}

pub fn error(reply: &Reply) -> &CallError {
    reply.error().expect("a refusal")
}

#[tokio::test]
async fn what_the_account_does_not_see_answers_as_what_does_not_exist_and_nothing_is_written() {
    let site = Site::new().await;
    let hidden = json!({ "audience": "admins" });
    let network = network(&site.stand, "hidden", hidden.clone()).await;
    let elsewhere = pool_of(&site.stand, network, "198.51.100.0/29").await;
    let pool = pool(&site.stand, site.network, "203.0.113.0/29", hidden).await;
    let foreign = json!({ "name": "foreign", "arch": "aarch64", "audience": "admins" });
    let foreign = image(&site.stand.panel, foreign).await;
    for (changes, field) in [
        (json!({ "network": network }), "network"),
        (json!({ "network": Id::generate() }), "network"),
        (
            json!({ "source": { "kind": "image", "image": foreign } }),
            "source",
        ),
        (json!({ "pool4": pool }), "pool4"),
        (json!({ "pool4": elsewhere }), "pool4"),
        (json!({ "pool6": pool }), "pool6"),
    ] {
        let reply = site.create(Who::A1, changes).await;
        assert_eq!(refused(&reply, field).as_deref(), Some(NOT_FOUND));
        assert_eq!(site.written().await, NOTHING, "{field}");
    }
}

#[tokio::test]
async fn the_account_of_the_machine_is_asked_and_not_the_one_who_creates_it() {
    let site = Site::new().await;
    let accounts = site.stand.panel.fixtures().accounts.clone();
    let hidden = network(&site.stand, "hidden", json!({ "audience": "admins" })).await;
    let pool = pool_of(&site.stand, hidden, "198.51.100.0/29").await;
    let asked = |account: Id| {
        let place = json!({ "network": hidden, "pool4": pool, "pool6": null });
        let mut asked = json!({ "account": account });
        merge(&mut asked, place);
        asked
    };
    let reply = site.create(Who::Admin, asked(accounts.a1)).await;
    assert_eq!(refused(&reply, "network").as_deref(), Some(NOT_FOUND));
    assert_eq!(site.written().await, NOTHING);
    data(&site.create(Who::Admin, asked(accounts.root)).await);

    let audience = json!({ "audience": "accounts", "accounts": [accounts.a2] });
    let mut edited = json!({ "id": hidden, "name": "hidden" });
    merge(&mut edited, audience);
    data(
        &site
            .stand
            .panel
            .call(Who::Admin, "vm.network.edit", edited)
            .await,
    );
    for (account, sees) in [(accounts.a1, false), (accounts.a2, true)] {
        let reply = site.create(Who::Reseller, asked(account)).await;
        assert_eq!(reply.data().is_some(), sees, "{:?}", reply.error());
    }
    let other = json!({ "account": accounts.unrelated });
    let reply = site.create(Who::Reseller, other).await;
    refused(&reply, "account");
}

#[tokio::test]
async fn a_machine_is_written_whole_with_its_place_addresses_secrets_and_open_operation() {
    let site = Site::new().await;
    let panel = &site.stand.panel;
    let a1 = panel.fixtures().accounts.a1;
    let changes = json!({ "ip4": "192.0.2.5", "start": false, "userData": USER_DATA });
    let reply = site.create(Who::A1, changes).await;
    let answer = data(&reply);
    assert_eq!(answer["login"], json!("debian"));
    assert_eq!(answer["password"], Value::Null);
    let id: Id = serde_json::from_value(answer["id"].clone()).expect("an id");
    let epoch = panel.clock().now().timestamp_millis();
    assert_eq!(
        site.row(MACHINE).await,
        format!("{a1} web {MAIN} {MAIN} base {epoch} 1 2 2048 x86-64-v2 uefi stopped creating f")
    );
    assert_eq!(site.row(CARD).await, format!("{DISK_MIB} local public t"));
    assert_eq!(
        rows(panel, ADDRESSES).await,
        [
            format!("0 192.0.2.5 reserved {a1} {id}"),
            format!("1 2001:db8::5 reserved {a1} {id}"),
        ]
    );
    let who = panel.principal(Who::A1).id;
    assert_eq!(
        site.row(OPERATION).await,
        format!("create running t vm.machine.run t t {who}")
    );
    assert_eq!(site.row(EVENT).await, format!("created t {MAIN} {who}"));
    let numbers: Value = serde_json::from_str(&site.row(NUMBERS).await).expect("the numbers");
    let calls = [
        "put", "disk", "seed", "net", "start", "stop", "trash", "forget", "drop",
    ];
    let ids: BTreeSet<&str> = calls
        .iter()
        .map(|call| numbers[call].as_str().expect("a number"))
        .collect();
    assert_eq!(ids.len(), calls.len(), "{numbers}");
    assert_eq!(
        (&numbers["digest"], &numbers["rounds"]),
        (&Value::Null, &json!(0))
    );

    let cipher = panel.registry().services().get::<dyn SecretCipher>();
    let db = Db::from_connection(panel.db().clone());
    let kept = secret::read(&db, cipher.expect("the cipher").as_ref(), &id).await;
    let kept = kept
        .expect("an answer")
        .expect("the secrets of the machine");
    let kept: Value = serde_json::from_str(kept.expose()).expect("the secrets");
    assert_eq!(
        kept,
        json!({ "keys": [KEY], "password": null, "userData": USER_DATA })
    );
    assert_eq!(site.written().await, "1 1 1 2 1 1 1 2 2 1");
}

#[tokio::test]
async fn a_spent_limit_and_an_account_out_of_service_leave_nothing_behind() {
    let site = Site::new().await;
    let panel = &site.stand.panel;
    let accounts = panel.fixtures().accounts.clone();
    data(&site.create(Who::A1, json!({})).await);
    let before = site.written().await;
    limit(panel, accounts.a1, IPV4, 1).await;
    let refusal = |reply: &Reply| (error(reply).code, error(reply).key.clone());
    let next = json!({ "name": "mail" });
    let spent = |word: &str| {
        let key = format!("vm.machine.error.limit.{word}");
        (ErrorCode::LimitExceeded, key)
    };
    let reply = site.create(Who::A1, next.clone()).await;
    assert_eq!(refusal(&reply), spent("ipv4"));
    limit(panel, accounts.a1, DISK, (2 * DISK_MIB - 1) * MIB).await;
    let reply = site
        .create(Who::A1, json!({ "name": "mail", "pool4": null }))
        .await;
    assert_eq!(refusal(&reply), spent("disk"));

    let suspended = json!({ "id": accounts.a2 });
    data(
        &panel
            .call(Who::Reseller, "keel.account.suspend", suspended)
            .await,
    );
    let for_a2 = json!({ "account": accounts.a2 });
    let reply = site.create(Who::Reseller, for_a2.clone()).await;
    let key = refused(&reply, "account");
    assert_eq!(key.as_deref(), Some("vm.machine.error.suspended"));
    let leaving = "UPDATE keel_account SET state = 'deleting' WHERE id = ";
    execute(panel, &format!("{leaving}'{}'", accounts.a2)).await;
    refused(&site.create(Who::Reseller, for_a2).await, "account");

    let above = json!({ "id": accounts.reseller });
    data(&panel.call(Who::Admin, "keel.account.suspend", above).await);
    let for_a1 = json!({ "account": accounts.a1, "name": "mail" });
    let reply = site.create(Who::Admin, for_a1).await;
    let key = refused(&reply, "account");
    assert_eq!(key.as_deref(), Some("vm.machine.error.suspended"));
    assert_eq!(site.written().await, before);
}

#[tokio::test]
async fn a_name_is_taken_once_in_an_account_whatever_its_case_until_the_machine_is_deleted() {
    let site = Site::new().await;
    data(&site.create(Who::A1, json!({})).await);
    let again = json!({ "name": "WEB" });
    let reply = site.create(Who::A1, again.clone()).await;
    let key = refused(&reply, "name");
    assert_eq!(key.as_deref(), Some("vm.machine.error.name_taken"));
    data(&site.create(Who::A2, again.clone()).await);
    execute(
        &site.stand.panel,
        "UPDATE vm_machine SET deleted_at = now()",
    )
    .await;
    data(&site.create(Who::A1, again).await);
}

#[tokio::test]
async fn an_unfit_value_is_refused_on_its_field_and_nothing_is_written() {
    let site = Site::new().await;
    let far = image(
        &site.stand.panel,
        json!({ "name": "far", "arch": "aarch64" }),
    )
    .await;
    let own = |word: &str| format!("vm.machine.error.{word}");
    let address = |word: &str| format!("vm.address.error.{word}");
    let far = json!({ "source": { "kind": "image", "image": far } });
    for (changes, field, key) in [
        (far, "source", own("image_not_ready")),
        (
            json!({ "diskMib": DISK_MIB - 1 }),
            "diskMib",
            own("small_disk"),
        ),
        (json!({ "name": "web.example" }), "name", own("name")),
        (json!({ "name": "-web" }), "name", own("name")),
        (json!({ "keys": "\n" }), "keys", own("no_access")),
        (
            json!({ "memoryMib": 511 }),
            "memoryMib",
            "keel.schema.minimum".to_owned(),
        ),
        (
            json!({ "pool4": null, "pool6": null }),
            "pool4",
            own("no_address"),
        ),
        (
            json!({ "userData": "packages: []" }),
            "userData",
            own("user_data"),
        ),
        (json!({ "pool6": site.pool }), "pool6", own("family")),
        (json!({ "ip4": "198.51.100.1" }), "ip4", address("outside")),
        (json!({ "ip6": "2001:db8::" }), "ip6", address("kept_out")),
        (
            json!({ "pool4": null, "ip4": "192.0.2.5" }),
            "pool4",
            "keel.schema.required".to_owned(),
        ),
    ] {
        let reply = site.create(Who::A1, changes).await;
        assert_eq!(refused(&reply, field), Some(key));
        assert_eq!(site.written().await, NOTHING, "{field}");
    }
    let broken = json!({ "keys": format!("{KEY}\nssh-rsa a-broken-key") });
    let reply = site.create(Who::A1, broken).await;
    assert_eq!(refused(&reply, "keys"), Some(own("key")));
    let told = error(&reply);
    assert_eq!(told.fields[0].params["line"], json!(2));
    assert!(!format!("{told:?}").contains("a-broken-key"));
}

#[tokio::test]
async fn of_two_machines_asked_for_at_once_the_last_memory_of_a_node_goes_to_one() {
    let site = Site::new().await;
    let holder = site.stand.panel.db().begin().await.expect("a transaction");
    let hold = format!("SELECT pg_advisory_xact_lock(hashtextextended('vm:cluster:{MAIN}', 0))");
    holder.execute_unprepared(&hold).await.expect("the lock");
    let half = json!({ "memoryMib": 32_000 });
    let both = async {
        tokio::join!(
            site.create(Who::A1, half.clone()),
            site.create(Who::A2, half.clone())
        )
    };
    let release = async {
        eventually("both requests at the lock", async || {
            rows(&site.stand.panel, WAITING).await == ["2"]
        })
        .await;
        holder.commit().await.expect("the lock is released");
    };
    let ((first, second), ()) = tokio::join!(both, release);
    let mut refusals = [&first, &second].into_iter().filter_map(Reply::error);
    let refusal = refusals.next().expect("one of them is refused");
    assert_eq!(
        (refusal.code, refusal.key.as_str()),
        (ErrorCode::Conflict, NO_ROOM)
    );
    assert_eq!(refusals.next(), None);
    assert_eq!(site.written().await, "1 1 1 2 1 1 1 2 2 1");
}

#[tokio::test]
async fn a_machine_the_node_did_not_run_at_its_last_answer_is_not_in_what_it_says_is_taken() {
    let site = Site::new().await;
    data(&site.create(Who::A1, json!({ "memoryMib": 32_000 })).await);
    let next = json!({ "name": "mail", "memoryMib": 28_000 });
    let reply = site.create(Who::A1, next.clone()).await;
    assert_eq!(error(&reply).key, NO_ROOM);
    for state in [
        "state = 'unknown'",
        "state = 'running', started_at = seen_at - INTERVAL '10 seconds' FROM vm_node",
    ] {
        execute(&site.stand.panel, &format!("UPDATE vm_machine SET {state}")).await;
        let reply = site.create(Who::A1, next.clone()).await;
        assert_eq!(error(&reply).key, NO_ROOM, "{state}");
    }
    site.stand
        .panel
        .clock()
        .advance(chrono::Duration::seconds(1));
    site.stand.poll().await;
    data(&site.create(Who::A1, next).await);
}

#[tokio::test]
async fn only_an_administrator_names_a_node_and_learns_why_none_fits() {
    let site = Site::new().await;
    for field in ["node", "storage"] {
        let reply = site.create(Who::Reseller, json!({ field: MAIN })).await;
        let refusal = error(&reply);
        assert_eq!(refusal.code, ErrorCode::ForbiddenField);
        assert_eq!(refusal.fields[0].path, field);
    }
    let huge = json!({ "memoryMib": 61_000 });
    for who in [Who::A1, Who::Reseller] {
        let reply = site.create(who, huge.clone()).await;
        let refusal = error(&reply);
        assert_eq!(
            (refusal.code, refusal.key.as_str()),
            (ErrorCode::Conflict, NO_ROOM)
        );
        assert!(refusal.params.is_empty(), "{refusal:?}");
    }
    let maintained = async |is_maintained: bool| {
        let sql = format!("UPDATE vm_node SET maintenance = {is_maintained}");
        execute(&site.stand.panel, &sql).await;
    };
    maintained(true).await;
    let reply = site.create(Who::Admin, huge).await;
    let named = site.create(Who::Admin, json!({ "node": MAIN })).await;
    let storage = site.row("SELECT id FROM vm_node_storage").await;
    let on_storage = json!({ "storage": storage });
    let elsewhere = site.create(Who::Admin, on_storage.clone()).await;
    maintained(false).await;
    let why = "The node is in maintenance";
    let told = json!({ "id": MAIN, "name": "node-1", "reason": why });
    for reply in [&reply, &elsewhere] {
        assert_eq!(error(reply).key, NO_ROOM);
        assert_eq!(error(reply).params["nodes"], json!([told]));
    }
    refused(&named, "node");
    assert_eq!(error(&named).fields[0].params["reason"], json!(why));

    let own = |word: &str| format!("vm.machine.{word}");
    for (changes, field, key) in [
        (
            json!({ "node": MAIN, "memoryMib": 61_000 }),
            "node",
            own("error.node"),
        ),
        (
            json!({ "node": Id::generate() }),
            "node",
            NOT_FOUND.to_owned(),
        ),
        (
            json!({ "storage": Id::generate() }),
            "storage",
            NOT_FOUND.to_owned(),
        ),
    ] {
        let reply = site.create(Who::Admin, changes).await;
        assert_eq!(refused(&reply, field), Some(key));
    }
    let facts = site.stand.node.facts();
    facts.change(|facts| facts.storage.clones = Some(false));
    site.stand.poll().await;
    for changes in [on_storage, json!({ "storage": storage, "node": MAIN })] {
        let reply = site.create(Who::Admin, changes).await;
        assert_eq!(refused(&reply, "storage"), Some(own("error.storage")));
    }
    assert_eq!(site.written().await, NOTHING);
}

#[tokio::test]
async fn a_password_is_told_once_and_no_secret_is_written_down_in_the_clear() {
    let site = Site::new().await;
    let panel = &site.stand.panel;
    let forged = json!({ "password": true, "prepared": "sealed-by-a-client" });
    let reply = site.create(Who::A1, forged).await;
    assert_eq!(error(&reply).code, ErrorCode::Forbidden);
    assert_eq!(site.written().await, NOTHING);

    let asked = site.asked(json!({ "password": true, "userData": USER_DATA }));
    let again = || {
        let options = CallOptions {
            idempotency_key: Some("create-once".to_owned()),
            ..CallOptions::default()
        };
        panel.call_with(panel.principal(Who::A1), CREATE, asked.clone(), options)
    };
    let first = again().await;
    let password = data(&first)["password"].as_str().expect("a password");
    assert_eq!(password.len(), 19);
    let replay = again().await;
    assert!(replay.replay);
    assert_eq!(data(&replay)["id"], data(&first)["id"]);
    assert!(!format!("{:?}", data(&replay)).contains(password));
    assert_eq!(site.written().await, "1 1 1 2 1 1 1 2 2 1");

    let flush = panel.registry().services().get::<Flush>();
    flush.expect("the audit").flush().await.expect("a flush");
    let audited = format!("SELECT count(*)::text FROM audit_call WHERE function = '{CREATE}'");
    assert_ne!(rows(panel, &audited).await, ["0"]);
    for table in [
        "audit_call",
        "keel_idempotency",
        "keel_outbox",
        "task_job",
        "vm_machine",
        "vm_machine_event",
        "vm_machine_secret",
        "vm_operation",
    ] {
        let all = format!("SELECT to_jsonb(line)::text FROM {table} line");
        for line in rows(panel, &all).await {
            for hidden in [
                password,
                "$6$",
                "AAAAC3Nza",
                "the-hidden-package",
                "sealed-by",
            ] {
                assert!(!line.contains(hidden), "{table} holds {hidden}");
            }
        }
    }
}
