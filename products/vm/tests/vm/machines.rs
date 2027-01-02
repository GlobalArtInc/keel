use std::time::Duration;

use keel::prelude::*;
use keel::sdk::sea_orm::TransactionTrait;
use keel::sdk::system::{LimitSource, SecretCipher};
use keel::types::{CallError, ErrorCode};
use keel_testkit::{Fixture, Harness, Reply, Who, tokio};
use keel_vm_machines::history::{Entry, EventKind, record};
use keel_vm_machines::limits::{Amounts, DISK, IPV4, Left, MACHINES, MEMORY, Quota, VCPU};
use keel_vm_machines::operation::{Begin, OperationKind, begin};
use keel_vm_machines::secret;

use crate::support::{MAIN, Machine, data, execute, machine, rows, without_agent};

const LIST: &str = "vm.machine.list";
const GET: &str = "vm.machine.get";
const EVENTS: &str = "vm.machine.events";
const OPTIONS: &str = "vm.machine.options";
const MIB: u64 = 1024 * 1024;
const BLOCKED: Duration = Duration::from_millis(500);

struct Machines;

#[async_trait]
impl Fixture for Machines {
    async fn create(&self, harness: &Harness, account: Id) -> String {
        machine(harness, account, Machine::default())
            .await
            .to_string()
    }
}

async fn booted() -> Harness {
    without_agent().boot().await
}

async fn listed(harness: &Harness, who: Who, params: Value) -> Vec<Value> {
    let reply = harness.call(who, LIST, params).await;
    data(&reply)["data"].as_array().expect("rows").clone()
}

fn names(rows: &[Value]) -> Vec<&str> {
    rows.iter()
        .map(|row| row["name"].as_str().expect("a name"))
        .collect()
}

fn by(key: &str, value: &str) -> Value {
    json!({ "filters": [{ "key": key, "value": value }] })
}

fn refusal(reply: &Reply) -> CallError {
    CallError {
        request_id: None,
        ..reply.error().expect("a refusal").clone()
    }
}

async fn events(harness: &Harness, who: Who, machine: &str) -> Reply {
    let params = json!({ "scope": { "machine_id": machine } });
    harness.call(who, EVENTS, params).await
}

fn quota(harness: &Harness) -> Quota {
    let services = harness.registry().services();
    Quota::new(
        services.get::<dyn LimitSource>().expect("the limits"),
        services.get::<dyn Clock>().expect("the clock"),
    )
}

pub async fn limit(harness: &Harness, account: Id, key: &str, value: u64) {
    execute(
        harness,
        &format!(
            "INSERT INTO keel_limit (account_id, key, value) VALUES ('{account}', '{key}', '{value}') \
             ON CONFLICT (account_id, key) DO UPDATE SET value = EXCLUDED.value"
        ),
    )
    .await;
}

async fn transaction(harness: &Harness) -> Db {
    Db::from_transaction(harness.db().begin().await.expect("a transaction"))
}

async fn commit(tx: Db) {
    tx.into_transaction()
        .expect("nobody else holds the transaction")
        .expect("a transaction")
        .commit()
        .await
        .expect("the transaction is committed");
}

async fn reserve(harness: &Harness, account: Id, request: Amounts) -> Result<()> {
    let tx = transaction(harness).await;
    quota(harness).reserve(&tx, &account, &request).await
}

fn starting(machine: &Id, kind: OperationKind) -> Begin<'_> {
    Begin {
        machine,
        kind,
        principal: None,
        numbers: json!({}),
        at: chrono::Utc::now(),
    }
}

