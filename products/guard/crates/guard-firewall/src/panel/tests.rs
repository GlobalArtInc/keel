use std::sync::{Mutex, mpsc};
use std::thread;

use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::system::{Arrival, Client};
use keel::types::Scope;
use keel_host::api::{HostExecutor, Origin};
use keel_system::cluster::api::{ClusterNode, ClusterNodes, NodeKind, NodeMode, NodeState};
use keel_system::notify::api::{ProblemSource, Raise};
use keel_testkit::tokio::sync::watch;
use keel_testkit::{
    Answer, Builder, CallOptions, ErrorCode, Harness, PRINCIPAL_HEADER, TestHttp, Who, tokio,
};

use crate::ops::{CHANGE, LOOK};
use crate::world::World;

const ADMIN: &str = "198.51.100.10:50000";
const NEW_ADMIN: &str = "198.51.100.10:50001";
const LIST: &str = "guard.port.list";
const OPEN: &str = "guard.port.open";
const EDIT: &str = "guard.port.edit";
const CLOSE: &str = "guard.port.close";
const GET: &str = "guard.firewall.get";
const ON: &str = "guard.firewall.on";
const OFF: &str = "guard.firewall.off";
const PREVIEW: &str = "guard.firewall.off_preview";
const KEEP: &str = "guard.firewall.keep";
const REVERT: &str = "guard.firewall.revert";

type Job = Box<dyn FnOnce(&World) + Send>;

struct Server {
    jobs: mpsc::Sender<Job>,
    policy: Mutex<Value>,
    asked: Mutex<Vec<(String, Value)>>,
    meanwhile: Mutex<Option<Job>>,
}

impl Server {
    fn start() -> Self {
        let (jobs, asked) = mpsc::channel::<Job>();
        thread::spawn(move || {
            let world = World::new();
            for job in asked {
                job(&world);
            }
        });
        Self {
            jobs,
            policy: Mutex::new(json!({ "firewall": "manage" })),
            asked: Mutex::default(),
            meanwhile: Mutex::default(),
        }
    }

    fn with<T: Send + 'static>(&self, job: impl FnOnce(&World) -> T + Send + 'static) -> T {
        let (done, told) = mpsc::channel();
        let job = move |world: &World| done.send(job(world)).unwrap();
        self.jobs.send(Box::new(job)).unwrap();
        told.recv().unwrap()
    }
}

#[async_trait]
impl HostExecutor for Server {
    async fn execute(&self, _: &Origin, op: &str, args: Value) -> Result<Value> {
        if op != LOOK {
            let asked = (op.to_owned(), args.clone());
            self.asked.lock().unwrap().push(asked);
        }
        let meanwhile = self.meanwhile.lock().unwrap().take_if(|_| op == CHANGE);
        let (policy, op) = (self.policy.lock().unwrap().clone(), op.to_owned());
        self.with(move |world| {
            if let Some(job) = meanwhile {
                job(world);
            }
            world.ask(&policy, &op, args)
        })
        .map_err(|error| KeelError::internal(error.key()).param("detail", error.detail()))
    }
}

static HOST: ModuleDef = ModuleDef {
    id: "host",
    version: "0.0.1",
    sdk: VERSION,
    requires: &[],
    migrations: None,
    init: |r| {
        let server = Arc::new(Server::start());
        r.provide::<dyn HostExecutor>(Arc::clone(&server) as Arc<dyn HostExecutor>)
            .provide::<Server>(server);
        Ok(())
    },
};

#[derive(Default)]
struct Nodes(Mutex<Option<Vec<ClusterNode>>>);

#[async_trait]
impl ClusterNodes for Nodes {
    async fn list(&self, _: &Db) -> Result<Vec<ClusterNode>> {
        let told = self.0.lock().unwrap().clone();
        told.ok_or_else(|| KeelError::internal("cluster.error.stored"))
    }

    async fn node(&self, _: &Db, _: &Id) -> Result<Option<ClusterNode>> {
        Ok(None)
    }

    async fn usable(&self, _: &Db, _: &Id) -> Result<ClusterNode> {
        Err(KeelError::not_found("cluster.node.error.unknown"))
    }

    async fn local(&self, _: &Db, _: &str) -> Result<Id> {
        Err(KeelError::not_found("cluster.node.error.unknown"))
    }

    async fn restored_at(&self, _: &Db) -> Result<Option<DateTime<Utc>>> {
        Ok(None)
    }

    fn changes(&self) -> watch::Receiver<u64> {
        watch::channel(0).1
    }
}

