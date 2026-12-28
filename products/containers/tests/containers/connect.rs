use std::net::{IpAddr, Ipv4Addr};

use keel::prelude::*;
use keel::sdk::sea_orm::TransactionTrait;
use keel::sdk::{NodeHeld, NodeHold};
use keel::types::ErrorCode;
use keel_link::message::{Apply, Hidden};
use keel_link::pki::NodeKey;
use keel_system::cluster::{
    APPROVE as NODE_APPROVE, ERROR_FINGERPRINT, INVITE as NODE_INVITE, REVOKE, TTL, Verdict, apply,
};
use keel_testkit::{FakeNodes, Harness, Who, tokio};

use crate::create::{VOLUME, nowhere};
use crate::support::{
    Agent, Answer, eventually, first_polled, listing, nodes_audited, own, polled, refused, rows,
};
use crate::{composed, data, run};

const CREATE: &str = "containers.server.create";
const INVITE: &str = "containers.server.invite";
const APPROVE: &str = "containers.server.approve";
const REJECT: &str = "containers.server.reject";
const LIST: &str = "containers.list";
const OTHERS: &str = "SELECT concat_ws('|', name, state) FROM containers_server WHERE node IS NOT NULL ORDER BY name";

struct Site {
    _here: Agent,
    there: Agent,
    nodes: FakeNodes,
    harness: Harness,
}

impl Site {
    async fn start() -> Self {
        let (here, there, nodes) = (Agent::start(), Agent::start(), FakeNodes::new());
        let shop = listing(vec![own("shop", '5', true, 1)], Vec::new());
        there.answers(LIST, Answer::Gives(shop));
        let address = json!({ "address": "panel.example.com:1501", "listen": "127.0.0.1:0" });
        let builder = composed()
            .module(&keel_system::auth::MODULE)
            .module(&keel_system::notify::MODULE)
            .module(&keel_system::cluster::MODULE)
            .section("cluster", address)
            .nodes(&nodes);
        let harness = here.boot_of(builder).await;
        first_polled(&harness, "0").await;
        Self {
            _here: here,
            there,
            nodes,
            harness,
        }
    }

    async fn asks(&self, function: &str, params: Value) -> Value {
        data(&self.harness, function, params).await
    }

    async fn others(&self) -> Vec<String> {
        rows(&self.harness, OTHERS).await
    }

    async fn becomes(&self, expected: &str) {
        eventually(expected, async || self.others().await == [expected]).await;
    }

    async fn calls_with(&self, key: &Value) -> String {
        let now = self.harness.clock().now();
        let public_key = NodeKey::generate().expect("a key").public_key().clone();
        let fingerprint = public_key.fingerprint().to_string();
        let asked = Apply {
            key: Hidden::new(key.as_str().expect("a one-time key")),
            public_key,
            name: "build".to_owned(),
            os: "Debian 13".to_owned(),
            version: "0.8.0".to_owned(),
            arch: "x86_64".to_owned(),
            boot: "b1".to_owned(),
            time: now.timestamp_millis(),
            keep: None,
        };
        let from = IpAddr::V4(Ipv4Addr::new(192, 0, 2, 14));
        let tx = Db::from_transaction(self.harness.db().begin().await.expect("a transaction"));
        let applied = apply(&tx, &self.harness.instance(), &asked, from, now).await;
        let verdict = applied.expect("an answer").verdict;
        assert!(matches!(verdict, Verdict::Waiting), "{verdict:?}");
        let transaction = tx.into_transaction().expect("nobody else holds it");
        let committed = transaction.expect("a transaction").commit().await;
        committed.expect("the commit");
        fingerprint
    }

    fn plug(&self, invited: &Value) {
        self.nodes.plug(id(&invited["node"]), self.there.path());
    }

    async fn holds(&self, node: Id) -> Vec<NodeHeld> {
        let mut held = Vec::new();
        for hold in self.harness.registry().contributions().of::<NodeHold>() {
            let db = Db::from_connection(self.harness.db().clone());
            held.extend(hold.held(db, node).await.expect("what is held"));
        }
        held.sort_by(|one, other| one.key.cmp(&other.key));
        held
    }
}