#[tokio::test]
async fn a_machine_of_another_account_answers_as_one_that_does_not_exist() {
    let harness = booted().await;
    harness
        .assert_reseller_sees_only_subtree(LIST, &Machines)
        .await;
    harness
        .assert_user_cannot_edit_foreign_row(GET, &Machines)
        .await;
    let accounts = harness.fixtures().accounts.clone();
    let foreign = machine(&harness, accounts.unrelated, Machine::default()).await;
    let deleted = machine(&harness, accounts.a1, Machine::default()).await;
    execute(
        &harness,
        &format!("UPDATE vm_machine SET deleted_at = now() WHERE id = '{deleted}'"),
    )
    .await;
    let nowhere = Id::generate();
    for who in [Who::A1, Who::Reseller] {
        let unknown = harness.call(who, GET, json!({ "id": nowhere })).await;
        let nothing = events(&harness, who, &nowhere.to_string()).await;
        for hidden in [foreign, deleted] {
            let card = harness.call(who, GET, json!({ "id": hidden })).await;
            assert_eq!(refusal(&card), refusal(&unknown), "{who:?}");
            let history = events(&harness, who, &hidden.to_string()).await;
            assert_eq!(refusal(&history), refusal(&nothing), "{who:?}");
            assert_eq!(history.status(), 404, "{who:?}");
            for query in [
                json!({ "search": hidden }),
                json!({ "values": [hidden] }),
                json!({}),
            ] {
                let reply = harness.call(who, OPTIONS, query).await;
                let offered = data(&reply)["data"].as_array().expect("choices");
                assert!(
                    offered
                        .iter()
                        .all(|choice| choice["value"] != json!(hidden)),
                    "{who:?} {offered:?}"
                );
            }
        }
    }
    let unscoped = harness.call(Who::Admin, EVENTS, json!({})).await;
    assert_eq!(refusal(&unscoped).code, ErrorCode::NotFound);
}

#[tokio::test]
async fn a_machine_is_chosen_in_a_form_by_a_part_of_its_name_or_by_its_number() {
    let harness = booted().await;
    let account = harness.fixtures().accounts.a1;
    let named = |name| Machine {
        name,
        ..Machine::default()
    };
    let shop = machine(&harness, account, named("shop")).await;
    machine(&harness, account, named("mail")).await;
    for query in [
        json!({ "search": "HO" }),
        json!({ "search": shop }),
        json!({ "values": [shop] }),
    ] {
        let reply = harness.call(Who::A1, OPTIONS, query.clone()).await;
        assert_eq!(
            data(&reply)["data"],
            json!([{ "value": shop, "label": "shop" }]),
            "{query}"
        );
    }
}

