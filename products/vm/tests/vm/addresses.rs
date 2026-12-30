use std::collections::BTreeSet;
use std::net::IpAddr;
use std::time::Duration;

use keel::prelude::*;
use keel::sdk::chrono;
use keel::sdk::sea_orm::{ConnectionTrait, DbBackend, Statement, TransactionTrait};
use keel::types::{ErrorCode, TaskState};
use keel_system::cron::api::{ERROR_RUNNING, Outcome, Scheduler};
use keel_system::tasks::api::Drain;
use keel_testkit::{Harness, Reply, Who, tokio};
use keel_vm_addresses::api::{AddressRef, Addresses};
use tokio::task::JoinSet;

use crate::support::without_agent;

const MAIN: &str = "00000000000000000000000001";
const NOT_FOUND: &str = "keel.error.not_found";
const TAKEN: &str = "vm.address.error.taken";
const KEPT_OUT: &str = "vm.address.error.kept_out";
const EXHAUSTED: &str = "vm.address.error.exhausted";
const WAIT: Duration = Duration::from_secs(30);
const PAUSE: Duration = Duration::from_millis(10);
const WAITING: &str = "SELECT count(*)::text AS value FROM pg_stat_activity \
    WHERE datname = current_database() AND wait_event_type = 'Lock' \
    AND query LIKE '%vm_address%'";

struct Stand {
    harness: Harness,
    network: Id,
}

impl Stand {
    async fn new() -> Self {
        let harness = without_agent()
            .module(&keel_system::tasks::MODULE)
            .boot()
            .await;
        let network = network(&harness, "public", "everyone").await;
        Self { harness, network }
    }

    async fn admin(&self, function: &str, params: Value) -> Reply {
        self.harness.call(Who::Admin, function, params).await
    }

    async fn create(&self, subnet: &str, changes: Value) -> Reply {
        let mut params = json!({
            "network": self.network,
            "subnet": subnet,
            "audience": "everyone",
        });
        merge(&mut params, changes);
        self.admin("vm.address.pool.create", params).await
    }

    async fn pool(&self, subnet: &str, changes: Value) -> Id {
        id(&self.create(subnet, changes).await)
    }

    async fn edit(&self, pool: Id, changes: Value) -> Reply {
        let mut params = json!({ "id": pool, "audience": "everyone", "restHours": 24 });
        merge(&mut params, changes);
        self.admin("vm.address.pool.edit", params).await
    }

    async fn reserve(&self, pool: Id, address: &str, account: Id) -> Reply {
        let params = json!({
            "pool": pool,
            "address": address,
            "account": account,
            "reason": "for a mail server",
        });
        self.admin("vm.address.reserve", params).await
    }

    async fn block(&self, pool: Id, address: &str) -> Reply {
        let params = json!({ "pool": pool, "address": address, "reason": "answers a ping" });
        self.admin("vm.address.block", params).await
    }

    fn addresses(&self) -> Arc<dyn Addresses> {
        self.harness
            .registry()
            .services()
            .get::<dyn Addresses>()
            .expect("the address module provides the addresses")
    }

    fn a1(&self) -> Id {
        self.harness.fixtures().accounts.a1
    }

    async fn begin(&self) -> Db {
        Db::from_transaction(self.harness.db().begin().await.expect("a transaction"))
    }

    async fn take_as(
        &self,
        pool: Id,
        wish: Option<&str>,
        account: Id,
        holder: Id,
    ) -> Result<AddressRef> {
        self.take_in(self.network, pool, wish, account, holder)
            .await
    }

    async fn take_in(
        &self,
        network: Id,
        pool: Id,
        wish: Option<&str>,
        account: Id,
        holder: Id,
    ) -> Result<AddressRef> {
        let tx = self.begin().await;
        let taken = self
            .addresses()
            .take(&tx, &network, &pool, wish.map(ip), &account, &holder)
            .await;
        end(tx, taken.is_ok()).await;
        taken
    }

    async fn take(&self, pool: Id) -> AddressRef {
        self.take_as(pool, None, self.a1(), Id::generate())
            .await
            .expect("an address")
    }

    async fn release(&self, address: &AddressRef, at: chrono::DateTime<chrono::Utc>) {
        let tx = self.begin().await;
        self.addresses()
            .release(&tx, address, at)
            .await
            .expect("the address is released");
        end(tx, true).await;
    }

    async fn bind(&self, address: &AddressRef) -> Result<()> {
        let tx = self.begin().await;
        let bound = self.addresses().bind(&tx, address).await;
        end(tx, bound.is_ok()).await;
        bound
    }

