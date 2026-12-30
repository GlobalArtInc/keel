use std::net::{Ipv4Addr, TcpListener};
use std::path::Path;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

use keel::prelude::*;
use keel::sdk::chrono::TimeDelta;
use keel::types::{CallError, ErrorCode, Scope};
use keel_system::cron::api::Outcome;
use keel_testkit::{Builder, Harness, TestDatabase, Who, tokio};
use tempfile::TempDir;

use crate::apps_again::digest;
use crate::create::{new_digest, nowhere, quieted, stopped_halfway};
use crate::publications::{booted, error, hosted, on_field, web_off, with_panel};
use crate::support::{
    Agent, Answer, Journal, container, done, eventually, failed, hex, listing, own, polled, ran,
    record, rows, running,
};
use crate::{PANEL_SERVER, data, run};

const CATALOG: &str = "containers.app.catalog";
const DEFAULTS: &str = "containers.app.defaults";
pub(super) const INSTALL: &str = "containers.app.install";
pub(super) const GET: &str = "containers.app.get";
pub(super) const LIST: &str = "containers.app.list";
const SHOW: &str = "containers.app.password";
pub(super) const SWEEP: &str = "containers.app.sweep";
pub(super) const PULL: &str = "containers.image.pull";
pub(super) const MAKE: &str = "containers.create";
pub(super) const REMAKE: &str = "containers.recreate";
pub(super) const DETAIL: &str = "containers.get";
pub(super) const WAIT: &str = "containers.op.wait";
pub(super) const VOLUMES: &str = "containers.volume.list";
pub(super) const VOLUME_CREATE: &str = "containers.volume.create";
pub(super) const VOLUME_REMOVE: &str = "containers.volume.remove";
pub(super) const IMAGES: &str = "containers.image.list";
pub(super) const NETWORK_REMOVE: &str = "containers.network.remove";
pub(super) const IMAGE_REMOVE: &str = "containers.image.remove";
pub(super) const ENGINE: &str = "containers.engine.info";
const SYSTEM: &str = "host.system.info";
pub(super) const DOMAIN: &str = "git.example";
pub(super) const STANDING: &str = "SELECT state || ' ' || step FROM containers_app";
pub(super) const FAILURE: &str = "SELECT coalesce(error ->> 'key', '-') FROM containers_app";
const PORT: &str = "SELECT port::text FROM containers_app";
const SEALED: &str = "SELECT coalesce(admin_sealed, '-') FROM containers_app";
pub(super) const APPS: &str = "SELECT name FROM containers_app ORDER BY name";
pub(super) const SITES: &str =
    "SELECT domain || ' ' || target FROM hosting_site WHERE target IS NOT NULL";
pub(super) const TOKEN_SCOPE: &str = "keel.error.token_scope";
const COMPONENT_OFF: &str = "keel.error.component_off";
const PASSWORD_VARIABLE: &str = "ADMIN_PASSWORD";
const OPERATION: &str = "01kdp3v7q2m8x4c6n9r5t1w0ye";

pub(super) struct Stand {
    transfer: TempDir,
    pub(super) agent: Agent,
    pub(super) world: World,
    pub(super) harness: Harness,
    user: String,
}

#[derive(Clone, Default)]
pub(super) struct World {
    volumes: Arc<Mutex<Vec<Value>>>,
    containers: Arc<Mutex<Vec<Value>>>,
    images: Arc<Mutex<Vec<Value>>>,
    moments: Arc<AtomicU32>,
}