static CLUSTER: ModuleDef = ModuleDef {
    id: "cluster",
    version: "0.0.1",
    sdk: VERSION,
    requires: &[],
    migrations: None,
    init: |r| {
        let nodes = Arc::new(Nodes::default());
        r.provide::<dyn ClusterNodes>(Arc::clone(&nodes) as Arc<dyn ClusterNodes>)
            .provide::<Nodes>(nodes);
        Ok(())
    },
};

fn node(name: &str, kind: NodeKind, state: NodeState) -> ClusterNode {
    ClusterNode {
        id: Id::generate(),
        name: name.to_owned(),
        kind,
        state,
        mode: NodeMode::Active,
        doubt: None,
        removed: false,
        link: None,
    }
}

struct Bench {
    harness: Harness,
    server: Arc<Server>,
}

impl Bench {
    async fn boot() -> Self {
        Self::of(Self::alone().module(&CLUSTER)).await
    }

    fn alone() -> Builder {
        Harness::new()
            .module(&HOST)
            .module(&keel_system::cron::MODULE)
            .module(&keel_system::notify::MODULE)
            .module(&crate::MODULE)
    }

    async fn of(composed: Builder) -> Self {
        let harness = composed.boot().await;
        let server = harness.registry().services().get::<Server>().unwrap();
        Self { harness, server }
    }

    fn tell(&self, nodes: Option<Vec<ClusterNode>>) {
        let told = self.harness.registry().services().get::<Nodes>().unwrap();
        *told.0.lock().unwrap() = nodes;
    }

    async fn narrow_nodes(&self) {
        let edit = json!({
            "id": "nodes",
            "revision": self.row("nodes").await["revision"],
            "openTo": "addresses",
            "addresses": ["203.0.113.7", "203.0.113.128/25"],
        });
        let tried = self.call(EDIT, edit).await.unwrap();
        self.server.with(|world| world.enter(1500));
        let one = json!({ "id": tried["id"] });
        self.from(NEW_ADMIN, KEEP, one).await.unwrap();
    }

    async fn problems(&self) -> Result<Vec<Raise>> {
        let contributions = self.harness.registry().contributions();
        let mut sources = contributions.of::<ProblemSource>();
        let source = sources.find(|source| source.id() == "guard.problem");
        let db = Db::from_connection(self.harness.db().clone());
        source.unwrap().poll(db).await
    }

    async fn from(
        &self,
        peer: &str,
        function: &str,
        params: Value,
    ) -> Result<Value, (String, Value)> {
        let client = Client {
            arrival: Some(Arrival {
                peer: peer.parse().unwrap(),
                forwarded: None,
            }),
            ..Client::default()
        };
        let options = CallOptions {
            client: Some(client),
            ..CallOptions::default()
        };
        let admin = self.harness.principal(Who::Admin);
        let reply = self.harness.call_with(admin, function, params, options);
        let reply = reply.await;
        match reply.error() {
            None => Ok(reply.data().unwrap().clone()),
            Some(error) => {
                let field = error.fields.first().and_then(|field| field.key.as_ref());
                let key = field.unwrap_or(&error.key).clone();
                Err((key, json!(error.params)))
            }
        }
    }

    async fn call(&self, function: &str, params: Value) -> Result<Value, (String, Value)> {
        self.from(ADMIN, function, params).await
    }

    async fn refused(&self, function: &str, params: Value) -> String {
        self.call(function, params).await.unwrap_err().0
    }

    async fn rows(&self) -> Vec<Value> {
        let page = self.call(LIST, json!({})).await.unwrap();
        page["data"].as_array().unwrap().clone()
    }

    async fn row(&self, id: &str) -> Value {
        let mut rows = self.rows().await.into_iter();
        rows.find(|row| row["id"] == id).unwrap()
    }
}

fn rewrite(world: &World, id: &str, edit: impl FnOnce(&mut Vec<Value>)) {
    let manage = json!({ "firewall": "manage" });
    let seen = world.ask(&manage, LOOK, json!({})).unwrap();
    let mut rules = seen["rules"].clone();
    edit(rules.as_array_mut().unwrap());
    let change = json!({ "id": id, "over": seen["current"], "rules": rules });
    world.ask(&manage, CHANGE, change).unwrap();
}

fn answers(answers: &[(&str, &str)]) -> Value {
    let answers = answers.iter();
    answers
        .map(|(id, open_to)| json!({ "id": id, "openTo": open_to }))
        .collect()
}