    async fn value(&self, sql: &str) -> Option<String> {
        self.harness
            .db()
            .query_one(Statement::from_string(DbBackend::Postgres, sql))
            .await
            .expect("the query runs")
            .and_then(|row| row.try_get("", "value").expect("a text"))
    }

    async fn state(&self, address: &str) -> Option<String> {
        self.value(&format!(
            "SELECT state AS value FROM vm_address WHERE ip = '{address}'"
        ))
        .await
    }

    async fn waiting(&self, sessions: i64) {
        tokio::time::timeout(WAIT, async {
            while self.value(WAITING).await != Some(sessions.to_string()) {
                tokio::time::sleep(PAUSE).await;
            }
        })
        .await
        .expect("the sessions wait for a lock");
    }

    async fn listed(&self, who: Who) -> Vec<Value> {
        let reply = self.harness.call(who, "vm.address.list", json!({})).await;
        data(&reply)["data"].as_array().expect("rows").clone()
    }
}

async fn network(harness: &Harness, name: &str, audience: &str) -> Id {
    let params =
        json!({ "cluster": MAIN, "name": name, "bridge": name, "vlan": 7, "audience": audience });
    id(&harness.call(Who::Admin, "vm.network.create", params).await)
}

fn merge(params: &mut Value, changes: Value) {
    let Value::Object(changes) = changes else {
        panic!("changes by field");
    };
    for (field, value) in changes {
        params[field] = value;
    }
}

async fn end(tx: Db, keep: bool) {
    let tx = tx
        .into_transaction()
        .expect("nobody else holds the transaction")
        .expect("a transaction");
    if keep {
        tx.commit().await.expect("the transaction is committed");
    } else {
        tx.rollback().await.expect("the transaction is rolled back");
    }
}

fn ip(text: &str) -> IpAddr {
    text.parse().expect("an address")
}

fn data(reply: &Reply) -> &Value {
    reply
        .data()
        .unwrap_or_else(|| panic!("an answer was expected, got {:?}", reply.error()))
}

fn id(reply: &Reply) -> Id {
    data(reply)["id"]
        .as_str()
        .and_then(|id| id.parse().ok())
        .expect("an id")
}

fn refused(reply: &Reply, path: &str) -> String {
    let error = reply.error().expect("a refusal");
    assert_eq!(error.code, ErrorCode::Validation, "{error:?}");
    assert_eq!(error.fields[0].path, path, "{error:?}");
    error.fields[0].key.clone().expect("the key of the field")
}

fn conflict(reply: &Reply) -> String {
    let error = reply.error().expect("a refusal");
    assert_eq!(error.code, ErrorCode::Conflict, "{error:?}");
    error.key.clone()
}

fn key<T: std::fmt::Debug>(answer: Result<T>) -> String {
    answer.expect_err("a refusal").key().to_owned()
}

#[tokio::test]
async fn a_pool_says_what_it_has_given_out_and_that_it_has_no_gateway() {
    let stand = Stand::new().await;
    let four = stand
        .pool("192.0.2.0/29", json!({ "gateway": "192.0.2.1" }))
        .await;
    let six = stand.pool("2001:db8::/64", json!({})).await;
    for (pool, address) in [(four, "192.0.2.2"), (six, "2001:db8::5")] {
        data(&stand.reserve(pool, address, stand.a1()).await);
    }
    let listed = stand.admin("vm.address.pool.list", json!({})).await;
    let shown: Vec<Value> = data(&listed)["data"]
        .as_array()
        .expect("rows")
        .iter()
        .map(|row| json!([row["subnet"], row["given"], row["gatewayShown"]]))
        .collect();
    assert_eq!(
        shown,
        [
            json!(["192.0.2.0/29", "1 of 5", "192.0.2.1"]),
            json!(["2001:db8::/64", "1 given out", "None"]),
        ]
    );
}

#[tokio::test]
async fn unfit_values_of_a_pool_are_refused_on_their_fields() {
    let stand = Stand::new().await;
    stand.pool("192.0.2.0/25", json!({})).await;
    for (subnet, changes, path, key) in [
        ("192.0.2.200/25", json!({}), "subnet", "host_bits"),
        ("127.0.0.0/24", json!({}), "subnet", "subnet"),
        ("192.0.2.0/24", json!({}), "subnet", "overlap"),
        (
            "198.51.100.0/24",
            json!({ "gateway": "192.0.2.1" }),
            "gateway",
            "gateway",
        ),
        (
            "198.51.100.0/24",
            json!({ "keptOut": ["198.51.100.9-198.51.100.2"] }),
            "keptOut",
            "range",
        ),
        (
            "198.51.100.0/24",
            json!({ "audience": "accounts" }),
            "accounts",
            "no_accounts",
        ),
        (
            "198.51.100.0/24",
            json!({ "audience": "accounts", "accounts": [Id::generate()] }),
            "accounts",
            "account",
        ),
        (
            "198.51.100.0/24",
            json!({ "network": Id::generate() }),
            "network",
            "network",
        ),
    ] {
        let reply = stand.create(subnet, changes).await;
        assert_eq!(refused(&reply, path), format!("vm.address.error.{key}"));
    }
    let resolver = stand
        .create("198.51.100.0/24", json!({ "resolvers": ["dns"] }))
        .await;
    assert!(
        resolver.error().expect("a refusal").fields[0]
            .path
            .starts_with("resolvers")
    );
}

