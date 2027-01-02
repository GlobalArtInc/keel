use keel::prelude::*;
use keel_testkit::{Reply, Who, tokio};
use keel_vm_machines::limits::{IPV4, MEMORY, VCPU};

use crate::addresses::merge;
use crate::advance::DISK_MIB;
use crate::create::{Site, network, pool, pool_of};
use crate::images::{image, refused};
use crate::machines::limit;
use crate::support::{MAIN, data, execute};

const FORM: &str = "vm.machine.form";
const MIB: u64 = 1024 * 1024;
const SECOND: &str = "00000000000000000000000002";
const SPARE: &str = "0000000000000000000000000A";
const UNASKED: &str = "CREATE FUNCTION vm_test_unasked() RETURNS trigger LANGUAGE plpgsql AS \
        $$ BEGIN RETURN NULL; END $$; \
    CREATE TRIGGER vm_test_unasked BEFORE UPDATE ON vm_node FOR EACH ROW \
        WHEN (OLD.name = 'node-2') EXECUTE FUNCTION vm_test_unasked()";

impl Site {
    pub async fn fill(&self, who: Who, changed: &str, changes: Value) -> Reply {
        let params = json!({ "values": self.asked(changes), "changed": changed });
        self.stand.panel.call(who, FORM, params).await
    }

    async fn add_a_node_with_a_spare_storage(&self) {
        let sql = format!(
            "{UNASKED}; \
             INSERT INTO vm_node (id, cluster_id, name, state, boot_id, probe, measured, seen_at, created_at, updated_at) \
                 SELECT '{SECOND}', cluster_id, 'node-2', state, boot_id, probe, measured, seen_at, now(), now() \
                 FROM vm_node WHERE id = '{MAIN}'; \
             INSERT INTO vm_node_storage (id, cluster_id, name, created_at) \
                 VALUES ('{SPARE}', '{MAIN}', 'spare', now()); \
             INSERT INTO vm_node_storage_state (storage_id, node_id, total_mib, free_mib, clones, prepared, seen_at) \
                 SELECT id, '{SECOND}', 2000000, CASE name WHEN 'spare' THEN 2000000 ELSE 1900000 END, TRUE, TRUE, now() \
                 FROM vm_node_storage WHERE name IN ('local', 'spare')"
        );
        execute(&self.stand.panel, &sql).await;
    }

    async fn choices(&self, who: Who, of: &str, query: Value) -> Vec<Value> {
        let function = format!("vm.machine.{of}.options");
        let reply = self.stand.panel.call(who, &function, query).await;
        let found = data(&reply)["data"].as_array().expect("choices");
        found.iter().map(|choice| choice["value"].clone()).collect()
    }
}

fn values(choices: &Value) -> Vec<&Value> {
    let choices = choices.as_array().expect("choices");
    choices.iter().map(|choice| &choice["value"]).collect()
}

#[tokio::test]
async fn what_is_left_of_every_limit_is_told_and_what_has_none_is_not() {
    let site = Site::new().await;
    let panel = &site.stand.panel;
    let a1 = panel.fixtures().accounts.a1;
    limit(panel, a1, MEMORY, 3072 * MIB).await;
    data(&site.create(Who::A1, json!({})).await);
    limit(panel, a1, VCPU, 1).await;
    let expected = json!({
        "machines": { "max": 10, "free": 9 },
        "vcpu": { "max": 1, "free": 0 },
        "memory": { "max": 3072, "free": 1024 },
    });
    for (who, changes) in [(Who::A1, json!({})), (Who::Admin, json!({ "account": a1 }))] {
        let reply = site.fill(who, "vcpu", changes).await;
        assert_eq!(data(&reply)["limits"], expected, "{who:?}");
    }
    let reply = site.fill(Who::Admin, "vcpu", json!({})).await;
    assert_eq!(data(&reply)["limits"], json!({}));
    let mut refusals = Vec::new();
    for unreachable in [panel.fixtures().accounts.a2, Id::generate()] {
        let foreign = json!({ "account": unreachable });
        let reply = site.fill(Who::A1, "account", foreign).await;
        refusals.push(refused(&reply, "account").expect("a reason"));
    }
    assert_eq!(refusals[0], refusals[1]);
}