#[tokio::test]
async fn a_customer_learns_nothing_of_the_node_and_the_cluster_only_when_there_are_several() {
    let harness = booted().await;
    let account = harness.fixtures().accounts.a1;
    let admin = harness.fixtures().principals.admin.id;
    let id = machine(
        &harness,
        account,
        Machine {
            ips: &["192.0.2.10"],
            ..Machine::default()
        },
    )
    .await;
    let tx = transaction(&harness).await;
    let node: Id = MAIN.parse().expect("the id of the first node");
    let entry = Entry {
        machine: &id,
        kind: EventKind::Stopped,
        reason: None,
        operation: None,
        principal: Some(&admin),
        node: Some(&node),
        at: chrono::Utc::now(),
    };
    record(&tx, entry).await.expect("a line of the history");
    commit(tx).await;
    let operator = harness.fixtures().principals.admin.login.clone();
    let hidden = ["node-1", "fast-shelf", "br-hidden", MAIN];
    for who in [Who::A1, Who::Reseller] {
        let list = harness.call(who, LIST, json!({})).await;
        let card = harness.call(who, GET, json!({ "id": id })).await;
        let history = events(&harness, who, &id.to_string()).await;
        assert_eq!(data(&history)["data"][0]["kind"], json!("stopped"));
        assert_eq!(
            data(&card)["interfaces"][0]
                .as_str()
                .and_then(|line| line.split_once(": "))
                .map(|(_, told)| told),
            Some("public, 192.0.2.10")
        );
        for reply in [&list, &card, &history] {
            let text = data(reply).to_string();
            for word in hidden.iter().chain([&operator.as_str()]) {
                assert!(!text.contains(word), "{who:?} is told {word}: {text}");
            }
            assert!(!text.contains(&admin.to_string()), "{who:?}: {text}");
        }
        assert!(data(&list)["columns"].is_null());
        assert!(data(&card)["epoch"].is_null());
        for key in ["nodeId", "epoch"] {
            let filtered = harness.call(who, LIST, by(key, MAIN)).await;
            assert_eq!(refusal(&filtered).code, ErrorCode::Validation, "{who:?}");
        }
        let nodes = harness
            .call(who, "vm.machine.node.options", json!({}))
            .await;
        assert_eq!(refusal(&nodes).code, ErrorCode::Forbidden, "{who:?}");
    }
    let owner = |reply: &Reply| data(reply)["owner"].is_null();
    assert!(owner(
        &harness.call(Who::A1, GET, json!({ "id": id })).await
    ));
    assert!(!owner(
        &harness.call(Who::Reseller, GET, json!({ "id": id })).await
    ));

    let card = harness.call(Who::Admin, GET, json!({ "id": id })).await;
    assert_eq!(data(&card)["node"], json!("node-1"));
    assert_eq!(
        data(&card)["disks"],
        json!(["Disk 1: 10 GiB, storage fast-shelf"])
    );
    let history = events(&harness, Who::Admin, &id.to_string()).await;
    assert_eq!(data(&history)["data"][0]["principal"], json!(operator));
    assert_eq!(data(&history)["data"][0]["nodeId"], json!(MAIN));

    execute(
        &harness,
        "INSERT INTO vm_node_cluster (id, name, created_at, updated_at) \
         VALUES ('00000000000000000000000002', 'spare', now(), now())",
    )
    .await;
    let list = harness.call(Who::A1, LIST, json!({})).await;
    assert_eq!(data(&list)["columns"]["items"][0]["key"], json!("cluster"));
    assert_eq!(data(&list)["data"][0]["cluster"], json!("main"));
    let card = harness.call(Who::A1, GET, json!({ "id": id })).await;
    assert_eq!(data(&card)["cluster"], json!("main"));
}

#[tokio::test]
async fn the_list_is_searched_by_name_and_address_and_narrowed_by_state_node_and_owner() {
    let harness = booted().await;
    let accounts = harness.fixtures().accounts.clone();
    let both = Machine {
        name: "both",
        ips: &["2001:db8::5", "192.0.2.5"],
        ..Machine::default()
    };
    machine(&harness, accounts.a1, both).await;
    let sixth = Machine {
        name: "sixth",
        state: "stopped",
        ips: &["2001:db8::6"],
        ..Machine::default()
    };
    machine(&harness, accounts.a2, sixth).await;
    let held = Machine {
        name: "held",
        ..Machine::default()
    };
    let held = machine(&harness, accounts.a2, held).await;
    execute(
        &harness,
        &format!("UPDATE vm_machine SET hold = TRUE WHERE id = '{held}'"),
    )
    .await;
    let all = listed(&harness, Who::Admin, json!({})).await;
    let told: Vec<Value> = all
        .iter()
        .map(|row| json!([row["name"], row["state"], row["address"]]))
        .collect();
    assert_eq!(
        told,
        [
            json!(["both", "running", "192.0.2.5"]),
            json!(["held", "suspended", null]),
            json!(["sixth", "stopped", "2001:db8::6"]),
        ]
    );
    let owner = accounts.a2.to_string();
    for (query, expected) in [
        (json!({ "search": "OT" }), &["both"][..]),
        (json!({ "search": "2001:DB8" }), &["both", "sixth"]),
        (json!({ "search": "2.0.2.5" }), &["both"]),
        (by("state", "running"), &["both"]),
        (by("state", "suspended"), &["held"]),
        (by("nodeId", MAIN), &["both", "held", "sixth"]),
        (by("nodeId", &owner), &[]),
        (by("accountId", &owner), &["held", "sixth"]),
    ] {
        let found = listed(&harness, Who::Admin, query.clone()).await;
        assert_eq!(names(&found), expected, "{query}");
    }
    let wrong = harness
        .call(Who::Admin, LIST, by("state", "sleeping"))
        .await;
    assert_eq!(
        refusal(&wrong).fields[0].key.as_deref(),
        Some("keel.error.list.filter_value")
    );
    let nodes = harness
        .call(Who::Admin, "vm.machine.node.options", json!({}))
        .await;
    assert_eq!(
        data(&nodes)["data"],
        json!([{ "value": MAIN, "label": "node-1" }])
    );
}