#[tokio::test]
async fn twenty_simultaneous_requests_get_twenty_different_addresses() {
    let stand = Arc::new(Stand::new().await);
    let pool = stand
        .pool("192.0.2.0/27", json!({ "gateway": "192.0.2.1" }))
        .await;
    let mut takes = JoinSet::new();
    for _ in 0..20 {
        let stand = Arc::clone(&stand);
        takes.spawn(async move { stand.take(pool).await.ip });
    }
    let taken: BTreeSet<IpAddr> = takes.join_all().await.into_iter().collect();
    let expected = (2..22).map(|host| ip(&format!("192.0.2.{host}"))).collect();
    assert_eq!(taken, expected);
}

#[tokio::test]
async fn addresses_are_given_in_order_around_what_is_kept_out_until_none_is_left() {
    let stand = Stand::new().await;
    let wide = stand
        .pool("192.0.2.0/28", json!({ "gateway": "192.0.2.1" }))
        .await;
    for host in 2..=10 {
        assert_eq!(
            stand.take(wide).await.ip.to_string(),
            format!("192.0.2.{host}")
        );
    }
    let holed = json!({ "keptOut": ["198.51.100.1-198.51.100.2", "198.51.100.4"] });
    let holed = stand.pool("198.51.100.0/29", holed).await;
    for host in [3, 5, 6] {
        assert_eq!(
            stand.take(holed).await.ip.to_string(),
            format!("198.51.100.{host}")
        );
    }
    let narrow = stand.pool("203.0.113.0/30", json!({})).await;
    stand.take(narrow).await;
    stand.take(narrow).await;
    for pool in [holed, narrow] {
        let refusal = stand.take_as(pool, None, stand.a1(), Id::generate()).await;
        assert_eq!(key(refusal), EXHAUSTED);
    }
}

#[tokio::test]
async fn a_released_address_rests_from_the_confirmation_and_is_given_out_after_it() {
    let stand = Stand::new().await;
    let pool = stand.pool("192.0.2.0/30", json!({})).await;
    let first = stand.take(pool).await;
    stand.bind(&first).await.expect("the address is bound");
    let clock = stand.harness.clock();
    clock.advance(chrono::Duration::hours(2));
    let confirmed = clock.now() - chrono::Duration::hours(1);
    stand.release(&first, confirmed).await;
    stand.release(&first, clock.now()).await;
    stand
        .release(&first, confirmed - chrono::Duration::minutes(30))
        .await;
    assert_eq!(key(stand.bind(&first).await), "vm.address.error.let_go");

    clock.advance(chrono::Duration::hours(23) - chrono::Duration::seconds(1));
    let wish = Some("192.0.2.1");
    let early = stand.take_as(pool, wish, stand.a1(), Id::generate()).await;
    assert_eq!(key(early), TAKEN);
    assert_eq!(stand.take(pool).await.ip, ip("192.0.2.2"));

    clock.advance(chrono::Duration::seconds(1));
    let second = stand.take(pool).await;
    assert_eq!((second.id, second.ip), (first.id, first.ip));
    stand.release(&first, clock.now()).await;
    assert_eq!(stand.state("192.0.2.1").await.as_deref(), Some("reserved"));
}

#[tokio::test]
async fn the_hourly_job_frees_what_has_rested() {
    let stand = Stand::new().await;
    let pool = stand.pool("192.0.2.0/28", json!({})).await;
    let (rested, resting) = (stand.take(pool).await, stand.take(pool).await);
    let clock = stand.harness.clock();
    stand.release(&rested, clock.now()).await;
    clock.advance(chrono::Duration::hours(24));
    stand.release(&resting, clock.now()).await;
    let scheduler = stand
        .harness
        .registry()
        .services()
        .get::<Scheduler>()
        .expect("the cron module provides the scheduler");
    let outcome = tokio::time::timeout(WAIT, async {
        while !scheduler.is_leader() {
            tokio::time::sleep(PAUSE).await;
        }
        let started = loop {
            match scheduler.run_now("vm.address.expire").await {
                Ok(started) => break started,
                Err(error) => assert_eq!(error.key(), ERROR_RUNNING),
            }
            tokio::time::sleep(PAUSE).await;
        };
        scheduler.wait(started.run).await
    })
    .await
    .expect("the job ends in time")
    .expect("the outcome is read");
    assert_eq!(outcome, Outcome::Ok);
    assert_eq!(stand.state("192.0.2.1").await.as_deref(), Some("free"));
    assert_eq!(stand.state("192.0.2.2").await.as_deref(), Some("resting"));
}