fn held<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl World {
    pub(super) fn volumes(&self) -> Vec<String> {
        let volumes = held(&self.volumes);
        let names = volumes.iter().map(|one| one["name"].as_str());
        names.map(|name| name.expect("a name").to_owned()).collect()
    }

    pub(super) fn lose(&self, name: &str) {
        held(&self.volumes).retain(|one| one["name"] != json!(name));
    }

    pub(super) fn put(&self, name: &str, is_ours: bool) {
        self.lose(name);
        let moment = self.moments.fetch_add(1, Ordering::SeqCst);
        held(&self.volumes).push(json!({
            "name": name, "driver": "local", "created": format!("2026-01-02T03:{moment:02}:00Z"),
            "has_options": false, "is_ours": is_ours, "used_by": [],
        }));
    }

    pub(super) fn runs(&self, name: &str, service: &str) {
        let mut one = made_for(name, '6', 6);
        one["record"]["stack"] = json!("gitea");
        one["record"]["service"] = json!(service);
        held(&self.containers).push(one);
    }

    pub(super) fn breaks_off_a_removal(&self, agent: &Agent) {
        let world = self.clone();
        agent.answers_next(
            "containers.remove",
            Answer::Talks(Arc::new(move |caller| {
                held(&world.containers).clear();
                let key = "containers.failed.engine_refused";
                let failure = json!({ "key": key, "params": {}, "refusals": [] });
                caller.told(&json!({ "state": "refused", "failure": failure }));
            })),
        );
    }

    pub(super) fn has_image(&self, digest: &str, used_by: &[&str]) {
        held(&self.images).push(json!({
            "id": "sha256:5", "tags": [], "digests": [format!("gitea/gitea@{digest}")],
            "created": 0, "size": 500, "used_by": used_by,
        }));
    }

    pub(super) fn shows_volumes(&self, agent: &Agent) {
        let world = self.clone();
        agent.answers(
            VOLUMES,
            Answer::Talks(Arc::new(move |caller| {
                let users = world.names();
                let mut volumes = held(&world.volumes).clone();
                volumes
                    .iter_mut()
                    .for_each(|one| one["used_by"] = json!(users));
                caller.told(&json!(volumes));
            })),
        );
    }

    fn names(&self) -> Vec<Value> {
        let containers = held(&self.containers);
        containers.iter().map(|one| one["name"].clone()).collect()
    }

    fn serves(&self, agent: &Agent) {
        self.shows_volumes(agent);
        let nothing = json!({ "container": null });
        let (world, told) = (self.clone(), nothing.clone());
        agent.answers(
            VOLUME_CREATE,
            Answer::Talks(Arc::new(move |caller| {
                world.put(caller.args()["name"].as_str().expect("a name"), true);
                caller.told(&told);
            })),
        );
        let world = self.clone();
        agent.answers(
            VOLUME_REMOVE,
            Answer::Talks(Arc::new(move |caller| {
                world.lose(caller.args()["name"].as_str().expect("a name"));
                std::thread::sleep(std::time::Duration::from_millis(300));
                caller.told(&nothing);
            })),
        );
        let world = self.clone();
        agent.answers(
            "containers.list",
            Answer::Talks(Arc::new(move |caller| {
                let now = held(&world.containers).clone();
                caller.told(&listing(now, vec![]));
            })),
        );
        let world = self.clone();
        agent.answers(
            "containers.network.list",
            Answer::Talks(Arc::new(move |caller| {
                let network = json!({
                    "id": hex('f'), "name": "gitea_default", "driver": "bridge", "is_ours": true,
                    "used_by": [],
                });
                let is_there = !world.names().is_empty();
                let networks: Vec<Value> = is_there.then_some(network).into_iter().collect();
                caller.told(&json!(networks));
            })),
        );
        let nothing = json!({ "container": null });
        agent.answers(NETWORK_REMOVE, Answer::Gives(nothing));
        let world = self.clone();
        agent.answers(
            IMAGES,
            Answer::Talks(Arc::new(move |caller| {
                let users = world.names();
                let mut images = held(&world.images).clone();
                for image in &mut images {
                    let used_by = image["used_by"].as_array_mut().expect("the names");
                    used_by.extend(users.clone());
                }
                caller.told(&json!(images));
            })),
        );
        let world = self.clone();
        agent.answers(
            IMAGE_REMOVE,
            Answer::Talks(Arc::new(move |caller| {
                let id = caller.args()["id"].clone();
                held(&world.images).retain(|one| one["id"] != id);
                caller.told(&json!({ "container": null }));
            })),
        );
        for op in ["containers.stop", "containers.restart"] {
            agent.answers(op, done(json!({ "container": 4 })));
        }
        let world = self.clone();
        agent.answers(
            "containers.remove",
            Answer::Talks(Arc::new(move |caller| {
                let id = caller.args()["container"]["id"].clone();
                held(&world.containers).retain(|one| one["id"] != id);
                caller.told(&json!({ "state": "done", "answer": { "container": 4 } }));
            })),
        );
        let remade = json!({ "container": 4, "id": hex('4'), "image": new_digest() });
        let state = json!({ "step": "commit", "outcome": { "done": remade } });
        agent.answers("containers.update.state", Answer::Gives(state));
        let world = self.clone();
        agent.answers(
            REMAKE,
            Answer::Talks(Arc::new(move |caller| {
                *held(&world.containers) = vec![placed(&caller.args()["spec"])];
                caller.told(&json!({ "state": "done", "answer": remade }));
            })),
        );
        let world = self.clone();
        agent.answers(
            MAKE,
            Answer::Talks(Arc::new(move |caller| {
                let spec = &caller.args()["spec"];
                let port = &spec["ports"][0]["server_port"];
                let digit = match port.is_null() {
                    true if spec["name"] == json!("gitea-prepare") => '3',
                    true => '2',
                    false => '4',
                };
                if digit == '4' {
                    *held(&world.containers) = vec![placed(spec)];
                }
                let made = json!({ "container": 4, "id": hex(digit), "image": new_digest() });
                caller.told(&json!({ "state": "done", "answer": made }));
            })),
        );
    }
}