async fn post(http: &TestHttp, function: &str, params: &Value) -> Answer {
    let headers = [
        (PRINCIPAL_HEADER, Who::Admin.login()),
        ("content-type", "application/json"),
        ("x-forwarded-for", "203.0.113.9, 198.51.100.10"),
    ];
    let path = format!("/api/v1/call/{function}");
    http.request("POST", &path, &headers, Some(&params.to_string()))
        .await
}

#[tokio::test]
async fn a_change_is_kept_only_over_a_connection_the_kernel_itself_saw() {
    let bench = Bench::boot().await;
    bench
        .server
        .with(|world| world.hear("0.0.0.0:443", "nginx", false));
    let behind = bench.harness.http_behind(&["127.0.0.0/8"]).await;
    let direct = bench.harness.http().await;
    let everything = ["ssh", "panel", "nodes", "web"].map(|id| (id, "everyone"));
    let tried = post(&behind, ON, &json!({ "ports": answers(&everything) })).await;
    let tried = tried.json()["data"].clone();
    assert_eq!(
        (&tried["state"], &tried["left"]),
        (&json!("trial"), &json!(120))
    );
    let one = json!({ "id": tried["id"] });
    let key = |answer: Answer| answer.json()["error"]["key"].clone();
    let early = key(post(&behind, KEEP, &one).await);
    assert_eq!(early, "guard.refused.not_entered");

    bench.server.with(|world| world.enter(443));
    let forged = key(post(&direct, KEEP, &one).await);
    assert_eq!(forged, "guard.refused.no_entry", "nobody trusts this proxy");
    let mut named = one.clone();
    named["arrival"] = json!({ "peer": NEW_ADMIN });
    for http in [&direct, &behind] {
        let answer = post(http, KEEP, &named).await;
        assert_eq!(answer.status, 422, "{}", answer.body);
    }
    let asked = bench.server.asked.lock().unwrap().len();
    let elsewhere = bench.harness.call(Who::Admin, KEEP, one.clone()).await;
    assert_eq!(elsewhere.error().unwrap().key, "guard.refused.no_entry");
    assert_eq!(elsewhere.error().unwrap().code, ErrorCode::Conflict);
    assert_eq!(bench.server.asked.lock().unwrap().len(), asked);

    let kept = post(&behind, KEEP, &one).await;
    assert_eq!(kept.json()["data"], json!({ "isLoaded": true }));
    let shown = post(&behind, GET, &json!({})).await.json();
    assert_eq!(shown["data"]["state"], "on");
    let entry = json!({
        "way": "proxied",
        "address": "198.51.100.10",
        "port": 443,
        "network": "198.51.100.10",
    });
    assert_eq!(shown["data"]["entry"], entry);
    for http in [direct, behind] {
        http.stop().await.unwrap();
    }
    bench.harness.finish().await;
}

#[tokio::test]
async fn only_an_administrator_of_the_platform_with_the_right_reaches_the_agent() {
    let bench = Bench::boot().await;
    let one = json!({ "id": "a" });
    let row = json!({ "id": "ssh", "revision": "0".repeat(64), "openTo": "everyone" });
    let closing = json!({ "id": "ssh", "revision": "0".repeat(64) });
    let opening = json!({ "service": "mail", "openTo": "everyone" });
    let reads = [(GET, json!({})), (LIST, json!({})), (PREVIEW, json!({}))];
    let writes = [
        (ON, json!({ "ports": [] })),
        (OFF, json!({})),
        (KEEP, one.clone()),
        (REVERT, one),
        (OPEN, opening),
        (EDIT, row),
        (CLOSE, closing),
    ];
    let admin = bench.harness.principal(Who::Admin);
    let with = |scope: Scope| Principal {
        scope,
        ..admin.clone()
    };
    let customer = bench.harness.principal(Who::A1).clone();
    let reseller = bench.harness.principal(Who::Reseller).clone();
    let elsewhere = with(Scope::Functions(vec!["guard.port.list".into()]));
    let reader = with(Scope::ReadOnly);
    for (function, params) in reads.iter().chain(&writes) {
        for principal in [&customer, &reseller, &elsewhere, &reader] {
            let is_read = !writes.iter().any(|(write, _)| write == function);
            let reply = bench
                .harness
                .call_as_principal(principal, function, params.clone())
                .await;
            if is_read && principal == &reader || *function == LIST && principal == &elsewhere {
                let refused = reply.error().map(|error| error.code);
                assert_ne!(refused, Some(ErrorCode::Forbidden), "{function}");
                continue;
            }
            let error = reply.error().unwrap();
            assert_eq!(error.code, ErrorCode::Forbidden, "{function}: {error:?}");
        }
    }
    assert!(bench.server.asked.lock().unwrap().is_empty());
    bench.harness.finish().await;
}