#[tokio::test]
async fn a_pool_the_account_does_not_see_or_of_a_network_it_does_not_use_is_not_found() {
    let stand = Stand::new().await;
    let accounts = stand.harness.fixtures().accounts.clone();
    let shown = json!({ "audience": "accounts", "accounts": [accounts.reseller] });
    let pool = stand.pool("192.0.2.0/28", shown).await;
    let foreign = network(&stand.harness, "inner", "admins").await;
    let hidden = stand
        .pool("198.51.100.0/28", json!({ "network": foreign }))
        .await;
    for (network, pool, account) in [
        (stand.network, pool, accounts.unrelated),
        (foreign, hidden, accounts.a1),
        (stand.network, hidden, accounts.a1),
        (stand.network, hidden, accounts.root),
        (stand.network, Id::generate(), accounts.a1),
        (stand.network, pool, Id::generate()),
    ] {
        let holder = Id::generate();
        let refusal = stand.take_in(network, pool, None, account, holder).await;
        assert_eq!(key(refusal), NOT_FOUND);
    }
    let taken = stand
        .take_as(pool, None, accounts.a1, Id::generate())
        .await
        .expect("the pool of its reseller");
    assert_eq!(taken.account, accounts.a1);

    let db = Db::from_connection(stand.harness.db().clone());
    let offers = async |network: Id, account: Id| {
        stand
            .addresses()
            .offer(&db, &network, &account)
            .await
            .expect("the offers")
    };
    for (address, account) in [("192.0.2.7", accounts.a1), ("192.0.2.8", accounts.a2)] {
        data(&stand.reserve(pool, address, account).await);
    }
    let offered = offers(stand.network, accounts.a1).await;
    assert_eq!(offered.len(), 1);
    assert_eq!(offered[0].next, Some(ip("192.0.2.2")));
    assert_eq!(offered[0].reserved, [ip("192.0.2.7")]);
    assert!(offers(stand.network, accounts.unrelated).await.is_empty());
    assert!(offers(foreign, accounts.a1).await.is_empty());
}

#[tokio::test]
async fn a_wish_is_given_only_when_the_address_is_free_or_reserved_for_the_account() {
    let stand = Stand::new().await;
    let accounts = stand.harness.fixtures().accounts.clone();
    let pool = stand
        .pool("192.0.2.0/28", json!({ "gateway": "192.0.2.1" }))
        .await;
    let six = stand.pool("2001:db8::/64", json!({})).await;
    data(&stand.reserve(pool, "192.0.2.2", accounts.a1).await);
    let holder = Id::generate();
    for (pool, address, account, refusal) in [
        (pool, "192.0.2.2", accounts.a2, Some(TAKEN)),
        (pool, "192.0.2.2", accounts.a1, None),
        (pool, "192.0.2.2", accounts.a1, Some(TAKEN)),
        (pool, "192.0.2.9", accounts.a2, None),
        (pool, "192.0.2.1", accounts.a1, Some(KEPT_OUT)),
        (pool, "192.0.2.0", accounts.a1, Some(KEPT_OUT)),
        (pool, "192.0.2.15", accounts.a1, Some(KEPT_OUT)),
        (
            pool,
            "192.0.2.16",
            accounts.a1,
            Some("vm.address.error.outside"),
        ),
        (
            six,
            "2001:db8::8000:0:0:0",
            accounts.a1,
            Some("vm.address.error.far"),
        ),
    ] {
        let answer = stand.take_as(pool, Some(address), account, holder).await;
        assert_eq!(
            answer.err().as_ref().map(KeelError::key),
            refusal,
            "{address}"
        );
    }
    assert_eq!(
        refused(
            &stand.reserve(pool, "192.0.2.9", accounts.a1).await,
            "address"
        ),
        TAKEN
    );
}