pub(super) fn healthy() -> Value {
    let mut web = container("gitea-web", '4', "own", true);
    web["health"] = json!("healthy");
    detailed(web, "always")
}

pub(super) fn ended_with(code: i64) -> Value {
    job("gitea-setup", '2', code)
}

fn job(name: &str, digit: char, code: i64) -> Value {
    let mut job = container(name, digit, "own", false);
    job["exit_code"] = json!(code);
    detailed(job, "no")
}

fn detailed(mut one: Value, restart: &str) -> Value {
    one["previous"] = Value::Null;
    one["mounts"] = json!([]);
    one["spec"] = json!({
        "name": one["name"], "image": { "reference": one["image"] }, "restart": restart,
    });
    one
}

fn made_for(record: &str, digit: char, number: u32) -> Value {
    let mut one = own(record, digit, true, number);
    one["name"] = json!(format!("{record}-{OPERATION}"));
    one
}

fn placed(spec: &Value) -> Value {
    let mut web = made_for("gitea-web", '4', 4);
    web["health"] = json!("healthy");
    web["record"] = record(4, "gitea-web", "running");
    web["record"]["stack"] = json!("gitea");
    web["record"]["service"] = json!("web");
    let ports = spec["ports"].as_array().into_iter().flatten();
    let ports = ports.map(|port| {
        let protocol = port["protocol"].as_str().expect("a protocol");
        json!({
            "address": port["address"], "server_port": port["server_port"],
            "container_port": format!("{}/{protocol}", port["container_port"]),
        })
    });
    web["ports"] = ports.collect();
    web
}

pub(super) fn engine(version: &str, shares_ids: bool) -> Answer {
    Answer::Gives(json!({
        "kind": "docker", "version": version, "root_dir": "/var/lib/docker",
        "shares_ids": shares_ids, "accepts_shared_ids": shares_ids, "problems": [],
    }))
}

fn ready(agent: &Agent) -> World {
    agent.answers(ENGINE, engine("29.1.3", false));
    agent.answers(PULL, done(json!({ "image": new_digest() })));
    let nothing = json!({ "container": null });
    agent.answers("containers.network.create", Answer::Gives(nothing));
    let world = World::default();
    world.serves(agent);
    agent.answers(DETAIL, detail(ended_with(0), healthy()));
    world
}

pub(super) fn detail(job: Value, web: Value) -> Answer {
    let prepared = self::job("gitea-prepare", '3', 0);
    Answer::Talks(Arc::new(move |caller| {
        let is = |digit| caller.args()["id"] == json!(hex(digit));
        let told = match (is('3'), is('4')) {
            (true, _) => &prepared,
            (_, true) => &web,
            _ => &job,
        };
        caller.told(told);
    }))
}

impl Stand {
    async fn of(builder: impl FnOnce(&Path) -> Builder) -> Self {
        let transfer = tempfile::tempdir().expect("a directory");
        let agent = Agent::start();
        let world = ready(&agent);
        let harness = booted(&agent, builder(transfer.path())).await;
        polled(&harness).await;
        let user = hosted(&harness, "alice", 30001).await;
        Self {
            transfer,
            agent,
            world,
            harness,
            user,
        }
    }

    pub(super) async fn new() -> Self {
        Self::of(with_panel).await
    }

    pub(super) fn wanted(&self) -> Value {
        json!({
            "app": "gitea", "domain": DOMAIN, "user": self.user, "letsEncrypt": false,
            "fields": { "adminLogin": "keeper", "adminEmail": "keeper@example.com" },
        })
    }

    fn with(&self, name: &str, value: Value) -> Value {
        let mut wanted = self.wanted();
        wanted[name] = value;
        wanted
    }

    pub(super) async fn install(&self) -> Value {
        data(&self.harness, INSTALL, self.wanted()).await
    }

    pub(super) async fn stands(&self, wanted: &str) {
        let what = format!("the installation stands at {wanted}");
        eventually(&what, async || {
            let now = rows(&self.harness, STANDING).await;
            let is_over = |state: &str| ["failed", "running"].contains(&state);
            let state = now[0].split(' ').next().unwrap_or_default();
            let why = rows(&self.harness, FAILURE).await;
            assert!(now[0] == wanted || !is_over(state), "{now:?} {why:?}");
            now[0] == wanted
        })
        .await;
    }

    async fn fails(&self, step: &str, key: &str) {
        self.stands(&format!("failed {step}")).await;
        assert_eq!(rows(&self.harness, FAILURE).await, [key]);
        assert!(rows(&self.harness, SITES).await.is_empty());
    }

    async fn refused(&self, wanted: Value) -> CallError {
        let refused = error(&self.harness, INSTALL, wanted).await;
        assert!(rows(&self.harness, APPS).await.is_empty());
        assert!(self.agent.asked(PULL).is_empty());
        refused
    }