#[tokio::test]
async fn every_loss_is_named_and_only_a_consent_to_each_starts_the_trial() {
    let bench = Bench::boot().await;
    let ports = answers(&[
        ("ssh", "server"),
        ("panel", "server"),
        ("nodes", "everyone"),
    ]);
    let on = |accept: Value| json!({ "ports": ports, "accept": accept });
    for accept in [json!([]), json!(["nodes"])] {
        let (key, params) = bench.call(ON, on(accept)).await.unwrap_err();
        assert_eq!(key, "guard.refused.locks_out");
        let losses = json!([
            { "who": "panel", "address": "198.51.100.10" },
            { "who": "ssh", "address": null },
            { "who": "ssh", "address": "198.51.100.20" },
        ]);
        assert_eq!(params, json!({ "losses": losses }));
    }
    assert_eq!(bench.call(GET, json!({})).await.unwrap()["state"], "off");
    let tried = bench.call(ON, on(json!(["panel", "ssh"]))).await.unwrap();
    assert_eq!(tried["state"], "trial");
    bench.harness.finish().await;
}

#[tokio::test]
async fn the_change_of_another_administrator_is_not_written_over() {
    let bench = Bench::boot().await;
    bench.server.with(World::turn_on);
    let mine = bench.row("ssh").await;
    let edit = |row: &Value, note: &str| json!({ "id": row["id"], "revision": row["revision"], "openTo": "everyone", "note": note });
    let theirs = bench.call(EDIT, edit(&mine, "office")).await.unwrap();
    assert_eq!(theirs["state"], "applied");
    let late = bench.refused(EDIT, edit(&mine, "mine")).await;
    assert_eq!(late, "guard.refused.changed");
    let closing = json!({ "id": "ssh", "revision": mine["revision"], "accept": ["ssh"] });
    assert_eq!(bench.refused(CLOSE, closing).await, "guard.refused.changed");

    let opening = json!({ "protocol": "tcp", "ports": "8081", "openTo": "everyone" });
    bench.call(OPEN, opening.clone()).await.unwrap();
    assert_eq!(bench.refused(OPEN, opening).await, "guard.error.opened");
    assert_eq!(bench.row("ssh").await["note"], "office");

    *bench.server.meanwhile.lock().unwrap() = Some(Box::new(|world: &World| {
        let manage = json!({ "firewall": "manage" });
        let seen = world.ask(&manage, LOOK, json!({})).unwrap();
        let mut rules = seen["rules"].clone();
        rules[0]["note"] = json!("in between");
        let change = json!({ "id": "between", "over": seen["current"], "rules": rules });
        world.ask(&manage, CHANGE, change).unwrap();
    }));
    let opening = json!({ "service": "mail", "openTo": "everyone" });
    let crossed = bench.refused(OPEN, opening).await;
    assert_eq!(crossed, "guard.refused.changed");
    let rows = bench.rows().await;
    assert!(rows.iter().any(|row| row["note"] == "in between"));
    assert!(rows.iter().all(|row| row["id"] != "mail"));
    bench.harness.finish().await;
}