#[tokio::test]
async fn of_two_wishes_for_one_address_the_one_that_waited_is_refused() {
    let stand = Stand::new().await;
    let pool = stand.pool("192.0.2.0/28", json!({})).await;
    let tx = stand.begin().await;
    let wish = Some(ip("192.0.2.5"));
    stand
        .addresses()
        .take(
            &tx,
            &stand.network,
            &pool,
            wish,
            &stand.a1(),
            &Id::generate(),
        )
        .await
        .expect("the first wish");
    let late = stand.take_as(pool, Some("192.0.2.5"), stand.a1(), Id::generate());
    tokio::pin!(late);
    tokio::select! {
        answer = &mut late => panic!("the second wish did not wait: {answer:?}"),
        () = stand.waiting(1) => {}
    }
    end(tx, true).await;
    assert_eq!(key(late.await), TAKEN);
}

#[tokio::test]
async fn a_request_that_waited_for_an_edit_of_the_pool_sees_what_the_edit_left() {
    let stand = Stand::new().await;
    let pool = stand.pool("192.0.2.0/28", json!({})).await;
    for (changes, expected) in [
        (
            json!({ "keptOut": ["192.0.2.1-192.0.2.4"] }),
            Ok(ip("192.0.2.5")),
        ),
        (
            json!({ "audience": "admins", "keptOut": [] }),
            Err(NOT_FOUND.to_owned()),
        ),
    ] {
        let gate = stand.begin().await;
        gate.execute_unprepared("SELECT 1 FROM vm_address_pool FOR UPDATE")
            .await
            .expect("the edit is held at its pool");
        let edit = stand.edit(pool, changes);
        tokio::pin!(edit);
        tokio::select! {
            reply = &mut edit => panic!("the edit did not wait: {:?}", reply.error()),
            () = stand.waiting(1) => {}
        }
        let take = stand.take_as(pool, None, stand.a1(), Id::generate());
        tokio::pin!(take);
        tokio::select! {
            taken = &mut take => panic!("the request did not wait: {taken:?}"),
            () = stand.waiting(2) => {}
        }
        end(gate, true).await;
        let (reply, taken) = tokio::join!(edit, take);
        data(&reply);
        let taken = taken
            .map(|taken| taken.ip)
            .map_err(|error| error.key().to_owned());
        assert_eq!(taken, expected);
    }
}

#[tokio::test]
async fn a_release_with_a_block_and_a_request_for_the_same_address_do_not_lock_each_other() {
    let stand = Stand::new().await;
    let pool = stand.pool("192.0.2.0/26", json!({})).await;
    let addresses = stand.addresses();
    for _ in 0..20 {
        let held = stand.take(pool).await;
        let wish = held.ip.to_string();
        let tx = stand.begin().await;
        addresses
            .release(&tx, &held, stand.harness.clock().now())
            .await
            .expect("the address is released");
        let take = stand.take_as(pool, Some(&wish), stand.a1(), Id::generate());
        tokio::pin!(take);
        tokio::select! {
            taken = &mut take => panic!("the request did not wait: {taken:?}"),
            () = stand.waiting(1) => {}
        }
        let blocked = addresses
            .block(&tx, None, held.ip, "answers a ping")
            .await
            .expect("the address is blocked");
        assert_eq!(blocked.len(), 1);
        end(tx, true).await;
        assert_eq!(key(take.await), TAKEN);
    }
}

#[tokio::test]
async fn an_address_that_answers_is_blocked_until_an_administrator_releases_it() {
    let stand = Stand::new().await;
    let pool = stand.pool("192.0.2.0/29", json!({})).await;
    let held = stand.take(pool).await;
    assert_eq!(
        refused(&stand.block(pool, "192.0.2.1").await, "address"),
        "vm.address.error.in_use"
    );
    let release = json!({ "ids": [held.id] });
    let machine = stand.admin("vm.address.release", release.clone()).await;
    assert_eq!(conflict(&machine), "vm.address.error.in_use");

    let tx = stand.begin().await;
    let addresses = stand.addresses();
    let block = async |address: &str| {
        addresses
            .block(&tx, Some(&stand.network), ip(address), "answers a ping")
            .await
            .expect("an answer")
    };
    assert_eq!(block("192.0.2.1").await, []);
    assert_eq!(block("198.51.100.1").await, []);
    addresses
        .release(&tx, &held, stand.harness.clock().now())
        .await
        .expect("the address is released");
    let blocked = block("192.0.2.1").await;
    assert_eq!((blocked[0].id, blocked[0].reserved_for), (held.id, None));
    assert_eq!(block("192.0.2.1").await, []);
    end(tx, true).await;

    stand.harness.clock().advance(chrono::Duration::days(30));
    assert_eq!(stand.take(pool).await.ip, ip("192.0.2.2"));
    data(&stand.admin("vm.address.release", release).await);
    assert_eq!(stand.take(pool).await.ip, ip("192.0.2.1"));
}

