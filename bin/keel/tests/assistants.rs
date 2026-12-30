#![cfg(all(
    feature = "access",
    feature = "cluster",
    feature = "containers",
    feature = "demo",
    feature = "dns",
    feature = "kube",
    feature = "panel"
))]

use std::collections::BTreeSet;
use std::path::Path;

use keel::types::{AssistantRight, ErrorCode, Kind, X_KEEL};
use keel_testkit::{Builder, Harness, Who, tokio};
use serde_json::{Value, json};

const GIVEN: [&str; 66] = [
    "backup.create change",
    "backup.list read",
    "backup.schedule.get read",
    "containers.container.list read",
    "containers.container.restart change",
    "containers.container.start change",
    "containers.container.stop change",
    "containers.image.list read",
    "containers.network.list read",
    "containers.publication.get read",
    "containers.server.list read",
    "containers.stack.list read",
    "containers.volume.list read",
    "dns.primary.list read",
    "dns.record.create change",
    "dns.record.delete remove",
    "dns.record.edit change",
    "dns.record.get read",
    "dns.record.list read",
    "dns.replica.list read",
    "dns.report.zones read",
    "dns.secondary.list read",
    "dns.template.get read",
    "dns.template.list read",
    "dns.zone.create change",
    "dns.zone.dnssec.get read",
    "dns.zone.edit change",
    "dns.zone.get read",
    "dns.zone.list read",
    "host.address.get read",
    "host.address.list read",
    "host.system.get read",
    "host.system.summary read",
    "hosting.backup.database.list read",
    "hosting.backup.list read",
    "hosting.backup.schedule.list read",
    "hosting.certificate.list read",
    "hosting.database.list read",
    "hosting.database.server.list read",
    "hosting.database.user.list read",
    "hosting.ftp.list read",
    "hosting.mail.domain.list read",
    "hosting.mail.mailbox.get read",
    "hosting.mail.mailbox.list read",
    "hosting.schedule.list read",
    "hosting.schedule.run.list read",
    "hosting.service.list read",
    "hosting.service.restart change",
    "hosting.service.software read",
    "hosting.site.get read",
    "hosting.site.list read",
    "hosting.user.get read",
    "hosting.user.list read",
    "keel.account.get read",
    "keel.account.list read",
    "keel.component.list read",
    "keel.doctor.run read",
    "keel.limit.get read",
    "keel.principal.get read",
    "keel.principal.list read",
    "keel.product.list read",
    "notify.problem.get read",
    "notify.problem.list read",
    "stats.keys read",
    "stats.series read",
    "task.list read",
];
const STEPS: [&str; 3] = [
    "containers.container.operation.close",
    "containers.container.operation.run",
    "containers.container.polled",
];
const NOT_SECRET: &[&str] = &[];
const SECRET_WORDS: [&str; 5] = ["password", "secret", "token", "privatekey", "passphrase"];
const MAX_DEPTH: usize = 32;
const TOKEN_SCOPE: &str = "keel.error.token_scope";

fn composed(transfer: &Path) -> Builder {
    Harness::new()
        .module(&keel_system::auth::MODULE)
        .module(&keel_system::settings::MODULE)
        .module(&keel_system::audit::MODULE)
        .module(&keel_system::tasks::MODULE)
        .module(&keel_system::cron::MODULE)
        .module(&keel_system::notify::MODULE)
        .module(&keel_system::webhooks::MODULE)
        .module(&keel_system::update::MODULE)
        .module(&keel_system::backup::MODULE)
        .module(&keel_system::peers::MODULE)
        .module(&keel_system::svc::MODULE)
        .module(&keel_system::stats::MODULE)
        .module(&keel_system::cluster::MODULE)
        .module(&keel_system::cluster::LINKS)
        .product(&keel_demo::MANIFEST)
        .product(&keel_dns::MANIFEST)
        .product(&keel_kube::MANIFEST)
        .product(&keel_panel::MANIFEST)
        .product(&keel_containers::MANIFEST)
        .section("hosting", json!({ "transfer_dir": transfer }))
        .section("cluster", json!({ "listen": "127.0.0.1:0" }))
}

fn named_like_a_secret(name: &str) -> bool {
    let plain: String = name.chars().filter(char::is_ascii_alphanumeric).collect();
    let plain = plain.to_ascii_lowercase();
    SECRET_WORDS.iter().any(|word| plain.contains(word))
}