#[tokio::test]
async fn the_totals_of_the_list_count_the_whole_selection_and_not_the_page() {
    let harness = booted().await;
    let account = harness.fixtures().accounts.a1;
    for (name, state, vcpu) in [
        ("a", "running", 1),
        ("b", "stopped", 2),
        ("c", "running", 4),
    ] {
        let one = Machine {
            name,
            state,
            vcpu,
            disks_mib: &[1024, 2048],
            ..Machine::default()
        };
        machine(&harness, account, one).await;
    }
    let first = json!({ "pageSize": 1, "sort": { "key": "vcpu", "dir": "desc" } });
    let reply = harness.call(Who::A1, LIST, first).await;
    let page = data(&reply);
    assert_eq!(names(page["data"].as_array().expect("rows")), ["c"]);
    assert_eq!(page["total"], json!(3));
    assert_eq!(
        page["totals"],
        json!({ "vcpu": 7, "memory": 3072 * MIB, "disk": 9216 * MIB })
    );
    assert_eq!(page["footer"], json!("Machines: 3, running: 2"));
    let reply = harness.call(Who::A1, LIST, by("state", "running")).await;
    assert_eq!(data(&reply)["totals"]["vcpu"], json!(5));
    assert_eq!(data(&reply)["footer"], json!("Machines: 2, running: 2"));
}

#[tokio::test]
async fn a_request_fits_up_to_every_limit_and_names_the_one_it_passes_by_a_unit() {
    let harness = booted().await;
    let accounts = harness.fixtures().accounts.clone();
    let one = Amounts {
        machines: 1,
        vcpu: 1,
        memory_mib: 1024,
        disk_mib: 10_240,
        ipv4: 1,
    };
    let none = reserve(&harness, accounts.a1, one).await.unwrap_err();
    assert_eq!(none.params()["limit"], json!(MACHINES));
    assert_eq!(none.params()["free"], json!(0));
    assert!(reserve(&harness, accounts.root, one).await.is_ok());

    machine(
        &harness,
        accounts.a1,
        Machine {
            ips: &["192.0.2.5", "2001:db8::5"],
            ..Machine::default()
        },
    )
    .await;
    let more = |change: fn(&mut Amounts)| {
        let mut asked = one;
        change(&mut asked);
        asked
    };
    let measures = [
        (MACHINES, 2, 1, more(|asked| asked.machines += 1)),
        (VCPU, 2, 1, more(|asked| asked.vcpu += 1)),
        (
            MEMORY,
            2048 * MIB,
            1024,
            more(|asked| asked.memory_mib += 1),
        ),
        (
            DISK,
            20_480 * MIB,
            10_240,
            more(|asked| asked.disk_mib += 1),
        ),
        (IPV4, 2, 1, more(|asked| asked.ipv4 += 1)),
    ];
    for (key, max, ..) in measures {
        limit(&harness, accounts.a1, key, max).await;
    }
    reserve(&harness, accounts.a1, one)
        .await
        .expect("exactly up to the limits");
    for (key, _, free, asked) in measures {
        let refused = reserve(&harness, accounts.a1, asked).await.unwrap_err();
        assert_eq!(refused.code(), ErrorCode::LimitExceeded, "{key}");
        assert_eq!(refused.params()["limit"], json!(key));
        assert_eq!(refused.params()["free"], json!(free), "{key}");
    }
    limit(&harness, accounts.reseller, VCPU, 1).await;
    let above = reserve(&harness, accounts.a1, one).await.unwrap_err();
    assert_eq!(above.params()["limit"], json!(VCPU));

    let db = Db::from_connection(harness.db().clone());
    let mut used = Vec::new();
    for usage in harness.registry().contributions().of::<LimitUsage>() {
        if usage.key().starts_with("vm.") {
            let spent = usage.used(accounts.a1, &db).await.expect("a number");
            used.push((usage.key().to_owned(), spent));
        }
    }
    used.sort();
    let expected = [
        (DISK, 10_240 * MIB),
        (IPV4, 1),
        (MACHINES, 1),
        (MEMORY, 1024 * MIB),
        (VCPU, 1),
    ];
    assert_eq!(used, expected.map(|(key, spent)| (key.to_owned(), spent)));
}