#[tokio::test]
async fn a_reservation_is_released_to_rest_and_a_block_over_it_names_its_account() {
    let stand = Stand::new().await;
    let pool = stand.pool("192.0.2.0/28", json!({})).await;
    let event = "SELECT type || ' ' || (subject_json ->> 'accountId') AS value \
        FROM keel_outbox WHERE type LIKE 'vm.address.%' ORDER BY seq DESC LIMIT 1";
    let released = id(&stand.reserve(pool, "192.0.2.5", stand.a1()).await);
    let release = json!({ "ids": [released] });
    let reply = stand.admin("vm.address.release", release).await;
    assert_eq!(data(&reply)["released"], json!(1));
    assert_eq!(stand.state("192.0.2.5").await.as_deref(), Some("resting"));
    let told = format!("vm.address.released {}", stand.a1());
    assert_eq!(stand.value(event).await, Some(told));

    data(&stand.reserve(pool, "192.0.2.6", stand.a1()).await);
    data(&stand.block(pool, "192.0.2.6").await);
    let told = format!("vm.address.blocked {}", stand.a1());
    assert_eq!(stand.value(event).await, Some(told));
    assert_eq!(
        refused(&stand.block(pool, "192.0.2.6").await, "address"),
        "vm.address.error.blocked"
    );
}

#[tokio::test]
async fn an_edit_keeps_what_it_does_not_name_and_clears_what_it_names_empty() {
    let stand = Stand::new().await;
    let a1 = stand.a1();
    let filled = json!({
        "gateway": "192.0.2.1",
        "keptOut": ["192.0.2.2"],
        "resolvers": ["9.9.9.9"],
        "audience": "accounts",
        "accounts": [a1],
    });
    let pool = stand.pool("192.0.2.0/28", filled.clone()).await;
    let read = async || {
        let reply = stand
            .admin("vm.address.pool.get", json!({ "id": pool }))
            .await;
        data(&reply).clone()
    };
    let chosen = json!({ "audience": "accounts" });
    for (cleared, empty) in [
        (None, Value::Null),
        (Some("gateway"), Value::Null),
        (Some("gateway"), json!("")),
        (Some("keptOut"), json!([])),
        (Some("resolvers"), json!([])),
    ] {
        data(&stand.edit(pool, filled.clone()).await);
        let mut changes = chosen.clone();
        if let Some(field) = cleared {
            changes[field] = empty.clone();
        }
        data(&stand.edit(pool, changes).await);
        let row = read().await;
        for field in ["gateway", "keptOut", "resolvers", "accounts"] {
            let expected = match cleared {
                Some(name) if name == field && empty == json!("") => Value::Null,
                Some(name) if name == field => empty.clone(),
                _ => filled[field].clone(),
            };
            assert_eq!(row[field], expected, "{field} after {cleared:?}");
        }
    }
    let nobody = json!({ "audience": "accounts", "accounts": [] });
    let refusal = "vm.address.error.no_accounts";
    assert_eq!(
        refused(&stand.edit(pool, nobody).await, "accounts"),
        refusal
    );
    data(&stand.edit(pool, json!({ "audience": "everyone" })).await);
    assert_eq!(read().await["accounts"], json!([]));
    assert_eq!(
        refused(&stand.edit(pool, chosen).await, "accounts"),
        refusal
    );
}

#[tokio::test]
async fn one_subnet_in_two_networks_is_told_apart_by_the_network() {
    let stand = Stand::new().await;
    let inner = network(&stand.harness, "inner", "everyone").await;
    stand.pool("10.0.0.0/24", json!({})).await;
    stand.pool("10.0.0.0/24", json!({ "network": inner })).await;
    let reply = stand.admin("vm.address.pool.options", json!({})).await;
    let mut hints: Vec<&str> = data(&reply)["data"]
        .as_array()
        .expect("choices")
        .iter()
        .filter_map(|choice| choice["hint"].as_str())
        .collect();
    hints.sort_unstable();
    assert_eq!(hints, ["inner", "public"]);
}