    pub(super) fn pulls(&self) {
        let pulled = || done(json!({ "image": new_digest() }));
        self.agent.answers(WAIT, pulled());
        self.agent.answers(PULL, pulled());
    }

    pub(super) async fn waits_for(&self, op: &str) {
        eventually(&format!("{op} is asked"), async || {
            !self.agent.asked(op).is_empty()
        })
        .await;
    }

    pub(super) async fn restarted(
        mut self,
        change: impl AsyncFnOnce(&TestDatabase, &Agent),
    ) -> Self {
        let database = stopped_halfway(self.harness).await;
        change(&database, &self.agent).await;
        let builder = with_panel(self.transfer.path());
        self.harness = self.agent.boot_on_of(database, builder).await;
        self
    }

    pub(super) fn made(&self) -> Vec<String> {
        let made = self.agent.asked(MAKE);
        let names = made.iter().map(|args| args["spec"]["name"].as_str());
        let names = names.map(|name| name.expect("a name").to_owned());
        names.collect()
    }
}

fn occupied(port: u16) -> Option<TcpListener> {
    (0..100).find_map(|_| {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port));
        if listener.is_err() {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        listener.ok()
    })
}

pub(super) fn environment(args: &Value) -> Vec<(String, String)> {
    let mut found = Vec::new();
    let variables = args["spec"]["variables"].as_array();
    for one in variables.into_iter().flatten() {
        let text = |name: &str| one[name].as_str().unwrap_or_default().to_owned();
        found.push((text("name"), text("value")));
    }
    found
}

#[tokio::test]
async fn an_application_is_installed_in_two_phases_and_its_password_is_shown_once() {
    let stand = Stand::new().await;
    let harness = &stand.harness;
    let directory = json!({
        "key": "hosting.certificate.directory", "value": "https://127.0.0.1:1/directory",
    });
    data(harness, "settings.set", directory).await;
    let begun = data(harness, INSTALL, stand.with("letsEncrypt", json!(true))).await;
    assert_eq!(begun["name"], json!("gitea"));
    assert_eq!(begun["url"], json!("https://git.example"));
    let pick = json!({ "id": begun["id"] });
    assert!(!begun.to_string().contains("password"), "{begun}");

    stand.stands("running done").await;
    assert_eq!(
        stand.made(),
        ["gitea-prepare", "gitea-setup", "gitea-done", "gitea-web"]
    );
    let made = stand.agent.asked(MAKE);
    let port: u16 = rows(harness, PORT).await[0].parse().expect("a port");
    for args in &made[..3] {
        assert!(!args.to_string().contains("server_port"), "{args}");
    }
    assert_eq!(made[3]["spec"]["ports"][0]["server_port"], json!(port));
    assert_eq!(
        made[3]["spec"]["ports"][0]["address"],
        json!("127.0.0.1"),
        "{}",
        made[3]
    );
    assert_eq!(
        rows(harness, SITES).await,
        [format!("git.example http://127.0.0.1:{port}")]
    );

    let given = environment(&made[1]);
    let password = given
        .iter()
        .find(|(name, _)| name.contains(PASSWORD_VARIABLE));
    let password = password.map(|(_, value)| value.clone());
    let password = password.expect("the password of the administrator");
    assert_eq!(password.len(), 24, "{given:?}");
    let work = environment(&made[3]);
    assert!(!made[3].to_string().contains(&password));
    let secrets: Vec<&str> = work
        .iter()
        .map(|(_, value)| value.as_str())
        .filter(|value| value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_alphanumeric()))
        .chain([password.as_str()])
        .collect();
    assert_eq!(secrets.len(), 3, "{work:?}");

    let shown = data(harness, GET, pick.clone()).await;
    assert_eq!(shown["passwordWaiting"], json!(true));
    assert_eq!(shown["adminLogin"], json!("keeper"));
    assert_eq!(shown["user"], json!("alice"));
    assert_eq!(shown["changedByHand"], json!(false));
    assert_eq!(shown["volumes"], json!(["gitea_data", "gitea_config"]));
    assert!(!shown.to_string().contains(&password));

    let answer = data(harness, SHOW, pick.clone()).await;
    assert_eq!(
        answer,
        json!({ "login": "keeper", "password": password.as_str() })
    );
    let again = error(harness, SHOW, pick.clone()).await;
    assert_eq!(again.key, "containers.app.error.password_gone");
    assert_eq!(rows(harness, SEALED).await, ["-"]);
    let shown = data(harness, GET, pick).await;
    assert_eq!(shown["passwordWaiting"], json!(false));

    let listed = data(harness, LIST, json!({})).await;
    assert_eq!(listed["data"][0]["domain"], json!(DOMAIN));
    assert_eq!(listed["data"][0]["state"], json!("running"));

    let ordered = "SELECT coalesce(error_json::text, '-') FROM task_job WHERE function = 'hosting.certificate.issue'";
    eventually("the certificate is ordered", async || {
        rows(harness, ordered).await.len() == 1
    })
    .await;
    assert!(!rows(harness, ordered).await[0].contains(TOKEN_SCOPE));

    quieted(harness).await;
    nowhere(harness, &secrets).await;
    let everything = [
        "SELECT to_jsonb(a)::text FROM containers_app a",
        "SELECT to_jsonb(s)::text FROM containers_stack s",
        "SELECT to_jsonb(v)::text FROM containers_stack_variable v",
        "SELECT to_jsonb(c)::text FROM containers_container c",
    ];
    for table in everything {
        let written = rows(harness, table).await.concat();
        for secret in &secrets {
            assert!(!written.contains(secret), "{table}");
        }
    }
    for secret in secrets {
        assert_eq!(Journal::of_the_process().about(secret), "");
    }
    stand.harness.finish().await;
}