#[tokio::test]
async fn the_screen_sees_what_listens_the_trial_and_the_way_back() {
    let bench = Bench::boot().await;
    bench.server.with(|world| {
        world.hear("0.0.0.0:5432", "postgres", false);
        world.hear("127.0.0.1:3306", "mariadbd", false);
        world.hear("0.0.0.0:8081", "docker-proxy", true);
    });
    let brief = |rows: Vec<Value>| -> Vec<Value> {
        let brief = |row: &Value| json!([row["id"], row["openTo"], row["mark"], row["isOffered"]]);
        rows.iter().map(brief).collect()
    };
    let expected = [
        json!(["ssh", "everyone", null, true]),
        json!(["panel", "everyone", null, true]),
        json!(["nodes", "everyone", "nodes", true]),
        json!(["tcp-3306", "server", "loopback", false]),
        json!(["tcp-5432", "everyone", "database", true]),
        json!(["container-tcp-8081", "container", "container", false]),
    ];
    assert_eq!(brief(bench.rows().await), expected);

    let mut ports = answers(&[("ssh", "everyone"), ("panel", "everyone")]);
    let office = json!(["203.0.113.7"]);
    let narrowed = json!({ "id": "nodes", "openTo": "addresses", "addresses": office });
    ports.as_array_mut().unwrap().push(narrowed);
    let unanswered = bench.call(ON, json!({ "ports": ports })).await;
    let names = json!({ "names": "PostgreSQL" });
    let expected = ("guard.error.unanswered".to_owned(), names);
    assert_eq!(unanswered.unwrap_err(), expected);
    let addresses = json!(["198.51.100.7", "2001:db8:40::1/64", "198.51.100.7/32"]);
    let base = json!({ "id": "tcp-5432", "openTo": "addresses", "addresses": addresses });
    ports.as_array_mut().unwrap().push(base);
    let tried = bench.call(ON, json!({ "ports": ports })).await.unwrap();

    let shown = bench.call(GET, json!({})).await.unwrap();
    assert_eq!(
        (&shown["state"], &shown["rules"]),
        (&json!("trial"), &json!(4))
    );
    let changes = shown["trial"]["changes"].as_array().unwrap().iter();
    let changes: Vec<Value> = changes
        .map(|one| {
            json!([
                one["id"],
                one["before"]["openTo"],
                one["after"]["addresses"]
            ])
        })
        .collect();
    let kept = json!(["198.51.100.7", "2001:db8:40::/64"]);
    let expected = [
        json!(["nodes", "everyone", office]),
        json!(["tcp-5432", "everyone", kept]),
    ];
    assert_eq!(changes, expected);
    let opening = json!({ "service": "mail", "openTo": "everyone" });
    let (key, params) = bench.call(OPEN, opening.clone()).await.unwrap_err();
    assert_eq!(key, "guard.refused.pending");
    assert_eq!(params, json!({ "id": tried["id"], "left": 120 }));

    bench.server.with(World::flush);
    let shown = bench.call(GET, json!({})).await.unwrap();
    assert_eq!(shown["state"], "off");
    let back = json!({ "id": tried["id"], "why": "expired", "canRepeat": true });
    assert_eq!(shown["rolledBack"], back);
    assert_eq!(bench.refused(OPEN, opening).await, "guard.error.off");
    let other = bench.refused(ON, json!({ "again": "other" })).await;
    assert_eq!(other, "guard.refused.changed");
    let again = bench
        .call(ON, json!({ "again": tried["id"] }))
        .await
        .unwrap();
    bench.server.with(|world| world.enter(1500));
    let one = json!({ "id": again["id"] });
    bench.from(NEW_ADMIN, KEEP, one).await.unwrap();
    let preview = bench.call(PREVIEW, json!({})).await.unwrap();
    let opened = json!(["Connected servers", "PostgreSQL"]);
    assert_eq!(preview["items"], opened);

    *bench.server.policy.lock().unwrap() = json!({ "firewall": "watch" });
    let shown = bench.call(GET, json!({})).await.unwrap();
    assert_eq!(shown["isManageable"], false);
    assert_eq!(shown["obstacle"]["key"], "guard.refused.watch_only");
    bench.call(OFF, json!({})).await.unwrap();
    assert_eq!(bench.call(GET, json!({})).await.unwrap()["isOn"], false);
    bench.harness.finish().await;
}