#[tokio::test]
async fn the_history_outlives_the_pool_and_is_found_by_the_address_and_the_time() {
    let stand = Stand::new().await;
    let pool = stand.pool("192.0.2.0/28", json!({})).await;
    let clock = stand.harness.clock();
    for _ in 0..2 {
        let held = stand.take(pool).await;
        stand.release(&held, clock.now()).await;
        clock.advance(chrono::Duration::hours(2));
    }
    clock.advance(chrono::Duration::days(2));
    let since = clock.now() - chrono::Duration::hours(51);
    let deleted = stand
        .admin("vm.address.pool.delete", json!({ "ids": [pool] }))
        .await;
    assert_eq!(data(&deleted)["deleted"], json!(1));
    let later = json!([{ "key": "since", "op": "gte", "value": since.to_rfc3339() }]);
    for (query, expected) in [
        (json!({}), vec!["192.0.2.2", "192.0.2.1"]),
        (json!({ "search": "192.0.2.1" }), vec!["192.0.2.1"]),
        (json!({ "search": "0.2.1" }), vec![]),
        (json!({ "filters": later }), vec!["192.0.2.2"]),
    ] {
        let reply = stand.admin("vm.address.history", query.clone()).await;
        let rows = data(&reply)["data"].as_array().expect("rows");
        let found: Vec<&str> = rows.iter().filter_map(|row| row["ip"].as_str()).collect();
        assert_eq!(found, expected, "{query}");
        for row in rows {
            assert_eq!(row["subnet"], json!("192.0.2.0/28"));
            assert_eq!(row["accountId"], json!(stand.a1()));
        }
    }
}

#[tokio::test]
async fn a_column_an_account_does_not_see_neither_filters_nor_sorts_for_it() {
    let stand = Stand::new().await;
    let pool = stand.pool("192.0.2.0/28", json!({})).await;
    data(&stand.reserve(pool, "192.0.2.9", stand.a1()).await);
    for (column, value) in [
        ("reason", json!("for a mail server")),
        ("restUntil", json!("2026-01-01")),
        ("accountId", json!(stand.a1())),
    ] {
        let filter = json!({ "filters": [{ "key": column, "op": "eq", "value": value }] });
        let sort = json!({ "sort": { "key": column, "dir": "asc" } });
        let ask = async |who: Who, query: &Value| {
            stand
                .harness
                .call(who, "vm.address.list", query.clone())
                .await
        };
        data(&ask(Who::Admin, &filter).await);
        assert_eq!(
            refused(&ask(Who::A1, &filter).await, "filters[0].key"),
            "keel.error.list.not_filterable",
            "{column}"
        );
        assert_eq!(
            refused(&ask(Who::A1, &sort).await, "sort.key"),
            "keel.error.list.not_sortable",
            "{column}"
        );
    }
}

#[tokio::test]
async fn an_ipv6_address_repeats_the_place_of_the_ipv4_one_when_it_is_free() {
    let stand = Stand::new().await;
    let four = stand
        .pool("192.0.2.0/28", json!({ "gateway": "192.0.2.1" }))
        .await;
    let six = stand
        .pool("2001:db8::/64", json!({ "gateway": "fe80::1" }))
        .await;
    data(&stand.block(six, "2001:db8::8").await);
    let mut given = Vec::new();
    for wish in ["192.0.2.7", "192.0.2.8"] {
        let holder = Id::generate();
        stand
            .take_as(four, Some(wish), stand.a1(), holder)
            .await
            .expect("an IPv4 address");
        let taken = stand
            .take_as(six, None, stand.a1(), holder)
            .await
            .expect("an IPv6 address");
        given.push(taken.ip.to_string());
        let held = stand
            .addresses()
            .by_holder(&Db::from_connection(stand.harness.db().clone()), &holder)
            .await
            .expect("the addresses of a machine");
        assert_eq!(
            held.iter().map(|address| address.ip).collect::<Vec<_>>(),
            [ip(wish), taken.ip]
        );
    }
    assert_eq!(given, ["2001:db8::7", "2001:db8::1"]);
}

#[tokio::test]
async fn a_pool_with_occupied_addresses_keeps_its_gateway_and_is_not_deleted() {
    let stand = Stand::new().await;
    let gateway = json!({ "gateway": "192.0.2.1" });
    let pool = stand.pool("192.0.2.0/28", gateway).await;
    let held = stand.take(pool).await;
    let moved = json!({ "gateway": "192.0.2.14" });
    assert_eq!(
        refused(&stand.edit(pool, moved.clone()).await, "gateway"),
        "vm.address.error.gateway_used"
    );
    let other = json!({ "subnet": "192.0.2.0/27", "gateway": "192.0.2.1" });
    assert_eq!(
        refused(&stand.edit(pool, other).await, "subnet"),
        "vm.address.error.subnet_fixed"
    );
    let elsewhere = json!({ "network": Id::generate() });
    assert_eq!(
        refused(&stand.edit(pool, elsewhere).await, "network"),
        "vm.address.error.network_fixed"
    );
    let around = json!({ "gateway": "192.0.2.1", "keptOut": ["192.0.2.2"] });
    data(&stand.edit(pool, around).await);
    data(&stand.edit(pool, json!({ "keptOut": [] })).await);

    let delete = || stand.admin("vm.address.pool.delete", json!({ "ids": [pool] }));
    assert_eq!(conflict(&delete().await), "vm.address.error.pool_used");
    stand.release(&held, stand.harness.clock().now()).await;
    assert_eq!(conflict(&delete().await), "vm.address.error.pool_used");
    assert_eq!(
        refused(
            &stand.edit(pool, json!({ "gateway": "192.0.2.2" })).await,
            "gateway"
        ),
        "vm.address.error.gateway_given"
    );
    data(&stand.edit(pool, moved).await);
    let network = json!({ "ids": [stand.network] });
    assert_eq!(
        conflict(&stand.admin("vm.network.delete", network).await),
        "vm.network.error.in_use"
    );
    stand.harness.clock().advance(chrono::Duration::days(1));
    assert_eq!(data(&delete().await)["deleted"], json!(1));
}

