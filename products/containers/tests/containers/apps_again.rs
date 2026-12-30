use keel::prelude::*;
use keel::sdk::chrono::TimeDelta;
use keel::sdk::serde_json;
use keel::sdk::system::SecretCipher;
use keel::types::Scope;
use keel_containers_apps::catalog;
use keel_system::cron::api::Outcome;
use keel_testkit::{Who, tokio};

use crate::apps::{
    APPS, DETAIL, DOMAIN, ENGINE, FAILURE, GET, IMAGE_REMOVE, IMAGES, INSTALL, LIST, MAKE,
    NETWORK_REMOVE, PULL, REMAKE, SITES, STANDING, SWEEP, Stand, TOKEN_SCOPE, VOLUME_CREATE,
    VOLUME_REMOVE, WAIT, detail, ended_with, engine, environment, healthy, site,
};
use crate::publications::{error, finished, on_field, waits, withdrawing};
use crate::support::{Answer, Journal, eventually, polled, ran, rows, running};
use crate::{data, run};

const RETRY: &str = "containers.app.retry";
const REMOVE: &str = "containers.app.remove";
const STACK_REMOVE: &str = "containers.stack.remove";
const OP_RESTART: &str = "containers.restart";
const STACKS: &str = "SELECT id FROM containers_stack";
const FILES: &str = "SELECT file FROM containers_stack";
const PLAIN: &str = "GITEA__server__DISABLE_SSH: \"true\"";
const CHANGED: &str = "GITEA__server__DISABLE_SSH: \"true\"\n      THEME: dark";
const PORTS: &str = r#"ports: ["127.0.0.1:${PORT}:3000""#;
const TOKEN: &str = "GITEA__security__INTERNAL_TOKEN: ${INTERNAL_TOKEN}";
const TASKS: &str = "SELECT state FROM task_job WHERE function = 'containers.app.run'";
const RUN_AGAIN: &str = "UPDATE task_job SET state = 'interrupted', finished_at = NULL WHERE function = 'containers.app.run'";
const SCOPES: &str = "SELECT principal_json -> 'scope' #>> '{}' FROM task_job WHERE function = 'containers.app.run' ORDER BY id DESC LIMIT 1";
const CONSENT: &str =
    "SELECT concat_ws(' ', options -> 'opens', kept_sealed IS NOT NULL) FROM containers_app";
const OUTSIDE: &str = "203.0.113.10 2222";
const BOTH: [&str; 2] = ["gitea_data", "gitea_config"];

pub(super) fn digest() -> String {
    let mut apps = catalog().apps.into_iter();
    let gitea = apps.find(|app| app.id == "gitea");
    let gitea = gitea.expect("the application").compose;
    let (_, rest) = gitea.split_once('@').expect("a digest");
    rest.split_whitespace().next().expect("a digest").to_owned()
}

fn has_the_change(args: &Value) -> bool {
    environment(args).contains(&("THEME".to_owned(), "dark".to_owned()))
}

fn swap(draft: &mut Value, from: &str, to: &str) {
    let file = draft["file"].as_str().expect("the text");
    assert!(file.contains(from), "{from} is not in {file}");
    draft["file"] = json!(file.replacen(from, to, 1));
}

fn with_ports(places: &str) -> String {
    format!("{PORTS}, {places}")
}