#[tokio::test]
async fn no_rule_is_put_over_another_and_a_row_tells_what_every_rule_opens() {
    let bench = Bench::boot().await;
    bench.server.with(|world| {
        world.hear("0.0.0.0:80", "nginx", false);
        world.hear("0.0.0.0:443", "docker-proxy", true);
    });
    let ids =
        |rows: Vec<Value>| -> Vec<Value> { rows.iter().map(|row| row["id"].clone()).collect() };
    let off = ["ssh", "panel", "nodes", "tcp-80", "container-tcp-443"];
    assert_eq!(ids(bench.rows().await), off, "a site beside a container");
    let usual = [
        ("ssh", "everyone"),
        ("panel", "everyone"),
        ("nodes", "everyone"),
        ("tcp-80", "everyone"),
    ];
    for (extra, expected) in [
        (("panel", "server"), "guard.error.answered_twice"),
        (("tcp-1500", "server"), "guard.error.overlaps"),
    ] {
        let ports = answers(&[&usual[..], &[extra]].concat());
        let refused = bench.refused(ON, json!({ "ports": ports })).await;
        assert_eq!(refused, expected);
    }

    bench.server.with(World::turn_on);
    let open = |ports: &str| json!({ "protocol": "tcp", "ports": ports, "openTo": "everyone" });
    bench.call(OPEN, open("5000-6000")).await.unwrap();
    bench.call(OPEN, open("8080")).await.unwrap();
    for inside in ["5432", "6000-6001", "8080-8090"] {
        let refused = bench.refused(OPEN, open(inside)).await;
        assert_eq!(refused, "guard.error.overlaps", "{inside}");
    }
    let web = json!({ "service": "web", "openTo": "everyone" });
    bench.call(OPEN, web).await.unwrap();
    let port = json!({ "protocol": "tcp", "ports": [{ "from": 80, "to": 80 }] });
    let office = json!({
        "id": "tcp-80",
        "what": { "ports": port },
        "from": { "only": ["198.51.100.7/32"] },
    });
    bench.server.with(|world| {
        rewrite(world, "office", |rules| rules.push(office));
        world.hear("0.0.0.0:5432", "postgres", false);
        world.hear("0.0.0.0:8080", "docker-proxy", true);
    });
    let own = json!({ "openTo": "addresses", "addresses": ["198.51.100.7"] });
    let everyone = json!({ "openTo": "everyone", "addresses": [] });
    for (id, open_to, mark, own, overlaps, can) in [
        (
            "tcp-80",
            "everyone",
            json!(null),
            own,
            json!(["Sites"]),
            (false, true),
        ),
        (
            "tcp-5432",
            "everyone",
            json!("database"),
            json!(null),
            json!(["Port 5000-6000"]),
            (false, false),
        ),
        (
            "tcp-5000-6000",
            "everyone",
            json!("database"),
            everyone.clone(),
            json!([]),
            (true, true),
        ),
        (
            "tcp-8080",
            "container",
            json!("container"),
            everyone,
            json!([]),
            (false, true),
        ),
    ] {
        let row = bench.row(id).await;
        assert_eq!(
            (&row["openTo"], &row["mark"]),
            (&json!(open_to), &mark),
            "{id}"
        );
        assert_eq!((&row["own"], &row["overlaps"]), (&own, &overlaps), "{id}");
        assert_eq!(
            (&row["canEdit"], &row["canClose"]),
            (&json!(can.0), &json!(can.1)),
            "{id}"
        );
        let edit = json!({ "id": id, "revision": row["revision"], "openTo": "everyone" });
        if id == "tcp-80" || id == "tcp-5432" {
            assert_eq!(
                bench.refused(EDIT, edit).await,
                "guard.error.overlaps",
                "{id}"
            );
        }
    }
    let ids = ids(bench.rows().await);
    assert!(!ids.contains(&json!("container-tcp-8080")), "{ids:?}");

    bench.server.with(World::meet_another_firewall);
    let rows = bench.rows().await;
    let can = |row: &Value| row["canEdit"] == true || row["canClose"] == true;
    assert!(!rows.iter().any(can));
    bench.harness.finish().await;
}

#[tokio::test]
async fn a_port_is_given_to_an_address_taken_away_and_closed() {
    let bench = Bench::boot().await;
    bench.server.with(|world| {
        world.turn_on();
        world.hear("0.0.0.0:6379", "redis-server", false);
    });
    let redis = bench.row("tcp-6379").await;
    assert_eq!(
        (&redis["openTo"], &redis["isRule"]),
        (&json!("server"), &json!(false))
    );
    let mut edit = json!({
        "id": "tcp-6379",
        "revision": redis["revision"],
        "openTo": "addresses",
        "addresses": ["198.51.100.7"],
    });
    let given = bench.call(EDIT, edit.clone()).await.unwrap();
    assert_eq!(given["state"], "applied");
    let redis = bench.row("tcp-6379").await;
    assert_eq!(
        (&redis["openTo"], &redis["addresses"]),
        (&json!("addresses"), &edit["addresses"])
    );

    edit = json!({ "id": "tcp-6379", "revision": redis["revision"], "openTo": "server" });
    let taken = bench.call(EDIT, edit).await.unwrap();
    assert_eq!(taken["state"], "trial");
    let one = json!({ "id": taken["id"] });
    bench.call(REVERT, one).await.unwrap();
    assert_eq!(bench.row("tcp-6379").await["revision"], redis["revision"]);

    let closing = json!({ "id": "tcp-6379", "revision": redis["revision"] });
    let closed = bench.call(CLOSE, closing.clone()).await.unwrap();
    bench.server.with(|world| world.enter(1500));
    let one = json!({ "id": closed["id"] });
    bench.from(NEW_ADMIN, KEEP, one).await.unwrap();
    let redis = bench.row("tcp-6379").await;
    assert_eq!(
        (&redis["openTo"], &redis["isRule"]),
        (&json!("server"), &json!(false))
    );
    assert_eq!(bench.refused(CLOSE, closing).await, "guard.refused.changed");
    bench.harness.finish().await;
}