#[tokio::test]
async fn an_administrator_sees_the_place_a_creation_takes_and_nobody_else_sees_a_node() {
    let site = Site::new().await;
    let panel = &site.stand.panel;
    let a1 = panel.fixtures().accounts.a1;
    let storage = site.row("SELECT id FROM vm_node_storage").await;
    let place = json!({ "node": MAIN, "storage": storage });
    let mut named = place.clone();
    merge(&mut named, json!({ "account": a1 }));
    for (who, changes) in [
        (Who::A1, json!({})),
        (Who::A1, place.clone()),
        (Who::Reseller, named),
    ] {
        let reply = site.fill(who, "vcpu", changes).await;
        let answer = data(&reply);
        assert_eq!(answer["image"]["minDiskMib"], json!(DISK_MIB));
        assert_eq!(answer["image"]["login"], json!("debian"));
        assert!(answer["nodes"].is_null() && answer["place"].is_null());
        let answer = answer.to_string();
        for hidden in [MAIN, "node-1", storage.as_str(), "local", "\"storage\""] {
            assert!(!answer.contains(hidden), "{who:?} sees {hidden}: {answer}");
        }
    }

    let reply = site.fill(Who::Admin, "vcpu", json!({})).await;
    let answer = data(&reply);
    let spare = answer["nodes"][0]["freeMemoryMib"]
        .as_i64()
        .expect("free memory");
    let room: i64 = site
        .row("SELECT free_mib::text FROM vm_node_storage_state")
        .await
        .parse()
        .expect("free storage");
    let node = json!([{
        "id": MAIN,
        "name": "node-1",
        "reason": null,
        "freeMemoryMib": spare,
        "storages": [{ "id": storage, "freeMib": room }],
    }]);
    assert_eq!((&answer["nodes"], &answer["place"]), (&node, &place));
    for (memory, taken) in [(spare, &place), (spare + 1, &Value::Null)] {
        let asked = json!({ "memoryMib": memory });
        let reply = site.fill(Who::Admin, "memoryMib", asked).await;
        assert_eq!(&data(&reply)["place"], taken, "{memory}");
    }
    assert_eq!(values(&answer["options"]["node"]), [&json!(MAIN)]);
    assert_eq!(values(&answer["options"]["storage"]), [&json!(storage)]);
    let gone = json!({ "node": Id::generate(), "storage": Id::generate() });
    let reply = site.fill(Who::Admin, "network", gone).await;
    let answer = data(&reply);
    assert_eq!(answer["values"], json!({ "node": null, "storage": null }));
    assert_eq!(answer["place"], place);

    let huge = json!({ "memoryMib": 61_000 });
    let reply = site.fill(Who::Admin, "memoryMib", huge).await;
    let answer = data(&reply);
    assert_eq!(answer["place"], Value::Null);
    let why = json!("The node has not enough memory left");
    assert_eq!(answer["nodes"][0]["reason"], why);
    assert_eq!(answer["options"]["node"][0]["hint"], why);
    assert_eq!(
        site.choices(Who::Admin, "storage", json!({})).await,
        [json!(storage)]
    );
    for who in [Who::A1, Who::Reseller] {
        let reply = panel
            .call(who, "vm.machine.storage.options", json!({}))
            .await;
        assert!(reply.data().is_none(), "{who:?}");
    }
}