fn id(value: &Value) -> Id {
    value.as_str().expect("an id").parse().expect("an id")
}

fn draft_on(server: &Value) -> String {
    let server = server["id"].as_str().expect("an id");
    format!(
        "INSERT INTO containers_stack (id, server_id, name, file, state, created_at, updated_at) VALUES ('s1', '{server}', 'site', 'services: {{}}', 'draft', now(), now())"
    )
}

#[tokio::test]
async fn an_invitation_records_the_server_and_its_key_is_in_the_answer_alone() {
    let site = Site::start().await;
    let harness = &site.harness;
    let asked = json!({ "name": "build-01" });
    let reply = harness.call(Who::Reseller, CREATE, asked.clone()).await;
    let code = reply.error().map(|error| error.code);
    assert_eq!(code, Some(ErrorCode::Forbidden));
    let invited = site.asks(CREATE, asked.clone()).await;
    assert_eq!(site.others().await, ["build-01|new"]);
    let command = invited["command"].as_str().expect("a command");
    assert!(command.contains("--product containers "), "{command}");
    let again = site.asks(INVITE, json!({ "id": invited["id"] })).await;
    assert_eq!(again["node"], invited["node"]);
    assert_ne!(again["key"], invited["key"]);
    let keys = [&invited["key"], &again["key"]].map(|key| key.as_str().expect("a key"));
    nowhere(harness, &keys).await;
    let node = invited["node"].as_str().expect("a node");
    assert_eq!(nodes_audited(harness, INVITE).await, [node]);

    let taken = refused(harness, CREATE, asked).await;
    assert_eq!(taken, "cluster.node.error.name");
    let own_name = refused(harness, CREATE, json!({ "name": "local" })).await;
    assert_eq!(own_name, "containers.server.error.name");
    let left = "SELECT name FROM cluster_node WHERE kind = 'remote'";
    assert_eq!(rows(harness, left).await, ["build-01"]);
    site.harness.finish().await;
}

#[tokio::test]
async fn a_server_is_read_only_from_its_approval_until_its_node_is_doubted_or_revoked() {
    let site = Site::start().await;
    let harness = &site.harness;
    let invited = site.asks(CREATE, json!({ "name": "build-01" })).await;
    site.plug(&invited);
    let seen = site.calls_with(&invited["key"]).await;
    polled(harness).await;
    assert_eq!(site.others().await, ["build-01|pending"]);
    let mut asked = json!({ "id": invited["id"], "fingerprint": "0".repeat(64) });
    assert_eq!(
        refused(harness, APPROVE, asked.clone()).await,
        ERROR_FINGERPRINT
    );
    assert!(site.there.asked(LIST).is_empty());
    asked["fingerprint"] = json!(seen);
    site.asks(APPROVE, asked).await;
    site.becomes("build-01|connected").await;

    let read = site.there.asked(LIST).len();
    let doubted =
        "UPDATE cluster_node SET doubt = 'copied', doubt_at = now() WHERE kind = 'remote'";
    run(harness.db(), doubted).await;
    polled(harness).await;
    assert_eq!(site.others().await, ["build-01|copied"]);
    assert_eq!(site.there.asked(LIST).len(), read);
    let volume = json!({ "name": "fresh", "server": invited["id"] });
    let key = refused(harness, VOLUME, volume).await;
    assert_eq!(key, "containers.server.error.not_connected");
    let revoked = json!({ "id": invited["node"], "name": "build-01" });
    site.asks(REVOKE, revoked).await;
    site.becomes("build-01|revoked").await;
    site.harness.finish().await;
}

#[tokio::test]
async fn a_rejected_server_leaves_the_list_unless_something_is_kept_for_it() {
    let site = Site::start().await;
    let invited = site.asks(CREATE, json!({ "name": "build-01" })).await;
    site.calls_with(&invited["key"]).await;
    let pick = json!({ "id": invited["id"] });
    assert_eq!(site.asks(REJECT, pick).await["removed"], json!(true));
    assert!(site.others().await.is_empty());

    let invited = site.asks(CREATE, json!({ "name": "build-02" })).await;
    site.calls_with(&invited["key"]).await;
    run(site.harness.db(), &draft_on(&invited)).await;
    let pick = json!({ "id": invited["id"] });
    assert_eq!(site.asks(REJECT, pick).await["removed"], json!(false));
    polled(&site.harness).await;
    assert_eq!(site.others().await, ["build-02|new"]);
    site.harness.finish().await;
}