#[tokio::test]
async fn the_port_for_other_servers_is_open_without_a_rule_and_cannot_be_closed() {
    let bench = Bench::boot().await;
    let ports = answers(&[
        ("ssh", "everyone"),
        ("panel", "everyone"),
        ("nodes", "server"),
    ]);
    let refused = bench.refused(ON, json!({ "ports": ports })).await;
    assert_eq!(refused, "guard.error.nodes_open");

    bench.server.with(|world| {
        world.turn_on();
        rewrite(world, "b", |rules| {
            rules.retain(|rule| rule["id"] != "nodes")
        });
    });
    let row = bench.row("nodes").await;
    let found = ["openTo", "mark", "isRule", "canEdit", "canClose"].map(|field| &row[field]);
    let expected = [
        json!("everyone"),
        json!("nodes"),
        json!(false),
        json!(true),
        json!(false),
    ];
    assert_eq!(found, expected.each_ref());
    for other in bench.rows().await {
        assert_eq!(other["isAlwaysOpen"], other["id"] == "nodes", "{other}");
    }
    let closing = json!({ "id": "nodes", "revision": row["revision"] });
    let refused = bench.refused(CLOSE, closing.clone()).await;
    assert_eq!(refused, "guard.error.nodes_open");
    let mut edit = closing;
    edit["openTo"] = json!("server");
    assert_eq!(bench.refused(EDIT, edit).await, "guard.error.nodes_open");
    let around = json!({ "protocol": "tcp", "ports": "1501-1510", "openTo": "everyone" });
    assert_eq!(bench.refused(OPEN, around).await, "guard.error.overlaps");
    bench.harness.finish().await;
}

#[tokio::test]
async fn an_invited_server_is_a_problem_while_its_port_is_open_to_addresses_alone() {
    let bench = Bench::boot().await;
    bench.server.with(World::turn_on);
    let removed = ClusterNode {
        removed: true,
        ..node("gone", NodeKind::Remote, NodeState::Invited)
    };
    let settled = vec![
        node("here", NodeKind::Local, NodeState::Active),
        node("joined", NodeKind::Remote, NodeState::Active),
        removed,
    ];
    let invited = node("outside", NodeKind::Remote, NodeState::Invited);
    bench.tell(Some([settled.clone(), vec![invited]].concat()));
    assert!(bench.problems().await.unwrap().is_empty());

    bench.narrow_nodes().await;
    let problems = bench.problems().await.unwrap();
    let params = json!({ "names": "outside", "addresses": "203.0.113.7, 203.0.113.128/25" });
    assert_eq!(problems.len(), 1);
    assert_eq!(
        (problems[0].key.as_str(), &problems[0].params),
        ("guard.problem.nodes_narrow", &params)
    );
    let row = bench.row("nodes").await;
    assert_eq!(
        (&row["isRule"], &row["canClose"]),
        (&json!(true), &json!(false))
    );
    let closing = json!({ "id": "nodes", "revision": row["revision"] });
    let refused = bench.refused(CLOSE, closing).await;
    assert_eq!(refused, "guard.error.nodes_open");

    bench.tell(Some(settled));
    assert!(bench.problems().await.unwrap().is_empty());
    bench.tell(None);
    assert!(bench.problems().await.is_err());
    bench.harness.finish().await;
}

#[tokio::test]
async fn a_binary_without_other_servers_tells_the_other_problems_and_shows_the_same_port() {
    let bench = Bench::of(Bench::alone()).await;
    bench.server.with(World::turn_on);
    let row = bench.row("nodes").await;
    let found = ["openTo", "mark", "isAlwaysOpen", "canEdit", "canClose"].map(|field| &row[field]);
    let expected = [
        json!("everyone"),
        json!("nodes"),
        json!(true),
        json!(true),
        json!(false),
    ];
    assert_eq!(found, expected.each_ref());

    bench.narrow_nodes().await;
    assert!(bench.problems().await.unwrap().is_empty());
    bench.server.with(|world| world.meet_another_firewall());
    let problems = bench.problems().await.unwrap();
    let keys: Vec<&str> = problems.iter().map(|one| one.key.as_str()).collect();
    assert_eq!(keys, ["guard.problem.conflict"]);
    bench.harness.finish().await;
}