#[tokio::test]
async fn a_node_that_takes_no_machine_tells_neither_free_memory_nor_free_storage() {
    let site = Site::new().await;
    execute(&site.stand.panel, "UPDATE vm_node SET maintenance = TRUE").await;
    let reply = site
        .fill(Who::Admin, "vcpu", json!({ "source": null }))
        .await;
    let node = json!([{
        "id": MAIN,
        "name": "node-1",
        "reason": "The node is in maintenance",
        "freeMemoryMib": null,
        "storages": [],
    }]);
    assert_eq!(data(&reply)["nodes"], node);
}

#[tokio::test]
async fn the_place_the_form_tells_is_the_one_the_next_creation_takes_wherever_it_moves() {
    let site = Site::new().await;
    let local = site.row("SELECT id FROM vm_node_storage").await;
    site.add_a_node_with_a_spare_storage().await;
    let table = [
        ("one", json!({}), MAIN, local.as_str()),
        ("two", json!({}), SECOND, SPARE),
        ("three", json!({ "node": MAIN }), MAIN, local.as_str()),
        ("four", json!({ "storage": SPARE }), SECOND, SPARE),
        (
            "five",
            json!({ "node": SECOND, "storage": local }),
            SECOND,
            local.as_str(),
        ),
    ];
    for (name, mut asked, node, storage) in table {
        merge(&mut asked, json!({ "name": name }));
        let reply = site.fill(Who::Admin, "vcpu", asked.clone()).await;
        let place = json!({ "node": node, "storage": storage });
        assert_eq!(data(&reply)["place"], place, "{name}");
        data(&site.create(Who::Admin, asked).await);
        let taken = format!(
            "SELECT concat_ws(' ', machine.node_id, disk.storage_id) FROM vm_machine machine \
             JOIN vm_disk disk ON disk.machine_id = machine.id WHERE machine.name = '{name}'"
        );
        assert_eq!(site.row(&taken).await, format!("{node} {storage}"));
    }
}

#[tokio::test]
async fn pools_come_with_a_newly_chosen_network_alone_and_a_cleared_one_stays_cleared() {
    let site = Site::new().await;
    let panel = &site.stand.panel;
    let a1 = panel.fixtures().accounts.a1;
    let (pool4, pool6) = (site.pool, site.pool6);
    let both = json!({ "pool4": pool4, "ip4": null, "pool6": pool6, "ip6": null });
    let nothing = json!({ "pool4": null, "pool6": null });
    let table = [
        ("network", nothing.clone(), both),
        ("network", json!({ "pool4": null }), json!({})),
        ("network", json!({ "pool6": null }), json!({})),
        ("account", nothing.clone(), json!({})),
        ("source", nothing.clone(), json!({})),
    ];
    for (changed, mut given, expected) in table {
        merge(&mut given, json!({ "account": a1 }));
        let reply = site.fill(Who::Reseller, changed, given.clone()).await;
        assert_eq!(data(&reply)["values"], expected, "{changed} {given}");
    }

    limit(panel, a1, IPV4, 0).await;
    let reply = site.fill(Who::A1, "network", nothing).await;
    let answer = data(&reply);
    assert_eq!(answer["values"], json!({ "pool6": pool6, "ip6": null }));
    assert_eq!(values(&answer["options"]["pool4"]), [&json!(pool4)]);
}