#[tokio::test]
async fn an_account_sees_its_own_addresses_and_a_reseller_those_of_its_customers() {
    let stand = Stand::new().await;
    let accounts = stand.harness.fixtures().accounts.clone();
    let pool = stand.pool("192.0.2.0/28", json!({})).await;
    for (address, account) in [
        ("192.0.2.10", accounts.a1),
        ("192.0.2.9", accounts.a2),
        ("192.0.2.3", accounts.unrelated),
    ] {
        data(&stand.reserve(pool, address, account).await);
    }
    data(&stand.block(pool, "192.0.2.4").await);
    for (who, expected) in [
        (Who::A1, vec!["192.0.2.10"]),
        (Who::Reseller, vec!["192.0.2.9", "192.0.2.10"]),
        (
            Who::Admin,
            vec!["192.0.2.3", "192.0.2.4", "192.0.2.9", "192.0.2.10"],
        ),
    ] {
        let rows = stand.listed(who).await;
        let addresses: Vec<&str> = rows.iter().filter_map(|row| row["ip"].as_str()).collect();
        assert_eq!(addresses, expected);
        let told = rows.iter().any(|row| row.get("reason").is_some());
        assert_eq!(told, who == Who::Admin, "{rows:?}");
    }
    let scoped = json!({ "scope": { "pool_id": pool } });
    let foreign = stand.harness.call(Who::A1, "vm.address.list", scoped).await;
    assert_eq!(data(&foreign)["total"], json!(1));
    assert_eq!(data(&foreign).get("heading"), None);
    for function in ["vm.address.history", "vm.address.pool.list"] {
        let reply = stand.harness.call(Who::Reseller, function, json!({})).await;
        assert_eq!(reply.error().expect("a refusal").code, ErrorCode::Forbidden);
    }
}

#[tokio::test]
async fn a_deleted_account_leaves_its_reservations_resting_and_its_history() {
    let stand = Stand::new().await;
    let a1 = stand.a1();
    let pool = stand.pool("192.0.2.0/28", json!({})).await;
    let former = stand.take(pool).await;
    stand.release(&former, stand.harness.clock().now()).await;
    let (made, bound) = (stand.take(pool).await, stand.take(pool).await);
    stand.bind(&bound).await.expect("the address is bound");
    data(&stand.reserve(pool, "192.0.2.9", a1).await);

    let queued = stand
        .harness
        .call(Who::Reseller, "keel.account.delete", json!({ "id": a1 }))
        .await;
    let task: Id = data(&queued)["task"]["id"]
        .as_str()
        .and_then(|id| id.parse().ok())
        .expect("the id of a task");
    let drain = stand
        .harness
        .registry()
        .services()
        .get::<Drain>()
        .expect("the tasks module provides the drain");
    let state = tokio::time::timeout(WAIT, drain.wait(task))
        .await
        .expect("the deletion ends in time")
        .expect("the state is read");
    assert_eq!(state, TaskState::Done);

    for (address, state) in [
        ("192.0.2.9", "resting"),
        (&made.ip.to_string(), "reserved"),
        (&bound.ip.to_string(), "bound"),
    ] {
        assert_eq!(stand.state(address).await.as_deref(), Some(state));
    }
    let scope = json!({ "scope": { "address_id": former.id } });
    let history = stand.admin("vm.address.history", scope).await;
    let lease = &data(&history)["data"][0];
    assert_eq!(lease["accountId"], json!(a1));
    assert!(lease["until"].is_string(), "{lease:?}");
    let refusal = stand.take_as(pool, None, a1, Id::generate()).await;
    assert_eq!(key(refusal), NOT_FOUND);
}