#[tokio::test]
async fn a_server_whose_invitation_ran_out_leaves_the_list_and_is_invited_under_its_name_again() {
    let site = Site::start().await;
    let invited = site.asks(CREATE, json!({ "name": "build-01" })).await;
    site.calls_with(&invited["key"]).await;
    site.harness.clock().advance(TTL);
    let pick = json!({ "id": invited["id"] });
    assert_eq!(site.asks(REJECT, pick).await["removed"], json!(true));
    assert!(site.others().await.is_empty());

    let again = site.asks(CREATE, json!({ "name": "build-01" })).await;
    assert_eq!(again["node"], invited["node"]);
    assert_eq!(site.others().await, ["build-01|new"]);
    site.calls_with(&again["key"]).await;
    site.harness.finish().await;
}

#[tokio::test]
async fn an_invitation_for_another_product_is_not_taken_over_by_its_name() {
    let site = Site::start().await;
    let node = site.asks(NODE_INVITE, json!({ "name": "yard" })).await;
    let other = "UPDATE cluster_admission SET products = '{dns}'";
    run(site.harness.db(), other).await;
    let taken = refused(&site.harness, CREATE, json!({ "name": "yard" })).await;
    assert_eq!(taken, "cluster.node.error.name");
    assert!(site.others().await.is_empty());
    site.calls_with(&node["key"]).await;
    site.harness.finish().await;
}

#[tokio::test]
async fn a_node_of_another_product_is_chosen_without_a_new_key() {
    let site = Site::start().await;
    let harness = &site.harness;
    let node = site.asks(NODE_INVITE, json!({ "name": "yard" })).await;
    let chosen = json!({ "node": node["id"] });
    let pending = refused(harness, CREATE, chosen.clone()).await;
    assert_eq!(pending, "cluster.node.error.pending");
    let stranger = json!({ "node": Id::generate() });
    let unknown = refused(harness, CREATE, stranger).await;
    assert_eq!(unknown, "cluster.node.error.unknown");
    let seen = site.calls_with(&node["key"]).await;
    let approved = json!({ "id": node["id"], "fingerprint": seen });
    site.asks(NODE_APPROVE, approved).await;

    site.nodes.plug(id(&node["id"]), site.there.path());
    let created = site.asks(CREATE, chosen.clone()).await;
    assert_eq!(created["key"], Value::Null);
    assert_eq!(created["command"], json!("keel containers setup"));
    site.becomes("yard|connected").await;
    let twice = refused(harness, CREATE, chosen).await;
    assert_eq!(twice, "containers.server.error.listed");
    site.harness.finish().await;
}

#[tokio::test]
async fn a_node_is_told_to_be_held_while_its_server_has_a_stack_or_an_open_operation() {
    let site = Site::start().await;
    let invited = site.asks(CREATE, json!({ "name": "build-01" })).await;
    let held = |key: &str, blocks: bool| NodeHeld {
        key: format!("containers.server.held.{key}"),
        count: 1,
        blocks,
    };
    let node = id(&invited["node"]);
    assert_eq!(site.holds(node).await, [held("server", false)]);
    run(site.harness.db(), &draft_on(&invited)).await;
    let server = invited["id"].as_str().expect("an id");
    let sent = format!(
        "INSERT INTO containers_operation (id, server_id, function, name, op, args, state, created_at, updated_at) VALUES ('o1', '{server}', 'containers.volume.create', 'fresh', 'containers.volume.create', '{{}}', 'sent', now(), now())"
    );
    run(site.harness.db(), &sent).await;
    let all = [
        held("operations", true),
        held("server", false),
        held("stacks", true),
    ];
    assert_eq!(site.holds(node).await, all);
    assert!(site.holds(Id::generate()).await.is_empty());
    site.harness.finish().await;
}