#[tokio::test]
async fn a_network_brings_the_pools_of_the_account_and_another_account_takes_them_back() {
    let site = Site::new().await;
    let accounts = site.stand.panel.fixtures().accounts.clone();
    let audience = json!({ "audience": "accounts", "accounts": [accounts.a2] });
    let closed = network(&site.stand, "closed", audience).await;
    let four = pool_of(&site.stand, closed, "198.51.100.0/29").await;
    let filled = |account: Id, changed: &'static str, changes: Value| {
        let mut all = json!({ "account": account });
        merge(&mut all, changes);
        site.fill(Who::Admin, changed, all)
    };
    let chosen = json!({ "network": closed, "ip4": "192.0.2.5" });
    let reply = filled(accounts.a2, "network", chosen).await;
    let answer = data(&reply);
    assert_eq!(
        answer["values"],
        json!({ "pool4": four, "ip4": null, "pool6": null, "ip6": null })
    );
    let offer = json!([{ "id": four, "subnet": "198.51.100.0/29", "next": "198.51.100.1", "reserved": [] }]);
    assert_eq!(answer["pools"], offer);
    assert_eq!(values(&answer["options"]["pool4"]), [&json!(four)]);
    assert_eq!(answer["options"]["pool6"], json!([]));

    let left_out = json!({ "network": closed, "pool4": null, "pool6": null });
    let reply = filled(accounts.a2, "vcpu", left_out).await;
    assert_eq!(data(&reply)["values"], json!({}));

    let chosen = json!({ "network": closed, "pool4": four, "pool6": null });
    let reply = filled(accounts.a1, "account", chosen).await;
    let answer = data(&reply);
    assert_eq!(
        answer["values"],
        json!({ "network": null, "pool4": null, "ip4": null })
    );
    assert_eq!(answer["pools"], json!([]));
    assert_eq!(
        values(&answer["options"]["network"]),
        [&json!(site.network)]
    );
}

#[tokio::test]
async fn only_what_the_account_of_the_machine_may_use_is_offered_even_by_its_number() {
    let site = Site::new().await;
    let panel = &site.stand.panel;
    let accounts = panel.fixtures().accounts.clone();
    let hidden = json!({ "audience": "admins" });
    let secret = network(&site.stand, "secret", hidden.clone()).await;
    let elsewhere = pool_of(&site.stand, secret, "198.51.100.0/29").await;
    let closed = pool(&site.stand, site.network, "203.0.113.0/29", hidden).await;
    let far = image(panel, json!({ "name": "far", "arch": "aarch64" })).await;
    execute(
        panel,
        "UPDATE vm_image SET audience = 'admins' WHERE name = 'base'",
    )
    .await;
    let hidden = [
        ("network", secret),
        ("pool", elsewhere),
        ("pool", closed),
        ("image", site.image),
        ("image", far),
    ];
    let a1 = json!({ "account": accounts.a1 });
    for (of, id) in hidden {
        for (who, scope) in [
            (Who::A1, json!({})),
            (Who::A1, json!({ "account": accounts.root })),
            (Who::Reseller, a1.clone()),
            (Who::Admin, a1.clone()),
        ] {
            for query in [
                json!({}),
                json!({ "values": [id] }),
                json!({ "search": id }),
            ] {
                let mut query = query;
                merge(&mut query, json!({ "scope": scope.clone() }));
                let found = site.choices(who, of, query).await;
                assert!(!found.contains(&json!(id)), "{who:?} {of} {scope}");
            }
        }
    }
    for (of, id) in [("network", site.network), ("pool", site.pool6)] {
        let found = |scope: Value| {
            let query = json!({ "scope": scope, "values": [id], "search": id });
            site.choices(Who::A1, of, query)
        };
        for own in [json!({}), json!({ "account": null })] {
            assert_eq!(found(own).await, [json!(id)], "{of}");
        }
        for foreign in [json!(accounts.a2), json!("nobody")] {
            let found = found(json!({ "account": foreign })).await;
            assert_eq!(found, Vec::<Value>::new(), "{of} {foreign}");
        }
    }
    let of_network = json!({ "scope": { "network": secret } });
    let found = site.choices(Who::Admin, "pool", of_network).await;
    assert_eq!(found, [json!(elsewhere)]);
    let own = site.choices(Who::Admin, "image", json!({})).await;
    assert_eq!(own, [json!(site.image)]);
    let query = json!({ "values": [closed], "search": closed });
    let named = panel
        .call(Who::Admin, "vm.address.pool.options", query)
        .await;
    assert_eq!(values(&data(&named)["data"]), [&json!(closed)]);
}