#[tokio::test]
async fn a_password_is_not_shown_before_the_end_nor_after_a_day() {
    let stand = Stand::new().await;
    stand.agent.answers(PULL, running());
    stand.agent.answers(WAIT, running());
    let begun = stand.install().await;
    let pick = json!({ "id": begun["id"] });
    stand.waits_for(WAIT).await;
    let early = error(&stand.harness, SHOW, pick.clone()).await;
    assert_eq!(early.key, "containers.app.error.password_not_yet");

    stand.pulls();
    stand.stands("running done").await;
    stand.harness.clock().advance(TimeDelta::hours(24));
    let late = error(&stand.harness, SHOW, pick).await;
    assert_eq!(late.key, "containers.app.error.password_gone");
    assert_ne!(rows(&stand.harness, SEALED).await, ["-"]);
    let swept = ran(&stand.harness, SWEEP).await;
    assert!(matches!(swept, Outcome::Ok), "{swept:?}");
    assert_eq!(rows(&stand.harness, SEALED).await, ["-"]);
    stand.harness.finish().await;
}

#[tokio::test]
async fn volumes_left_from_before_are_not_touched() {
    let stand = Stand::new().await;
    let left = json!([{ "name": "gitea_data", "driver": "local", "is_ours": true, "used_by": [] }]);
    stand.agent.answers_next(VOLUMES, Answer::Gives(json!([])));
    stand.agent.answers(VOLUMES, Answer::Gives(left));
    stand.install().await;
    stand.fails("prepare", "containers.app.error.volume").await;
    assert!(stand.made().is_empty());
    assert!(stand.agent.asked(VOLUME_CREATE).is_empty());
    stand.harness.finish().await;
}

#[tokio::test]
async fn a_failed_setup_starts_no_website_service() {
    let stand = Stand::new().await;
    stand.world.has_image(&digest(), &[]);
    stand
        .agent
        .answers(DETAIL, detail(ended_with(2), healthy()));
    let begun = stand.install().await;
    stand.fails("setup", "containers.app.error.setup").await;
    assert!(!stand.made().contains(&"gitea-web".to_owned()));
    let shown = data(&stand.harness, GET, json!({ "id": begun["id"] })).await;
    let why = shown["error"]["params"]["why"].as_str().expect("a reason");
    assert!(!why.is_empty());
    assert_eq!(shown["passwordWaiting"], json!(false));
    stand.harness.finish().await;
}

#[tokio::test]
async fn a_website_is_not_made_before_its_container_is_healthy() {
    let stand = Stand::new().await;
    let mut ill = healthy();
    ill["health"] = json!("unhealthy");
    stand.agent.answers(DETAIL, detail(ended_with(0), ill));
    stand.world.has_image(&digest(), &[]);
    stand.install().await;
    stand.fails("start", "containers.app.error.start").await;
    stand.harness.finish().await;
}

#[tokio::test]
async fn a_domain_taken_meanwhile_stops_the_last_step_and_the_other_website_stays() {
    let stand = Stand::new().await;
    stand.agent.answers(PULL, running());
    stand.agent.answers(WAIT, running());
    stand.install().await;
    stand.waits_for(WAIT).await;
    site(&stand, DOMAIN, "[]").await;
    stand.pulls();
    stand.fails("publish", "hosting.site.error.exists").await;
    let kept = rows(&stand.harness, "SELECT domain FROM hosting_site").await;
    assert_eq!(kept, [DOMAIN]);
    stand.harness.finish().await;
}

pub(super) async fn site(stand: &Stand, domain: &str, aliases: &str) {
    let account = stand.harness.fixtures().accounts.a1;
    let user = &stand.user;
    run(
        stand.harness.db(),
        &format!("INSERT INTO hosting_site (id, account_id, user_id, domain, aliases, root, state, created_at, updated_at) VALUES ('{domain}', '{account}', '{user}', '{domain}', '{aliases}', '/var/www/alice/{domain}', 'active', now(), now())"),
    )
    .await;
}