#[tokio::test]
async fn two_reservations_at_once_do_not_pass_the_limit_together() {
    let harness = booted().await;
    let account = harness.fixtures().accounts.a1;
    limit(&harness, account, MACHINES, 1).await;
    let quota = quota(&harness);
    let one = Amounts {
        machines: 1,
        ..Amounts::default()
    };
    let first = transaction(&harness).await;
    quota
        .reserve(&first, &account, &one)
        .await
        .expect("room for one");
    let second = transaction(&harness).await;
    let waiting = quota.reserve(&second, &account, &one);
    tokio::pin!(waiting);
    tokio::select! {
        done = &mut waiting => panic!("the second did not wait: {done:?}"),
        () = tokio::time::sleep(BLOCKED) => {}
    }
    machine(&harness, account, Machine::default()).await;
    commit(first).await;
    let refused = waiting.await.unwrap_err();
    assert_eq!(refused.params()["limit"], json!(MACHINES));
}

#[tokio::test]
async fn a_deleted_machine_frees_the_limits_and_its_mac_and_keeps_its_name_and_history() {
    let harness = booted().await;
    let account = harness.fixtures().accounts.a1;
    limit(&harness, account, MACHINES, 1).await;
    let one = Amounts {
        machines: 1,
        ..Amounts::default()
    };
    let id = machine(&harness, account, Machine::default()).await;
    let tx = transaction(&harness).await;
    let created = Entry {
        machine: &id,
        kind: EventKind::Created,
        reason: None,
        operation: None,
        principal: None,
        node: None,
        at: chrono::Utc::now(),
    };
    record(&tx, created).await.expect("a line of the history");
    commit(tx).await;
    let same_mac = "UPDATE vm_interface SET mac = '02:00:00:00:ff:ff'";
    execute(&harness, same_mac).await;
    assert!(reserve(&harness, account, one).await.is_err());

    execute(
        &harness,
        &format!("UPDATE vm_machine SET want = 'deleted', deleted_at = now() WHERE id = '{id}'"),
    )
    .await;
    reserve(&harness, account, one)
        .await
        .expect("the place is free");
    machine(&harness, account, Machine::default()).await;
    execute(&harness, same_mac).await;
    assert_eq!(listed(&harness, Who::Admin, json!({})).await.len(), 1);
    for who in [Who::A1, Who::Reseller, Who::Admin] {
        let card = harness.call(who, GET, json!({ "id": id })).await;
        assert_eq!(refusal(&card).code, ErrorCode::NotFound, "{who:?}");
    }
    let history = events(&harness, Who::Admin, &id.to_string()).await;
    assert_eq!(data(&history)["heading"], json!("web"));
    assert_eq!(data(&history)["data"][0]["kind"], json!("created"));
}