fn may_tell_a_string(schema: &Value, root: &Value, depth: usize) -> bool {
    if depth > MAX_DEPTH {
        return true;
    }
    let Some(schema) = schema.as_object() else {
        return false;
    };
    if schema
        .get(X_KEEL)
        .is_some_and(|attrs| attrs["secret"] == true)
    {
        return false;
    }
    let is_string = match schema.get("type") {
        Some(Value::String(one)) => one == "string",
        Some(Value::Array(many)) => many.iter().any(|one| one == "string"),
        _ => false,
    };
    if is_string {
        return true;
    }
    if let Some(reference) = schema.get("$ref").and_then(Value::as_str) {
        return reference
            .strip_prefix('#')
            .and_then(|pointer| root.pointer(pointer))
            .is_none_or(|target| may_tell_a_string(target, root, depth + 1));
    }
    let branches = ["allOf", "anyOf", "oneOf", "prefixItems"]
        .into_iter()
        .filter_map(|key| schema.get(key).and_then(Value::as_array))
        .flatten();
    let nested = ["items", "additionalProperties"]
        .into_iter()
        .filter_map(|key| schema.get(key));
    branches
        .chain(nested)
        .any(|one| may_tell_a_string(one, root, depth + 1))
}

fn told_secrets(node: &Value, root: &Value, found: &mut BTreeSet<String>) {
    match node {
        Value::Object(node) => {
            if let Some(Value::Object(members)) = node.get("properties") {
                for (name, member) in members {
                    if named_like_a_secret(name) && may_tell_a_string(member, root, 0) {
                        found.insert(name.clone());
                    }
                }
            }
            for nested in node.values() {
                told_secrets(nested, root, found);
            }
        }
        Value::Array(nodes) => {
            for nested in nodes {
                told_secrets(nested, root, found);
            }
        }
        _ => {}
    }
}

fn secrets_of(schema: &Value) -> Vec<String> {
    let mut found = BTreeSet::new();
    told_secrets(schema, schema, &mut found);
    found.into_iter().collect()
}

#[test]
fn a_member_named_like_a_secret_is_found_unless_it_is_marked_or_holds_no_text() {
    let schema = json!({
        "properties": {
            "data": { "type": "array", "items": { "$ref": "#/$defs/Row" } },
        },
        "$defs": {
            "Row": {
                "properties": {
                    "apiToken": { "type": ["string", "null"] },
                    "private_key": { "anyOf": [{ "$ref": "#/$defs/Pem" }, { "type": "null" }] },
                    "passphrase": { "type": "string", "x-keel": { "secret": true } },
                    "hasPassword": { "type": "boolean" },
                    "name": { "type": "string" },
                },
            },
            "Pem": { "type": "string" },
        },
    });
    assert_eq!(secrets_of(&schema), ["apiToken", "private_key"]);
}

#[tokio::test]
async fn assistants_are_given_these_functions_alone_and_none_of_them_tells_a_secret() {
    let transfer = tempfile::tempdir().expect("a transfer directory");
    let harness = composed(transfer.path()).boot().await;
    let mut given = Vec::new();
    let mut steps = Vec::new();
    let mut telling = Vec::new();
    for function in harness.registry().functions() {
        if function.def().is_assistant_step() {
            steps.push(function.name().to_owned());
        }
        let Some(right) = function.def().assistant() else {
            continue;
        };
        let right = json!(right);
        let right = right.as_str().expect("a right is a word");
        given.push(format!("{} {right}", function.name()));
        for member in secrets_of(function.descriptor().result.as_value()) {
            telling.push(format!("{} {member}", function.name()));
        }
    }
    telling.retain(|one| !NOT_SECRET.contains(&one.as_str()));
    assert_eq!(given, GIVEN);
    assert_eq!(steps, STEPS);
    assert_eq!(telling, Vec::<String>::new());
    harness.finish().await;
}

#[tokio::test]
async fn every_function_given_to_assistants_answers_a_token_with_its_right_and_no_other() {
    let transfer = tempfile::tempdir().expect("a transfer directory");
    let harness = composed(transfer.path()).boot().await;
    let reading = harness.assistant(Who::Owner, &[]);
    let changing = harness.assistant(Who::Owner, &[AssistantRight::Change]);
    let removing = harness.assistant(Who::Owner, &[AssistantRight::Remove]);
    let mut failed = Vec::new();
    for given in GIVEN {
        let (name, right) = given.split_once(' ').expect("a name and a right");
        let function = harness.registry().function(name).expect(name);
        let params = match function.def().kind() {
            Kind::List => json!({ "pageSize": 1 }),
            _ => json!({}),
        };
        let (held, lacking) = match right {
            "change" => (&changing, vec![&reading, &removing]),
            "remove" => (&removing, vec![&reading, &changing]),
            _ => (&reading, Vec::new()),
        };
        let reply = harness.call_as_principal(held, name, params.clone()).await;
        if let Some(error) = reply.error()
            && (error.key == TOKEN_SCOPE || error.code == ErrorCode::Internal)
        {
            failed.push(format!("{name}: {error:?}"));
        }
        for assistant in lacking {
            let reply = harness
                .call_as_principal(assistant, name, params.clone())
                .await;
            if reply.error().is_none_or(|error| error.key != TOKEN_SCOPE) {
                failed.push(format!("{name} without the right: {:?}", reply.error()));
            }
        }
    }
    assert_eq!(failed, Vec::<String>::new());
    harness.finish().await;
}