#[tokio::test]
async fn an_installation_goes_on_after_a_restart_from_every_step() {
    let stand = Stand::new().await;
    stand.agent.answers_next(VOLUMES, Answer::Gives(json!([])));
    stand.agent.answers(VOLUMES, Answer::Silent);
    stand.install().await;
    let world = stand.world.clone();
    let stand = stand
        .restarted(async |database, agent| {
            assert_eq!(database.rows(STANDING).await, ["installing prepare"]);
            world.shows_volumes(agent);
            agent.answers(PULL, running());
            agent.answers(WAIT, running());
        })
        .await;
    stand.waits_for(WAIT).await;
    let mut starting = healthy();
    starting["health"] = json!("starting");
    let stand = stand
        .restarted(async |database, agent| {
            assert_eq!(database.rows(STANDING).await, ["installing setup"]);
            agent.answers(WAIT, done(json!({ "image": new_digest() })));
            agent.answers(PULL, done(json!({ "image": new_digest() })));
            agent.answers(DETAIL, detail(ended_with(0), starting));
        })
        .await;
    stand.stands("installing start").await;
    eventually("the website is watched", async || {
        let watched = stand.agent.asked(DETAIL);
        watched.iter().any(|args| args["id"] == json!(hex('4')))
    })
    .await;
    let stand = stand
        .restarted(async |database, agent| {
            assert_eq!(database.rows(STANDING).await, ["installing start"]);
            agent.answers(DETAIL, detail(ended_with(0), healthy()));
        })
        .await;
    stand.stands("running done").await;
    let sites = rows(&stand.harness, SITES).await;
    assert_eq!(sites.len(), 1);

    let stand = stand.restarted(async |_, _| {}).await;
    for sql in [
        "UPDATE containers_app SET state = 'installing', step = 'publish', installed_at = NULL",
        "UPDATE task_job SET state = 'interrupted', finished_at = NULL WHERE function = 'containers.app.run'",
    ] {
        run(stand.harness.db(), sql).await;
    }
    let stand = stand.restarted(async |_, _| {}).await;
    stand.stands("running done").await;
    assert_eq!(rows(&stand.harness, SITES).await, sites);
    let count = |name: &str| stand.made().iter().filter(|made| *made == name).count();
    assert_eq!(count("gitea-setup"), 1);
    assert_eq!(count("gitea-web"), 1);
    stand.harness.finish().await;
}

#[tokio::test]
async fn a_cancelled_or_lost_installation_is_told_as_failed() {
    let stand = Stand::new().await;
    stand.agent.answers(PULL, running());
    stand.agent.answers(WAIT, running());
    let begun = stand.install().await;
    stand.waits_for(WAIT).await;
    let task = json!({ "id": begun["task"]["id"] });
    data(&stand.harness, "task.cancel", task).await;
    stand.fails("setup", "containers.app.error.cancelled").await;

    run(
        stand.harness.db(),
        "UPDATE containers_app SET state = 'installing', error = NULL",
    )
    .await;
    let swept = ran(&stand.harness, SWEEP).await;
    assert!(matches!(swept, Outcome::Ok), "{swept:?}");
    stand
        .fails("setup", "containers.app.error.broken_off")
        .await;
    stand.harness.finish().await;
}

#[tokio::test]
async fn a_port_taken_meanwhile_gives_way_to_the_next_one() {
    let stand = Stand::new().await;
    stand.agent.answers(PULL, running());
    stand.agent.answers(WAIT, running());
    stand.install().await;
    stand.waits_for(WAIT).await;
    let former: u16 = rows(&stand.harness, PORT).await[0].parse().expect("a port");
    let listener = occupied(former);
    stand.pulls();
    stand.stands("running done").await;
    let port: u16 = rows(&stand.harness, PORT).await[0].parse().expect("a port");
    assert!(port > former);
    let made = stand.agent.asked(MAKE);
    assert_eq!(made.len(), 4);
    assert_eq!(made[3]["spec"]["ports"][0]["server_port"], json!(port));
    drop(listener);
    stand.harness.finish().await;
}