#[tokio::test]
async fn a_second_operation_on_a_machine_is_refused_with_the_kind_of_the_first() {
    let harness = booted().await;
    let account = harness.fixtures().accounts.a1;
    let id = machine(&harness, account, Machine::default()).await;
    let first = transaction(&harness).await;
    begin(&first, starting(&id, OperationKind::SnapshotDelete))
        .await
        .expect("the first operation");
    let refused = {
        let second = transaction(&harness).await;
        let waiting = begin(&second, starting(&id, OperationKind::Stop));
        tokio::pin!(waiting);
        tokio::select! {
            done = &mut waiting => panic!("the second did not wait: {done:?}"),
            () = tokio::time::sleep(BLOCKED) => {}
        }
        commit(first).await;
        waiting.await.unwrap_err()
    };
    assert_eq!(refused.code(), ErrorCode::Conflict);
    assert_eq!(refused.key(), "vm.machine.error.busy.snapshot_delete");
    assert_eq!(refused.params()["operation"], json!("snapshot_delete"));

    let card = harness.call(Who::A1, GET, json!({ "id": id })).await;
    assert_eq!(data(&card)["operation"]["kind"], json!("snapshot_delete"));
    assert!(data(&card)["previousError"].is_null());
    execute(
        &harness,
        "UPDATE vm_operation SET state = 'failed', ended_at = now(), \
         error = 'vm.machine.error.busy.stop'",
    )
    .await;
    let card = harness.call(Who::A1, GET, json!({ "id": id })).await;
    assert!(data(&card)["operation"].is_null());
    assert_eq!(
        data(&card)["previousError"],
        json!("The machine is being powered off. Try again when this is done")
    );
    let again = transaction(&harness).await;
    begin(&again, starting(&id, OperationKind::Stop))
        .await
        .expect("the machine is free again");
}

#[tokio::test]
async fn deleted_disks_stay_within_the_disk_limit_until_their_time_is_up() {
    let harness = booted().await;
    let accounts = harness.fixtures().accounts.clone();
    let quota = quota(&harness);
    let now = harness.clock().now();
    let near = now + chrono::Duration::hours(1);
    for account in [accounts.a1, accounts.root] {
        for (written, until) in [
            (100, now),
            (60, near),
            (30, now + chrono::Duration::hours(9)),
        ] {
            let (row, until) = (Id::generate(), until.to_rfc3339());
            execute(
                &harness,
                &format!(
                    "INSERT INTO vm_trash \
                         (id, machine_id, account_id, node_id, storage_id, written_mib, until) \
                     VALUES ('{row}', '{row}', '{account}', '{MAIN}', '{MAIN}', {written}, '{until}')"
                ),
            )
            .await;
        }
    }
    let tx = transaction(&harness).await;
    quota
        .trash_allows(&tx, &accounts.a1, u64::MAX)
        .await
        .expect("no limit, no refusal");
    limit(&harness, accounts.a1, DISK, 100 * MIB).await;
    quota
        .trash_allows(&tx, &accounts.a1, 10)
        .await
        .expect("exactly up to the limit");
    let left = async || {
        let left = quota.left(&tx, &accounts.a1).await.expect("what is left");
        left["disk"]
    };
    let free = Left {
        max: 100,
        free: 100,
        until: None,
    };
    assert_eq!(left().await, free);
    limit(&harness, accounts.a1, DISK, 89 * MIB).await;
    let none = Left {
        max: 89,
        free: 0,
        until: Some(near),
    };
    assert_eq!(left().await, none);
    let full = Machine {
        disks_mib: &[89],
        ..Machine::default()
    };
    machine(&harness, accounts.a1, full).await;
    assert_eq!(
        left().await,
        Left {
            until: None,
            ..none
        }
    );
    limit(&harness, accounts.a1, DISK, 100 * MIB).await;
    let refused = quota.trash_allows(&tx, &accounts.a1, 11).await.unwrap_err();
    assert_eq!(refused.code(), ErrorCode::Conflict);
    assert_eq!(refused.key(), "vm.disk.error.trash");
    let told: chrono::DateTime<chrono::Utc> = refused.params()["until"]
        .as_str()
        .and_then(|until| until.parse().ok())
        .expect("the moment the nearest place is freed");
    assert_eq!(told, near);
    quota
        .trash_allows(&tx, &accounts.root, u64::MAX)
        .await
        .expect("the installation itself has no limit");
}