fn opens_a_port(draft: &mut Value) {
    swap(draft, PORTS, &with_ports(r#""203.0.113.10:2222:2222""#));
}

fn closes_the_port(draft: &mut Value) {
    swap(draft, &with_ports(r#""203.0.113.10:2222:2222""#), PORTS);
}

fn takes(draft: &mut Value, name: &str, value: &str, secret: bool) {
    let variables = draft["variables"].as_array_mut().expect("a list");
    variables.retain(|one| one["name"] != json!(name));
    variables.push(json!({ "name": name, "value": value, "secret": secret }));
}

fn opened(args: &Value) -> Vec<String> {
    let ports = args["spec"]["ports"].as_array().into_iter().flatten();
    let outside = ports.filter(|port| port["address"] != json!("127.0.0.1"));
    outside
        .map(|port| format!("{} {}", port["address"], port["server_port"]).replace('"', ""))
        .collect()
}

impl Stand {
    async fn stack(&self) -> Value {
        let pick = json!({ "id": rows(&self.harness, STACKS).await[0] });
        data(&self.harness, "containers.stack.get", pick).await
    }

    async fn changes_the_stack(&self) -> String {
        self.saves(|draft| swap(draft, PLAIN, CHANGED)).await
    }

    async fn saves(&self, change: impl FnOnce(&mut Value)) -> String {
        let stack = self.stack().await;
        let given = |list: &str, value: &str| -> Vec<Value> {
            let given = stack[list].as_array().expect("a list").iter();
            given
                .map(|one| {
                    json!({ "name": one["name"], value: one[value], "secret": one["secret"] })
                })
                .collect()
        };
        let mut draft = json!({
            "server": stack["server"], "name": stack["name"], "file": stack["file"],
            "variables": given("variables", "value"), "files": given("files", "content"),
            "stack": stack["id"], "revision": stack["revision"],
        });
        change(&mut draft);
        data(&self.harness, "containers.stack.save", draft.clone()).await;
        draft["file"].as_str().expect("the text").to_owned()
    }

    fn knows_its_address(&self) {
        let here = json!({ "addresses": ["203.0.113.10"] });
        self.agent
            .answers("containers.addresses", Answer::Gives(here));
    }

    async fn applies(&self, change: impl FnOnce(&mut Value)) {
        self.knows_its_address();
        self.saves(change).await;
        self.applies_what_is_saved().await;
        assert_eq!(self.over().await["error"], Value::Null);
    }

    async fn over(&self) -> Value {
        eventually("the stack is at rest", async || {
            self.stack().await["operation"].is_null()
        })
        .await;
        polled(&self.harness).await;
        self.stack().await
    }

    async fn applies_what_is_saved(&self) {
        let pick = json!({ "id": rows(&self.harness, STACKS).await[0] });
        let plan = data(&self.harness, "containers.stack.plan", pick.clone()).await;
        assert!(plan["plan"].is_string(), "{plan}");
        let order = json!({
            "id": pick["id"], "revision": plan["revision"], "plan": plan["plan"], "open": true,
        });
        data(&self.harness, "containers.stack.apply", order).await;
    }

    async fn begins_to_leave(&self) {
        self.remove(false).await;
        withdrawing(&self.harness).await;
        finished(&self.harness).await;
        self.harness.clock().advance(TimeDelta::seconds(60));
    }

    async fn leaves(&self) {
        self.begins_to_leave().await;
        self.stands("kept done").await;
    }

    async fn leaves_halfway(&self) {
        self.world.breaks_off_a_removal(&self.agent);
        self.begins_to_leave().await;
        self.fails_with("failed done", "containers.app.error.removal")
            .await;
        polled(&self.harness).await;
    }

    async fn leaves_at_last(&self) {
        self.remove(false).await;
        self.stands("kept done").await;
    }

    async fn comes_back(&self) -> Value {
        self.leaves().await;
        self.returns().await
    }

    async fn returns(&self) -> Value {
        self.retry().await;
        self.stands("running done").await;
        self.agent.asked(MAKE).pop().expect("the website")
    }

    async fn comes_from_an_older_catalogue(&self) {
        let cipher = self.harness.registry().services().get::<dyn SecretCipher>();
        let cipher = cipher.expect("the cipher");
        let sealed = "SELECT description_sealed FROM containers_app";
        let sealed = rows(&self.harness, sealed).await.remove(0);
        let app = cipher.open(&sealed).expect("the description");
        let mut app: Value = serde_json::from_slice(&app).expect("the description");
        let compose = app["compose"].as_str().expect("the text");
        let compose = compose.replacen(PLAIN, CHANGED, 1);
        app["compose"] = json!(compose);
        let sealed = cipher
            .seal(app.to_string().as_bytes())
            .expect("the description");
        let older =
            format!("UPDATE containers_app SET revision = 0, description_sealed = '{sealed}'");
        run(self.harness.db(), &older).await;
    }

    async fn running(&self) {
        self.install().await;
        self.stands("running done").await;
    }

    async fn id(&self) -> String {
        rows(&self.harness, "SELECT id FROM containers_app")
            .await
            .remove(0)
    }

    async fn pick(&self) -> Value {
        json!({ "id": self.id().await })
    }

    async fn shown(&self) -> Value {
        data(&self.harness, GET, self.pick().await).await
    }

    async fn may(&self) -> [bool; 2] {
        let shown = self.shown().await;
        let listed = data(&self.harness, LIST, json!({})).await["data"][0].clone();
        ["canRetry", "canRemove"].map(|right| {
            assert_eq!(shown[right], listed[right], "{right}");
            shown[right].as_bool().expect("a right")
        })
    }

    async fn retry(&self) -> Value {
        data(&self.harness, RETRY, self.pick().await).await
    }

    async fn removal(&self, takes_data: bool) -> Value {
        let mut wanted = self.pick().await;
        wanted["data"] = json!(takes_data);
        if takes_data {
            wanted["confirm"] = json!(DOMAIN);
        }
        wanted
    }

    async fn remove(&self, takes_data: bool) -> Vec<String> {
        let wanted = self.removal(takes_data).await;
        let begun = data(&self.harness, REMOVE, wanted).await;
        let left = begun["left"].as_array().expect("what is left").iter();
        left.map(|one| format!("{} {}", one["kind"], one["name"]).replace('"', ""))
            .collect()
    }

    async fn website_goes(&self) {
        waits(&self.harness, &self.agent).await;
        finished(&self.harness).await;
        self.harness.clock().advance(TimeDelta::seconds(60));
    }

    async fn kept(&self) {
        self.running().await;
        self.remove(false).await;
        self.website_goes().await;
        self.stands("kept done").await;
    }

    async fn run_again(self) -> Self {
        let stand = self.restarted(async |database, _| {
            let again = format!("{RUN_AGAIN} RETURNING id::text");
            assert!(!database.rows(&again).await.is_empty());
        });
        let stand = stand.await;
        eventually("the old tasks end", async || {
            let states = rows(&stand.harness, TASKS).await;
            states.iter().all(|state| state == "done")
        })
        .await;
        stand
    }

    async fn is_gone(&self) {
        eventually("the application is gone", async || {
            let left = rows(&self.harness, STANDING).await;
            assert!(
                !left.iter().any(|row| row.starts_with("failed")),
                "{left:?}"
            );
            left.is_empty()
        })
        .await;
        assert!(rows(&self.harness, STACKS).await.is_empty());
    }

    async fn fails_with(&self, standing: &str, key: &str) {
        self.stands(standing).await;
        assert_eq!(rows(&self.harness, FAILURE).await, [key]);
    }

    fn asked_for(&self, op: &str) -> Vec<String> {
        let asked = self.agent.asked(op);
        let names = asked.iter().map(|args| args["name"].as_str());
        names.map(|name| name.expect("a name").to_owned()).collect()
    }
}

#[tokio::test]
async fn a_failed_preparation_starts_over_without_its_own_volumes_and_with_its_passwords() {
    let stand = Stand::new().await;
    stand
        .agent
        .answers(DETAIL, detail(ended_with(2), healthy()));
    stand.install().await;
    stand.stands("failed setup").await;
    assert_eq!(stand.world.volumes(), BOTH);
    assert_eq!(stand.may().await, [true, true]);
    let passwords = "SELECT secrets_sealed || admin_sealed FROM containers_app";
    let made = rows(&stand.harness, passwords).await;

    stand
        .agent
        .answers(DETAIL, detail(ended_with(0), healthy()));
    assert_eq!(stand.retry().await["step"], json!("prepare"));
    let scope = rows(&stand.harness, SCOPES).await.concat();
    assert!(scope.contains(VOLUME_REMOVE), "{scope}");
    stand.stands("running done").await;
    assert_eq!(stand.asked_for(VOLUME_REMOVE), BOTH);
    assert_eq!(stand.asked_for(VOLUME_CREATE), [BOTH, BOTH].concat());
    assert_eq!(rows(&stand.harness, passwords).await, made);
    assert_eq!(rows(&stand.harness, STACKS).await.len(), 1);
    assert_eq!(stand.may().await, [false, true]);
    let refused = error(&stand.harness, RETRY, stand.pick().await).await;
    assert_eq!(refused.key, "containers.app.error.not_retried");
    stand.harness.finish().await;
}

#[tokio::test]
async fn a_stack_stopped_by_hand_does_not_prove_a_failed_preparation() {
    let stand = Stand::new().await;
    stand
        .agent
        .answers(DETAIL, detail(ended_with(2), healthy()));
    stand.install().await;
    stand.stands("failed setup").await;
    stand.world.runs("gitea-db", "db");
    polled(&stand.harness).await;
    let stack = json!({ "id": rows(&stand.harness, STACKS).await[0] });
    data(&stand.harness, "containers.stack.stop", stack).await;
    eventually("the stack forgets its failure", async || {
        let stack =
            "SELECT concat_ws(' ', state, error, applied_sealed IS NOT NULL) FROM containers_stack";
        rows(&stand.harness, stack).await == ["stopped t"]
    })
    .await;

    stand.world.has_image(&digest(), &[]);
    stand.retry().await;
    stand
        .fails_with("failed setup", "containers.app.error.setup")
        .await;
    assert_eq!(stand.asked_for(VOLUME_REMOVE), BOTH);
    let web = "gitea-web".to_owned();
    assert!(!stand.made().contains(&web));

    stand
        .agent
        .answers(DETAIL, detail(ended_with(0), healthy()));
    stand.retry().await;
    stand.stands("running done").await;
    assert_eq!(stand.asked_for(VOLUME_REMOVE), [BOTH, BOTH].concat());
    let made = stand.made();
    assert_eq!(made.iter().filter(|name| *name == "gitea-setup").count(), 3);
    assert_eq!(
        made.iter().position(|name| *name == web),
        Some(made.len() - 1)
    );
    stand.harness.finish().await;
}

#[tokio::test]
async fn a_stack_changed_by_hand_in_the_first_phase_is_not_deleted_by_a_retry() {
    let stand = Stand::new().await;
    stand
        .agent
        .answers(DETAIL, detail(ended_with(2), healthy()));
    stand.install().await;
    stand.stands("failed setup").await;
    let changed = stand.changes_the_stack().await;
    for is_set_up in [true, false] {
        let told = format!("UPDATE containers_app SET setup_done = {is_set_up}");
        run(stand.harness.db(), &told).await;
        let refused = error(&stand.harness, RETRY, stand.pick().await).await;
        assert_eq!(refused.key, "containers.app.error.edited");
        assert_eq!(refused.params["name"], json!("gitea"));
    }
    assert_eq!(rows(&stand.harness, STANDING).await, ["failed setup"]);
    assert_eq!(rows(&stand.harness, FILES).await, [changed]);
    assert_eq!(stand.world.volumes(), BOTH);

    stand.remove(true).await;
    stand.is_gone().await;
    assert!(stand.world.volumes().is_empty());
    stand.harness.finish().await;
}

#[tokio::test]
async fn a_stack_changed_by_hand_after_the_first_phase_is_applied_as_it_is() {
    let stand = Stand::new().await;
    let mut ill = healthy();
    ill["health"] = json!("unhealthy");
    stand.agent.answers(DETAIL, detail(ended_with(0), ill));
    stand.install().await;
    stand.stands("failed start").await;
    stand.harness.clock().advance(TimeDelta::seconds(60));
    stand
        .agent
        .answers(DETAIL, detail(ended_with(0), healthy()));
    let changed = stand.changes_the_stack().await;
    stand.retry().await;
    stand.stands("running done").await;
    let remade = stand.agent.asked(REMAKE);
    assert_eq!(remade.len(), 1);
    assert!(has_the_change(&remade[0]));
    assert_eq!(stand.shown().await["changedByHand"], json!(true));

    let ailing = "UPDATE containers_app SET state = 'failed', step = 'start'";
    run(stand.harness.db(), ailing).await;
    stand.retry().await;
    stand.stands("running done").await;
    assert_eq!(rows(&stand.harness, FILES).await, [changed]);
    assert_eq!(stand.shown().await["changedByHand"], json!(true));

    stand.remove(false).await;
    stand.website_goes().await;
    stand.stands("kept done").await;
    stand.retry().await;
    stand.stands("running done").await;
    let back = stand.agent.asked(MAKE).pop().expect("the website");
    assert!(has_the_change(&back));
    assert!(stand.asked_for(VOLUME_REMOVE).is_empty());
    stand.harness.finish().await;
}

#[tokio::test]
async fn a_port_opened_by_hand_is_open_again_only_where_the_applied_text_held_it() {
    let stand = Stand::new().await;
    stand.running().await;
    stand.applies(opens_a_port).await;
    stand
        .saves(|draft| swap(draft, ":2222:2222", ":3333:3333"))
        .await;
    assert_eq!(opened(&stand.comes_back().await), [OUTSIDE]);
    assert_eq!(opened(&stand.comes_back().await), [OUTSIDE]);

    let journal = Journal::of_the_process();
    let id = stand.id().await;
    let why = "what was changed by hand cannot come back";
    let told = || journal.about(&id).contains(why);
    let named = |draft: &mut Value| {
        swap(draft, ":2222:2222", ":${SSH}:2222");
        takes(draft, "SSH", "2222", false);
    };
    stand.applies(named).await;
    assert_eq!(opened(&stand.comes_back().await), [OUTSIDE]);
    assert!(!told());
    stand
        .saves(|draft| takes(draft, "SSH", "4444", false))
        .await;
    assert!(opened(&stand.comes_back().await).is_empty());
    assert!(told());
    stand.harness.finish().await;
}

#[tokio::test]
async fn a_port_closed_by_hand_stays_closed_when_the_change_cannot_be_kept() {
    let stand = Stand::new().await;
    stand.running().await;
    let opens = |draft: &mut Value| {
        opens_a_port(draft);
        swap(draft, PLAIN, CHANGED);
    };
    stand.applies(opens).await;
    let back = stand.comes_back().await;
    assert_eq!(opened(&back), [OUTSIDE]);
    assert!(has_the_change(&back));
    stand
        .applies(|draft| {
            closes_the_port(draft);
            takes(draft, "TOKEN", "a word nobody reads back", true);
        })
        .await;
    stand.leaves().await;
    assert_eq!(rows(&stand.harness, CONSENT).await, ["[] f"]);
    let back = stand.returns().await;
    assert!(opened(&back).is_empty());
    assert!(!has_the_change(&back));

    stand.applies(opens).await;
    assert_eq!(opened(&stand.comes_back().await), [OUTSIDE]);
    let mut ill = healthy();
    ill["health"] = json!("unhealthy");
    stand.agent.answers(DETAIL, detail(ended_with(0), ill));
    stand.saves(closes_the_port).await;
    stand.applies_what_is_saved().await;
    let halfway = stand.over().await;
    assert!(halfway["error"].is_string(), "{halfway}");
    assert_ne!(halfway["appliedFile"], halfway["file"]);
    let well = detail(ended_with(0), healthy());
    stand.agent.answers(DETAIL, well);
    stand.leaves().await;
    assert_eq!(rows(&stand.harness, CONSENT).await, ["[] f"]);
    let back = stand.returns().await;
    assert!(opened(&back).is_empty());
    assert!(!has_the_change(&back));
    stand.harness.finish().await;
}

#[tokio::test]
async fn a_removal_that_goes_on_after_a_failure_keeps_what_the_first_one_kept() {
    let stand = Stand::new().await;
    stand.running().await;
    stand
        .applies(|draft| {
            opens_a_port(draft);
            swap(draft, PLAIN, CHANGED);
        })
        .await;
    stand.leaves_halfway().await;
    let kept = rows(&stand.harness, CONSENT).await;
    stand.leaves_at_last().await;
    assert_eq!(rows(&stand.harness, CONSENT).await, kept);
    let back = stand.returns().await;
    assert_eq!(opened(&back), [OUTSIDE]);
    assert!(has_the_change(&back));

    stand.saves(closes_the_port).await;
    stand.leaves_halfway().await;
    assert_eq!(rows(&stand.harness, CONSENT).await, kept);
    stand.applies_what_is_saved().await;
    assert_eq!(stand.over().await["error"], Value::Null);
    stand.leaves_at_last().await;
    assert_eq!(rows(&stand.harness, CONSENT).await, ["[] t"]);
    let back = stand.returns().await;
    assert!(opened(&back).is_empty());
    assert!(has_the_change(&back));
    stand.harness.finish().await;
}

#[tokio::test]
async fn a_draft_nobody_applied_comes_back_as_it_was_installed() {
    let stand = Stand::new().await;
    stand.running().await;
    stand.knows_its_address();
    let draft = |draft: &mut Value| {
        opens_a_port(draft);
        swap(draft, PLAIN, CHANGED);
    };
    stand.saves(draft).await;
    let forgotten = "UPDATE containers_stack SET applied_sealed = NULL";
    run(stand.harness.db(), forgotten).await;
    let back = stand.comes_back().await;
    assert!(opened(&back).is_empty());
    assert!(!has_the_change(&back));
    stand.harness.finish().await;
}

#[tokio::test]
async fn a_draft_that_took_away_what_the_applied_text_needs_does_not_stop_the_return() {
    let stand = Stand::new().await;
    stand.running().await;
    let before = stand.agent.asked(MAKE).pop().expect("the website");
    let without = |draft: &mut Value, name: &str| {
        let variables = draft["variables"].as_array_mut().expect("a list");
        variables.retain(|one| one["name"] != json!(name));
    };
    stand.applies(|draft| swap(draft, PLAIN, CHANGED)).await;
    stand
        .saves(|draft| {
            swap(draft, TOKEN, "OTHER: light");
            without(draft, "INTERNAL_TOKEN");
        })
        .await;
    let back = stand.comes_back().await;
    assert!(has_the_change(&back));
    let mut same = environment(&back);
    same.retain(|(name, _)| name != "THEME");
    assert_eq!(same, environment(&before));

    let journal = Journal::of_the_process();
    let named = "THEME: ${COLOR}";
    stand
        .applies(|draft| {
            swap(draft, "THEME: dark", named);
            takes(draft, "COLOR", "red", false);
        })
        .await;
    stand
        .saves(|draft| {
            swap(draft, named, "THEME: light");
            without(draft, "COLOR");
        })
        .await;
    let back = stand.comes_back().await;
    assert_eq!(environment(&back), environment(&before));
    let told = journal.about(&stand.id().await);
    assert!(told.contains("containers.compose.unknown_variable"));
    stand.harness.finish().await;
}

#[tokio::test]
async fn a_variable_that_became_a_secret_does_not_come_back_with_its_old_value() {
    let stand = Stand::new().await;
    stand.running().await;
    let before = stand.agent.asked(MAKE).pop().expect("the website");
    let named = format!("{PLAIN}\n      THEME: ${{COLOR}}");
    stand
        .applies(|draft| {
            swap(draft, PLAIN, &named);
            takes(draft, "COLOR", "dark", false);
        })
        .await;
    assert!(has_the_change(&stand.comes_back().await));
    stand
        .applies(|draft| takes(draft, "COLOR", "a word nobody reads back", true))
        .await;
    let back = stand.comes_back().await;
    assert_eq!(environment(&back), environment(&before));
    stand.harness.finish().await;
}

#[tokio::test]
async fn a_newer_catalogue_changes_nothing_for_what_is_installed() {
    let stand = Stand::new().await;
    stand
        .agent
        .answers(DETAIL, detail(ended_with(2), healthy()));
    stand.install().await;
    stand.stands("failed setup").await;
    stand.comes_from_an_older_catalogue().await;
    stand
        .agent
        .answers(DETAIL, detail(ended_with(0), healthy()));
    stand.retry().await;
    stand.stands("running done").await;
    let before = stand.agent.asked(MAKE).pop().expect("the website");
    assert!(has_the_change(&before));

    stand.remove(false).await;
    stand.website_goes().await;
    stand.stands("kept done").await;
    assert_eq!(stand.may().await, [true, true]);
    stand.retry().await;
    stand.stands("running done").await;
    let after = stand.agent.asked(MAKE).pop().expect("the website");
    assert_eq!(environment(&after), environment(&before));
    stand.harness.finish().await;
}

#[tokio::test]
async fn a_volume_put_in_the_place_of_its_own_is_neither_removed_nor_used() {
    let stand = Stand::new().await;
    stand
        .agent
        .answers(DETAIL, detail(ended_with(2), healthy()));
    stand.install().await;
    stand.stands("failed setup").await;
    stand.world.put("gitea_data", true);
    stand.world.put("gitea_config", false);
    let made = stand.made().len();
    stand.retry().await;
    stand
        .fails_with("failed prepare", "containers.app.error.volume")
        .await;
    assert!(stand.asked_for(VOLUME_REMOVE).is_empty());
    assert_eq!(stand.world.volumes(), BOTH);
    assert_eq!(stand.made().len(), made);

    let left = stand.remove(true).await;
    assert!(left.is_empty(), "{left:?}");
    stand.is_gone().await;
    assert!(stand.asked_for(VOLUME_REMOVE).is_empty());
    assert_eq!(stand.world.volumes(), BOTH);
    stand.harness.finish().await;
}

#[tokio::test]
async fn a_finished_preparation_is_never_repeated_even_when_its_end_was_not_seen() {
    let stand = Stand::new().await;
    stand.agent.answers(PULL, running());
    stand.agent.answers(WAIT, running());
    let begun = stand.install().await;
    stand.waits_for(WAIT).await;
    let task = json!({ "id": begun["task"]["id"] });
    data(&stand.harness, "task.cancel", task).await;
    stand
        .fails_with("failed setup", "containers.app.error.cancelled")
        .await;
    stand.pulls();
    stand.retry().await;
    stand.stands("running done").await;
    assert!(stand.asked_for(VOLUME_REMOVE).is_empty());
    let made = stand.made();
    let setups = made.iter().filter(|name| *name == "gitea-setup");
    assert_eq!(setups.count(), 1);
    stand.harness.finish().await;
}

#[tokio::test]
async fn a_failed_start_and_a_failed_publication_are_repeated_from_where_they_stopped() {
    let stand = Stand::new().await;
    let mut ill = healthy();
    ill["health"] = json!("unhealthy");
    stand.agent.answers(DETAIL, detail(ended_with(0), ill));
    stand.install().await;
    stand.stands("failed start").await;
    stand.harness.clock().advance(TimeDelta::seconds(60));
    stand
        .agent
        .answers(DETAIL, detail(ended_with(0), healthy()));
    site(&stand, DOMAIN, "[]").await;
    assert_eq!(stand.retry().await["step"], json!("setup"));
    stand
        .fails_with("failed publish", "hosting.site.error.exists")
        .await;

    run(stand.harness.db(), "DELETE FROM hosting_site").await;
    let made = stand.made();
    assert_eq!(stand.retry().await["step"], json!("publish"));
    stand.stands("running done").await;
    assert_eq!(stand.made(), made);
    assert_eq!(made.iter().filter(|name| *name == "gitea-setup").count(), 1);
    assert_eq!(rows(&stand.harness, SITES).await.len(), 1);

    let ailing = "UPDATE containers_app SET state = 'failed', step = 'start'";
    run(stand.harness.db(), ailing).await;
    stand.retry().await;
    stand.stands("running done").await;
    assert_eq!(stand.agent.asked(OP_RESTART).len(), 1);
    assert!(stand.asked_for(VOLUME_REMOVE).is_empty());
    assert_eq!(stand.asked_for(VOLUME_CREATE), BOTH);
    stand.harness.finish().await;
}

#[tokio::test]
async fn an_application_removed_without_its_data_comes_back_to_the_same_volumes() {
    let stand = Stand::new().await;
    stand.running().await;
    let sealed = "SELECT secrets_sealed FROM containers_app";
    let secrets = rows(&stand.harness, sealed).await;
    let before = stand.agent.asked(MAKE).pop().expect("the website");
    let left = stand.remove(false).await;
    let image = "image docker.io/gitea/gitea:29.0.0-rootless";
    assert_eq!(left, ["volume gitea_config", "volume gitea_data", image]);
    let refused = error(&stand.harness, REMOVE, stand.removal(false).await).await;
    assert_eq!(refused.key, "containers.app.error.underway");
    let refused = error(&stand.harness, RETRY, stand.pick().await).await;
    assert_eq!(refused.key, "containers.app.error.underway");
    stand.website_goes().await;
    stand.stands("kept done").await;
    assert_eq!(stand.world.volumes(), BOTH);
    assert_eq!(stand.agent.asked(NETWORK_REMOVE).len(), 1);
    assert!(rows(&stand.harness, STACKS).await.is_empty());
    assert!(rows(&stand.harness, SITES).await.is_empty());
    assert_eq!(rows(&stand.harness, sealed).await, secrets);
    assert_eq!(stand.may().await, [true, true]);
    assert_eq!(stand.shown().await["volumes"], json!(BOTH));
    let refused = error(&stand.harness, REMOVE, stand.removal(false).await).await;
    assert_eq!(refused.key, "containers.app.error.kept_already");

    stand.retry().await;
    stand.stands("running done").await;
    let after = stand.agent.asked(MAKE).pop().expect("the website");
    assert_eq!(environment(&after), environment(&before));
    assert_eq!(stand.made().len(), 5);
    assert_eq!(stand.asked_for(VOLUME_CREATE), BOTH);
    assert!(stand.asked_for(VOLUME_REMOVE).is_empty());
    assert_eq!(rows(&stand.harness, SITES).await.len(), 1);
    assert_eq!(stand.shown().await["changedByHand"], json!(false));
    stand.harness.finish().await;
}

#[tokio::test]
async fn nothing_comes_back_on_an_old_engine_to_a_taken_domain_or_without_its_data() {
    let stand = Stand::new().await;
    stand.kept().await;
    let stand = stand.run_again().await;
    assert_eq!(rows(&stand.harness, STANDING).await, ["kept done"]);
    assert_eq!(stand.world.volumes(), BOTH);
    stand.agent.answers(ENGINE, engine("20.10.24", false));
    let refused = error(&stand.harness, RETRY, stand.pick().await).await;
    assert_eq!(refused.key, "containers.app.error.engine_old");
    assert_eq!(rows(&stand.harness, STANDING).await, ["kept done"]);
    stand.agent.answers(ENGINE, engine("29.1.3", false));
    run(stand.harness.db(), "DELETE FROM hosting_site").await;
    site(&stand, DOMAIN, "[]").await;
    let refused = on_field(&stand.harness, RETRY, stand.pick().await).await;
    let taken = "containers.app.error.domain_taken";
    assert_eq!(refused, ("domain".to_owned(), taken.to_owned()));
    run(stand.harness.db(), "DELETE FROM hosting_site").await;

    let made = stand.made().len();
    let options = "SELECT options::text FROM containers_app";
    let options = rows(&stand.harness, options).await.remove(0);
    let forgotten = "UPDATE containers_app SET options = jsonb_set(options, '{volumes}', '[]')";
    run(stand.harness.db(), forgotten).await;
    stand.retry().await;
    stand
        .fails_with("failed setup", "containers.app.error.volume_gone")
        .await;
    let known = format!("UPDATE containers_app SET options = '{options}'");
    run(stand.harness.db(), &known).await;

    stand.world.put("gitea_data", true);
    stand.retry().await;
    stand
        .fails_with("failed setup", "containers.app.error.volume_gone")
        .await;
    assert_eq!(stand.made().len(), made);
    assert_eq!(stand.may().await, [true, true]);

    let left = stand.remove(true).await;
    assert_eq!(left, ["volume gitea_data"]);
    stand.is_gone().await;
    assert_eq!(stand.asked_for(VOLUME_REMOVE), ["gitea_config"]);
    assert_eq!(stand.world.volumes(), ["gitea_data"]);
    stand.harness.finish().await;
}

#[tokio::test]
async fn the_data_go_only_when_the_domain_is_typed_and_take_the_image_with_them() {
    let stand = Stand::new().await;
    stand.world.has_image(&digest(), &[]);
    stand.running().await;
    for confirm in [Value::Null, json!("other.example")] {
        let mut wanted = stand.removal(true).await;
        wanted["confirm"] = confirm;
        let refused = on_field(&stand.harness, REMOVE, wanted).await;
        let wrong = "containers.app.error.confirm";
        assert_eq!(refused, ("confirm".to_owned(), wrong.to_owned()));
    }
    let left = stand.remove(true).await;
    assert!(left.is_empty(), "{left:?}");
    stand.website_goes().await;
    stand.is_gone().await;
    assert_eq!(stand.asked_for(VOLUME_REMOVE), BOTH);
    assert!(stand.world.volumes().is_empty());
    eventually("the image goes", async || {
        stand.agent.asked(IMAGE_REMOVE).len() == 1
    })
    .await;
    stand.harness.finish().await;
}

#[tokio::test]
async fn nothing_comes_back_after_a_removal_with_the_data_that_found_none_of_them() {
    let stand = Stand::new().await;
    stand.running().await;
    stand.world.put("gitea_data", true);
    stand.world.put("gitea_config", false);
    stand.remove(true).await;
    stand.agent.answers(IMAGES, Answer::Fails("host.error.op"));
    stand.website_goes().await;
    stand.stands("failed done").await;
    assert_eq!(stand.world.volumes(), BOTH);
    stand.agent.answers(IMAGES, Answer::Gives(json!([])));

    stand.remove(false).await;
    stand.stands("kept done").await;
    assert_eq!(stand.may().await, [false, true]);
    let refused = error(&stand.harness, RETRY, stand.pick().await).await;
    assert_eq!(refused.key, "containers.app.error.not_retried");
    stand.harness.finish().await;
}

#[tokio::test]
async fn what_others_need_or_made_stays_and_is_named() {
    let stand = Stand::new().await;
    stand.world.has_image(&digest(), &["code"]);
    stand.running().await;
    stand.world.put("gitea_data", false);
    let recorded = "UPDATE containers_app SET options = jsonb_set(options, '{dnsRecord}', 'true')";
    run(stand.harness.db(), recorded).await;
    let left = stand.remove(true).await;
    let image = "image docker.io/gitea/gitea:29.0.0-rootless";
    assert_eq!(left, ["volume gitea_data", image, "dns_record git.example"]);
    stand.website_goes().await;
    stand.is_gone().await;
    assert_eq!(stand.asked_for(VOLUME_REMOVE), ["gitea_config"]);
    assert_eq!(stand.world.volumes(), ["gitea_data"]);
    assert!(stand.agent.asked(IMAGE_REMOVE).is_empty());
    stand.harness.finish().await;
}

#[tokio::test]
async fn a_removal_goes_on_after_a_restart_from_every_step() {
    let stand = Stand::new().await;
    stand.world.has_image(&digest(), &[]);
    stand.world.put("other_data", true);
    stand.running().await;
    stand.remove(true).await;
    waits(&stand.harness, &stand.agent).await;
    let stand = stand
        .restarted(async |database, _| {
            assert_eq!(database.rows(STANDING).await, ["removing done"]);
        })
        .await;
    stand.website_goes().await;
    stand.waits_for(VOLUME_REMOVE).await;
    let stand = stand.restarted(async |_, _| {}).await;
    eventually("the second volume goes", async || {
        stand.asked_for(VOLUME_REMOVE).contains(&BOTH[1].to_owned())
    })
    .await;
    let stand = stand.restarted(async |_, _| {}).await;
    stand.is_gone().await;
    assert_eq!(stand.world.volumes(), ["other_data"]);

    let stand = stand.run_again().await;
    assert_eq!(stand.world.volumes(), ["other_data"]);
    stand.harness.finish().await;
}

#[tokio::test]
async fn a_cancelled_or_lost_removal_is_told_and_only_a_removal_can_follow() {
    let stand = Stand::new().await;
    stand.running().await;
    let begun = data(&stand.harness, REMOVE, stand.removal(false).await).await;
    waits(&stand.harness, &stand.agent).await;
    let task = json!({ "id": begun["task"]["id"] });
    data(&stand.harness, "task.cancel", task).await;
    stand
        .fails_with("failed done", "containers.app.error.removal_cancelled")
        .await;
    run(
        stand.harness.db(),
        "UPDATE containers_app SET state = 'removing', error = NULL",
    )
    .await;
    let swept = ran(&stand.harness, SWEEP).await;
    assert!(matches!(swept, Outcome::Ok), "{swept:?}");
    stand
        .fails_with("failed done", "containers.app.error.removal_broken_off")
        .await;
    assert_eq!(stand.may().await, [false, true]);
    let refused = error(&stand.harness, RETRY, stand.pick().await).await;
    assert_eq!(refused.key, "containers.app.error.not_retried");

    stand.remove(false).await;
    stand.website_goes().await;
    stand.stands("kept done").await;
    assert_eq!(stand.world.volumes(), BOTH);
    stand.harness.finish().await;
}

#[tokio::test]
async fn the_stack_of_an_application_is_removed_only_with_the_application() {
    let stand = Stand::new().await;
    stand.running().await;
    let stack = rows(&stand.harness, STACKS).await.remove(0);
    for (function, wanted) in [
        (STACK_REMOVE, json!({ "id": stack, "unpublish": true })),
        ("containers.stack.delete", json!({ "id": stack })),
    ] {
        let refused = error(&stand.harness, function, wanted).await;
        assert_eq!(refused.key, "containers.app.error.belongs", "{function}");
        assert_eq!(refused.params["name"], json!("gitea"));
    }
    assert_eq!(rows(&stand.harness, SITES).await.len(), 1);
    stand.harness.finish().await;
}

#[tokio::test]
async fn an_installation_underway_is_neither_removed_nor_repeated() {
    let stand = Stand::new().await;
    stand.agent.answers(PULL, running());
    stand.agent.answers(WAIT, running());
    stand.install().await;
    stand.waits_for(WAIT).await;
    assert_eq!(stand.may().await, [false, false]);
    for (function, wanted) in [
        (REMOVE, stand.removal(true).await),
        (RETRY, stand.pick().await),
    ] {
        let refused = error(&stand.harness, function, wanted).await;
        assert_eq!(refused.key, "containers.app.error.underway", "{function}");
    }
    stand.harness.finish().await;
}

#[tokio::test]
async fn a_token_removes_only_with_every_function_the_removal_calls() {
    let stand = Stand::new().await;
    stand.running().await;
    let mut token = stand.harness.principal(Who::Admin).clone();
    for (masks, takes_data, function) in [
        (vec!["containers.app.*"], false, "containers.stack.get"),
        (vec!["containers.*"], false, "hosting.site.unpublish"),
        (
            vec![
                "containers.app.*",
                "containers.stack.*",
                "containers.publication.*",
                "hosting.*",
            ],
            true,
            "containers.volume.list",
        ),
    ] {
        token.scope = Scope::Functions(masks.into_iter().map(str::to_owned).collect());
        let wanted = stand.removal(takes_data).await;
        let harness = &stand.harness;
        let reply = harness.call_as_principal(&token, REMOVE, wanted).await;
        let refused = reply.error().expect("the token lacks a mask");
        assert_eq!(refused.key, TOKEN_SCOPE, "{refused:?}");
        assert_eq!(refused.params["function"], json!(function));
    }
    stand.stands("running done").await;
    stand.remove(false).await;
    let scope = rows(&stand.harness, SCOPES).await.concat();
    assert!(scope.contains(STACK_REMOVE), "{scope}");
    for absent in ["*", "containers.volume", "containers.image", INSTALL] {
        assert!(!scope.contains(absent), "{absent} in {scope}");
    }
    assert_eq!(rows(&stand.harness, APPS).await, ["gitea"]);
    stand.harness.finish().await;
}