#[tokio::test]
async fn a_port_of_dhcp_is_never_told_closed_because_its_replies_always_pass() {
    let bench = Bench::boot().await;
    bench.server.with(|world| {
        world.hear_datagrams("192.0.2.1:68", "systemd-networkd");
        world.hear_datagrams("[fe80::1]:546", "systemd-networkd");
        world.hear_datagrams("0.0.0.0:5355", "systemd-resolved");
        world.hear("0.0.0.0:5355", "systemd-resolved", false);
    });
    let brief = |row: &Value| {
        json!([
            row["service"],
            row["openTo"],
            row["mark"],
            row["isOffered"],
            row["canEdit"],
            row["canClose"]
        ])
    };
    let ids = ["udp-68", "udp-546", "tcp-5355", "udp-5355"];
    for (id, service, mark, is_offered) in [
        (ids[0], "dhcp", json!("dhcp"), false),
        (ids[1], "dhcp", json!("dhcp"), false),
        (ids[2], "llmnr", json!(null), true),
        (ids[3], "llmnr", json!(null), true),
    ] {
        let expected = json!([service, "everyone", mark, is_offered, false, false]);
        assert_eq!(brief(&bench.row(id).await), expected, "{id}");
    }

    let ports = answers(&[
        ("ssh", "everyone"),
        ("panel", "everyone"),
        ("nodes", "everyone"),
        ("tcp-5355", "server"),
        ("udp-5355", "server"),
    ]);
    let tried = bench.call(ON, json!({ "ports": ports })).await.unwrap();
    let shown = bench.call(GET, json!({})).await.unwrap();
    let changes = shown["trial"]["changes"].as_array().unwrap().iter();
    let changes: Vec<Value> = changes.map(|one| one["id"].clone()).collect();
    assert_eq!(changes, ["tcp-5355", "udp-5355"]);
    bench.server.with(|world| world.enter(1500));
    let one = json!({ "id": tried["id"] });
    bench.from(NEW_ADMIN, KEEP, one).await.unwrap();
    for id in [ids[0], ids[1]] {
        let expected = json!(["dhcp", "everyone", "dhcp", false, false, false]);
        assert_eq!(brief(&bench.row(id).await), expected, "{id}");
    }
    let preview = bench.call(PREVIEW, json!({})).await.unwrap();
    let closed = [bench.row(ids[2]).await, bench.row(ids[3]).await];
    let names = closed.each_ref().map(|row| row["name"].as_str().unwrap());
    assert_eq!(preview["items"], json!(names));
    assert!(names[0].ends_with(" (TCP)") && names[1].ends_with(" (UDP)"));
    assert!(closed.iter().all(|row| row["openTo"] == "server"));

    let opening = json!({
        "protocol": "udp",
        "ports": "68",
        "openTo": "addresses",
        "addresses": ["198.51.100.7"],
    });
    bench.call(OPEN, opening).await.unwrap();
    let ruled = bench.row(ids[0]).await;
    let expected = json!(["dhcp", "everyone", "dhcp", false, false, true]);
    assert_eq!(brief(&ruled), expected);
    let closing = json!({ "id": ids[0], "revision": ruled["revision"] });
    let closed = bench.call(CLOSE, closing).await.unwrap();
    let shown = bench.call(GET, json!({})).await.unwrap();
    assert_eq!(
        (&closed["state"], &shown["trial"]["changes"]),
        (&json!("trial"), &json!([]))
    );
    bench.harness.finish().await;
}

#[tokio::test]
async fn a_port_of_dhcp_that_another_program_hears_is_a_port_like_any_other() {
    let bench = Bench::boot().await;
    bench.server.with(|world| {
        world.hear_datagrams("0.0.0.0:68", "dhclient");
        world.hear_datagrams("[fe80::1]:546", "systemd-networkd");
        world.hear_datagrams("[2001:db8::1]:546", "tunnel");
    });
    let brief = |row: &Value| json!([row["service"], row["openTo"], row["mark"], row["isOffered"]]);
    let left = brief(&bench.row("udp-68").await);
    assert_eq!(left, json!(["dhcp", "everyone", "dhcp", false]));
    let heard = brief(&bench.row("udp-546").await);
    assert_eq!(heard, json!([null, "everyone", null, true]));

    let ports = answers(&[
        ("ssh", "everyone"),
        ("panel", "everyone"),
        ("nodes", "everyone"),
        ("udp-546", "server"),
    ]);
    bench.call(ON, json!({ "ports": ports })).await.unwrap();
    let shown = bench.call(GET, json!({})).await.unwrap();
    let preview = bench.call(PREVIEW, json!({})).await.unwrap();
    let closed = bench.row("udp-546").await;
    let changes = shown["trial"]["changes"].as_array().unwrap();
    assert_eq!((changes.len(), &changes[0]["id"]), (1, &json!("udp-546")));
    assert_eq!(closed["openTo"], "server");
    assert_eq!(preview["items"], json!([closed["name"]]));
    bench.harness.finish().await;
}