#[tokio::test]
async fn a_secret_of_a_machine_is_read_with_the_key_of_the_installation_alone() {
    let harness = booted().await;
    let other = booted().await;
    let cipher = |harness: &Harness| {
        harness
            .registry()
            .services()
            .get::<dyn SecretCipher>()
            .expect("the cipher")
    };
    let id = machine(&harness, harness.fixtures().accounts.a1, Machine::default()).await;
    let own = cipher(&harness);
    let db = Db::from_connection(harness.db().clone());
    let plain = "ssh-ed25519 of the customer";
    secret::keep(
        &db,
        own.as_ref(),
        &id,
        &Secret::new(plain),
        chrono::Utc::now(),
    )
    .await
    .expect("the secret is kept");
    let stored = rows(&harness, "SELECT sealed FROM vm_machine_secret").await;
    assert_eq!(stored.len(), 1);
    assert!(!stored[0].contains("ssh-ed25519"), "{stored:?}");
    let read = secret::read(&db, own.as_ref(), &id)
        .await
        .expect("a secret");
    assert_eq!(read.expect("it").expose(), plain);
    let refused = secret::read(&db, cipher(&other).as_ref(), &id)
        .await
        .unwrap_err();
    assert_eq!(refused.key(), "vm.machine.error.secret");
    secret::forget(&db, &id).await.expect("forgotten");
    assert!(
        rows(&harness, "SELECT sealed FROM vm_machine_secret")
            .await
            .is_empty()
    );
}

#[tokio::test]
async fn what_a_machine_stands_on_is_not_deleted_and_its_image_leaves_its_name() {
    let harness = booted().await;
    let one = Machine {
        ips: &["192.0.2.5"],
        ..Machine::default()
    };
    machine(&harness, harness.fixtures().accounts.a1, one).await;
    let image = Id::generate();
    execute(
        &harness,
        &format!(
            "INSERT INTO vm_image (id, name, family, arch, catalog, url, min_disk_mib, login, \
                                   firmware, audience, created_at, updated_at) \
             VALUES ('{image}', 'renamed', 'debian', 'x86_64', 'debian', \
                     'https://images.example.org/base.qcow2', 4096, 'debian', 'uefi', 'everyone', \
                     now(), now()); \
             UPDATE vm_machine SET image_id = '{image}', image_name = 'debian'; \
             DELETE FROM vm_interface_address"
        ),
    )
    .await;
    for (function, table, key) in [
        ("vm.network.delete", "vm_network", "vm.network.error.in_use"),
        (
            "vm.node.storage.delete",
            "vm_node_storage",
            "vm.node.error.storage_used",
        ),
    ] {
        execute(
            &harness,
            "DELETE FROM vm_address; DELETE FROM vm_address_pool",
        )
        .await;
        let ids = rows(&harness, &format!("SELECT id FROM {table}")).await;
        let reply = harness
            .call(Who::Admin, function, json!({ "ids": ids }))
            .await;
        assert_eq!(refusal(&reply).code, ErrorCode::Conflict, "{function}");
        assert_eq!(refusal(&reply).key, key);
    }
    let system = async || listed(&harness, Who::Admin, json!({})).await[0]["system"].clone();
    assert_eq!(system().await, json!("renamed"));
    let deleted = harness
        .call(Who::Admin, "vm.image.delete", json!({ "ids": [image] }))
        .await;
    assert_eq!(data(&deleted)["deleted"], json!(1));
    assert_eq!(system().await, json!("debian"));
}

#[tokio::test]
async fn the_machines_come_first_in_the_menu_and_a_customer_has_them_too() {
    let harness = booted().await;
    let http = harness.http().await;
    for who in [Who::Admin, Who::A1, Who::Reseller] {
        let boot = http.get(who, "/api/v1/boot").await.json();
        let branch = boot["menu"]
            .as_array()
            .expect("groups")
            .iter()
            .filter_map(|group| group["items"].as_array())
            .flatten()
            .find(|item| item["path"] == json!("vm/machines"))
            .unwrap_or_else(|| panic!("{who:?} has no machines in the menu"));
        assert_eq!(branch["func"], json!(LIST), "{who:?}");
        assert_eq!(branch["children"][0]["path"], json!("vm/machines/machines"));
        assert_eq!(branch["children"][0]["func"], json!(LIST), "{who:?}");
    }
    http.stop().await.expect("the server stops");
}