#[tokio::test]
async fn a_failed_start_with_a_taken_port_is_tried_on_five_ports_and_no_more() {
    let stand = Stand::new().await;
    let held: Arc<Mutex<Vec<TcpListener>>> = Arc::default();
    let holding = Arc::clone(&held);
    let refuses = Answer::Talks(Arc::new(move |caller| {
        let port = caller.args()["spec"]["ports"][0]["server_port"].as_u64();
        if let Some(port) = port {
            let port = u16::try_from(port).expect("a port");
            let mut holding = holding.lock().unwrap_or_else(PoisonError::into_inner);
            holding.extend(occupied(port));
            let refusal = json!({
                "key": "containers.failed.port_taken", "params": { "port": port }, "refusals": [],
            });
            return caller.told(&json!({ "state": "refused", "failure": refusal }));
        }
        let made = json!({ "container": 4, "id": hex('2'), "image": new_digest() });
        caller.told(&json!({ "state": "done", "answer": made }));
    }));
    stand.agent.answers(MAKE, refuses);
    stand.world.has_image(&digest(), &[]);
    stand.install().await;
    stand
        .fails("start", "containers.app.error.ports_busy")
        .await;
    let attempts = "SELECT options ->> 'attempts' FROM containers_app";
    assert_eq!(rows(&stand.harness, attempts).await, ["5"]);
    drop(held);
    stand.harness.finish().await;
}

#[tokio::test]
async fn a_taken_name_gives_way_and_a_taken_domain_is_refused() {
    let stand = Stand::new().await;
    let server = rows(&stand.harness, PANEL_SERVER).await.remove(0);
    run(
        stand.harness.db(),
        &format!("INSERT INTO containers_stack (id, server_id, name, file, state, created_at, updated_at) VALUES ('s1', '{server}', 'gitea', 'services: {{}}', 'draft', now(), now())"),
    )
    .await;
    stand.world.put("gitea-2_config", false);
    site(&stand, "www.example", r#"["old.example"]"#).await;
    let offered = data(&stand.harness, DEFAULTS, json!({ "app": "gitea" })).await;
    assert_eq!(offered["name"], json!("gitea-3"), "{offered}");
    assert_eq!(offered["user"], json!(stand.user));
    assert_eq!(offered["blockers"], json!([]));

    for (field, value, key) in [
        ("name", "gitea", "containers.app.error.name_taken"),
        ("name", "gitea-2", "containers.app.error.name_taken"),
        ("name", "Gitea", "containers.app.error.name"),
        ("domain", "www.example", "containers.app.error.domain_taken"),
        ("domain", "OLD.example", "containers.app.error.domain_taken"),
    ] {
        let wanted = stand.with(field, json!(value));
        let refused = on_field(&stand.harness, INSTALL, wanted).await;
        assert_eq!(refused, (field.to_owned(), key.to_owned()), "{value}");
    }
    let fields = json!({ "adminLogin": "user", "adminEmail": "keeper@example.com" });
    let refused = on_field(&stand.harness, INSTALL, stand.with("fields", fields)).await;
    assert_eq!(refused.0, "fields.adminLogin");
    assert!(rows(&stand.harness, APPS).await.is_empty());

    stand.agent.answers(PULL, running());
    stand.agent.answers(WAIT, running());
    let begun = stand.install().await;
    assert_eq!(begun["name"], json!("gitea-3"));
    let refused = on_field(&stand.harness, INSTALL, stand.wanted()).await;
    assert_eq!(refused.1, "containers.app.error.domain_taken");
    stand.harness.finish().await;
}

#[tokio::test]
async fn a_server_that_is_not_known_to_fit_is_refused() {
    let stand = Stand::new().await;
    let system = |memory: Value| {
        Answer::Gives(json!({
            "cpu": { "cores": 4 }, "memory": memory, "disks": [], "ticks": null,
        }))
    };
    let large = json!({ "total": 8_000_000_000_u64, "used": 0 });
    let new = "29.1.3";
    for (version, shares, memory, key) in [
        (
            new,
            true,
            large.clone(),
            "containers.app.error.shared_numbers",
        ),
        (
            "20.10.24+dfsg1",
            false,
            large.clone(),
            "containers.app.error.engine_old",
        ),
        (
            "dev",
            false,
            large.clone(),
            "containers.app.error.engine_old",
        ),
        (
            new,
            false,
            Value::Null,
            "containers.app.error.memory_unknown",
        ),
        (
            new,
            false,
            json!({ "total": 900_u64 * 1024 * 1024 - 1, "used": 0 }),
            "containers.app.error.memory",
        ),
    ] {
        stand.agent.answers(ENGINE, engine(version, shares));
        stand.agent.answers(SYSTEM, system(memory));
        assert_eq!(stand.refused(stand.wanted()).await.key, key);
        let offers = data(&stand.harness, CATALOG, json!({})).await;
        let offers = offers.as_array().expect("the applications");
        assert_eq!(offers.len(), 3);
        let gitea = offers.iter().find(|one| one["id"] == json!("gitea"));
        let gitea = gitea.expect("the application");
        assert_eq!(gitea["fits"], json!(false));
        assert_eq!(gitea["whyNot"]["key"], json!(key));
        let offered = data(&stand.harness, DEFAULTS, json!({ "app": "gitea" })).await;
        assert_eq!(offered["blockers"][0]["key"], json!(key), "{offered}");
    }
    stand.agent.answers(ENGINE, engine(new, false));
    stand.agent.answers(SYSTEM, Answer::Fails("host.error.op"));
    stand.refused(stand.wanted()).await;
    let mut wanted = stand.wanted();
    wanted["seen"] = json!({ "shares_ids": false, "memory_total": 9000, "volumes": [] });
    stand.refused(wanted).await;
    stand.harness.finish().await;
}

#[tokio::test]
async fn a_token_installs_only_with_every_function_the_installation_calls() {
    let stand = Stand::new().await;
    let mut token = stand.harness.principal(Who::Admin).clone();
    let mut wanted = stand.wanted();
    for (masks, lets_encrypt, function) in [
        (vec![INSTALL], false, "containers.stack.save"),
        (
            vec!["containers.app.*", "containers.stack.*"],
            false,
            "containers.publication.create",
        ),
        (vec!["containers.*"], false, "hosting.site.publish"),
        (
            vec!["containers.*", "hosting.site.*", "hosting.user.*"],
            true,
            "hosting.certificate.request",
        ),
        (
            vec![
                "containers.*",
                "hosting.site.*",
                "hosting.user.*",
                "hosting.certificate.request",
            ],
            true,
            "hosting.certificate.issue",
        ),
    ] {
        token.scope = Scope::Functions(masks.into_iter().map(str::to_owned).collect());
        wanted["letsEncrypt"] = json!(lets_encrypt);
        let harness = &stand.harness;
        let reply = harness
            .call_as_principal(&token, INSTALL, wanted.clone())
            .await;
        let refused = reply.error().expect("the token lacks a mask");
        assert_eq!(refused.key, TOKEN_SCOPE, "{refused:?}");
        assert_eq!(refused.params["function"], json!(function));
    }
    for who in [Who::Reseller, Who::A1] {
        let reply = stand.harness.call(who, INSTALL, stand.wanted()).await;
        let refused = reply.error().expect("a refusal");
        assert_eq!(refused.code, ErrorCode::Forbidden);
    }
    assert!(rows(&stand.harness, APPS).await.is_empty());

    let principals = "SELECT principal_json -> 'scope' #>> '{}' FROM task_job WHERE function = 'containers.app.run'";
    stand.install().await;
    stand.stands("running done").await;
    let scope = rows(&stand.harness, principals).await.concat();
    assert!(scope.contains("containers.app.advance"), "{scope}");
    for absent in [
        "*",
        "hosting.certificate",
        "dns.",
        "containers.stack.remove",
    ] {
        assert!(!scope.contains(absent), "{absent} in {scope}");
    }
    stand.harness.finish().await;
}

#[tokio::test]
async fn nothing_is_installed_while_the_websites_or_the_stacks_are_off() {
    let stand = Stand::new().await;
    web_off(&stand.harness).await;
    let refused = stand.refused(stand.wanted()).await;
    assert_eq!(refused.key, COMPONENT_OFF);
    assert_eq!(refused.params["component"], json!("hosting.site"));
    let offered = data(&stand.harness, DEFAULTS, json!({ "app": "gitea" })).await;
    assert_eq!(offered["blockers"][0]["key"], json!(COMPONENT_OFF));

    let off = json!({ "ids": ["containers.stack"], "hide": true });
    data(&stand.harness, crate::OFF, off).await;
    eventually("the component is off", async || {
        let components = stand.harness.registry().components();
        components.off().contains("containers.stack")
    })
    .await;
    let refused = stand.refused(stand.wanted()).await;
    assert_eq!(refused.key, COMPONENT_OFF);
    stand.harness.finish().await;
}

#[tokio::test]
async fn a_failed_pull_names_the_image_that_is_not_on_the_server() {
    let stand = Stand::new().await;
    stand
        .agent
        .answers(PULL, failed("containers.failed.no_image", json!({})));
    let begun = stand.install().await;
    stand
        .fails("setup", "containers.app.error.image_unavailable")
        .await;
    let shown = data(&stand.harness, GET, json!({ "id": begun["id"] })).await;
    let image = "docker.io/gitea/gitea:29.0.0-rootless";
    assert_eq!(shown["error"]["params"], json!({ "image": image }));
    assert!(stand.made().is_empty());
    stand.harness.finish().await;
}

#[tokio::test]
async fn a_failed_pull_keeps_its_words_when_the_images_cannot_be_listed() {
    let stand = Stand::new().await;
    stand
        .agent
        .answers(PULL, failed("containers.failed.no_image", json!({})));
    stand.agent.answers(IMAGES, Answer::Fails("host.error.op"));
    stand.install().await;
    stand.fails("setup", "containers.app.error.setup").await;
    let why = "SELECT error -> 'params' ->> 'why' FROM containers_app";
    assert!(!rows(&stand.harness, why).await[0].is_empty());
    assert!(stand.made().is_empty());
    stand.harness.finish().await;
}
