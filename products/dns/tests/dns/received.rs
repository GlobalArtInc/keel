use std::fs;

use keel::prelude::*;
use keel::sdk::sea_orm::ConnectionTrait;
use keel::sdk::serde_json;
use keel::types::ErrorCode;
use keel_testkit::tokio::io::{AsyncReadExt, AsyncWriteExt};
use keel_testkit::tokio::net::{TcpListener, TcpStream};
use keel_testkit::tokio::time::{Duration as Wait, timeout};
use keel_testkit::{Answer, Harness, Reply, Who, tokio};

use crate::browse::primary as manual;
use crate::replicas::{Copy, replica_by_hand};
use crate::secondary::{Primary, pulled, refused};
use crate::support::{Site, create, data, dns, rows, run_poll, state_becomes};

const RECORDS: &str = "dns.replica.records";
const RECORD_CREATE: &str = "dns.record.create";
const SECONDARY: &str = "ns2.example.net";
const ADDRESS: &str = "198.51.100.7";
const PANEL: &str = "keel-panel.example.net";
const STUB_PATIENCE: Wait = Wait::from_secs(20);

async fn filled(primary: &Primary, name: &str) -> String {
    let zone = primary.zone(Who::A1, name).await;
    for (kind, owner, value) in [
        ("A", "www", "192.0.2.1"),
        ("A", "api", "192.0.2.2"),
        ("AAAA", "www", "2001:db8::1"),
        ("TXT", "www", "hello"),
        ("CNAME", "docs", "www.example.org"),
    ] {
        let created = primary
            .harness
            .call(
                Who::A1,
                RECORD_CREATE,
                json!({ "zone": zone, "type": kind, "name": owner, "value": value }),
            )
            .await;
        data(&created);
    }
    state_becomes(&primary.harness, &zone, "active").await;
    zone
}

fn page(answer: &Answer) -> Value {
    let records = pulled(answer);
    let keys: Vec<&String> = records.as_object().expect("an object").keys().collect();
    assert_eq!(keys, ["records"], "{records}");
    records["records"].clone()
}

async fn asked(primary: &Primary, remote: &crate::secondary::Remote, records: Value) -> Answer {
    primary.pull(remote, json!({ "records": records })).await
}

fn plain(kind: &str, value: &str) -> String {
    let bare = |name: &str| name.trim_end_matches('.').to_owned();
    match kind {
        "NS" | "CNAME" | "MX" | "SRV" | "PTR" => bare(value),
        "SOA" => {
            let mut parts = value.splitn(3, ' ');
            let (mname, rname, numbers) = (
                parts.next().expect("an mname"),
                parts.next().expect("an rname"),
                parts.next().expect("five numbers"),
            );
            format!("{} {} {numbers}", bare(mname), bare(rname))
        }
        _ => value.to_owned(),
    }
}

fn as_shown(row: &Value, zone: &str) -> Value {
    let name = row["name"].as_str().expect("a name");
    let kind = row["type"].as_str().expect("a type");
    json!({
        "host": if name == "@" { zone } else { name },
        "type": kind,
        "value": plain(kind, row["value"].as_str().expect("a value")),
        "ttl": row["ttl"],
    })
}

fn notes_of(reply: &Reply) -> Vec<String> {
    data(reply)["notes"]
        .as_array()
        .expect("notes")
        .iter()
        .map(|note| note.as_str().expect("a note").to_owned())
        .collect()
}

fn as_rendered(row: &Value) -> String {
    let value = row["value"].as_str().expect("a value");
    match row["type"].as_str().expect("a type") {
        "SOA" => {
            let mut parts = value.splitn(3, ' ');
            let (mname, rname, numbers) = (
                parts.next().expect("an mname"),
                parts.next().expect("an rname"),
                parts.next().expect("five numbers"),
            );
            format!("@ IN SOA {mname} {rname} ( {numbers} )")
        }
        "NS" => format!("@ IN NS {value}"),
        kind => format!(
            "{} {} IN {kind} {value}",
            row["name"].as_str().expect("a name"),
            row["ttl"]
        ),
    }
}

async fn snapshot(harness: &Harness) -> Vec<String> {
    let tables = rows(
        harness,
        "SELECT table_name::text FROM information_schema.tables \
         WHERE table_schema = current_schema() AND table_type = 'BASE TABLE' \
         AND table_name LIKE 'dns\\_%' ORDER BY table_name",
    )
    .await;
    assert!(tables.len() > 3, "{tables:?}");
    let mut taken = Vec::new();
    for table in tables {
        let sql = format!(
            "SELECT md5(coalesce(string_agg(t::text, '|' ORDER BY t::text), '')) FROM {table} t"
        );
        taken.push(format!("{table} {}", rows(harness, &sql).await.join("")));
    }
    taken
}

async fn execute(harness: &Harness, sql: &str) {
    harness
        .db()
        .execute_unprepared(sql)
        .await
        .expect("the statement runs");
}

fn error_of(reply: &Reply) -> &keel::types::CallError {
    reply.error().unwrap_or_else(|| panic!("{reply:?}"))
}

#[tokio::test]
async fn the_pull_answers_one_page_of_records_of_a_listed_zone_and_stamps_nothing() {
    let primary = Primary::start().await;
    let remote = primary.pair().await;
    let server = primary.register(&remote, SECONDARY, ADDRESS).await;
    let zone = filled(&primary, "shown.example").await;
    pulled(&primary.pull(&remote, json!({})).await);
    let before = snapshot(&primary.harness).await;
    let seen = rows(
        &primary.harness,
        &format!("SELECT seen_at::text FROM dns_secondary WHERE id = '{server}'"),
    )
    .await;
    assert_ne!(seen, [""]);

    let whole = page(
        &asked(
            &primary,
            &remote,
            json!({ "zone": "shown.example", "page": 1, "pageSize": 200 }),
        )
        .await,
    );
    let serial = rows(
        &primary.harness,
        &format!("SELECT serial::text FROM dns_zone WHERE id = '{zone}'"),
    )
    .await;
    assert_eq!(whole["zone"], "shown.example");
    assert_eq!(whole["serial"].to_string(), serial[0]);
    let data = whole["data"].as_array().expect("rows").clone();
    assert_eq!(whole["total"], json!(data.len()));
    let file = fs::read_to_string(primary.site.zone_file("shown.example")).expect("the zone file");
    let rendered: Vec<&str> = file
        .lines()
        .filter(|line| !line.is_empty() && !line.starts_with("$ORIGIN"))
        .collect();
    assert_eq!(rendered[0], format!("$TTL {}", data[0]["ttl"]));
    let answered: Vec<String> = data.iter().map(as_rendered).collect();
    assert_eq!(answered, rendered[1..]);
    assert_eq!(data[0]["type"], "SOA");
    assert_eq!(data[0]["name"], "@");
    assert!(
        data[1..3]
            .iter()
            .all(|row| row["type"] == "NS" && row["ttl"] == data[0]["ttl"]),
        "{data:?}"
    );
    assert_eq!(data.len(), 1 + 2 + 5);

    let mut paged = Vec::new();
    for number in 1..=4 {
        let one = page(
            &asked(
                &primary,
                &remote,
                json!({ "zone": "shown.example", "page": number, "pageSize": 3 }),
            )
            .await,
        );
        assert_eq!(one["total"], whole["total"]);
        paged.extend(one["data"].as_array().expect("rows").iter().cloned());
    }
    assert_eq!(paged, data);
    let far = page(
        &asked(
            &primary,
            &remote,
            json!({ "zone": "shown.example", "page": u32::MAX, "pageSize": 200 }),
        )
        .await,
    );
    assert_eq!(far["data"], json!([]));
    assert_eq!(far["total"], whole["total"]);

    assert_eq!(snapshot(&primary.harness).await, before);
    primary.finish(vec![remote]).await;
}

#[tokio::test]
async fn the_pull_refuses_records_of_a_zone_not_listed() {
    let primary = Primary::start().await;
    let remote = primary.pair().await;
    let stranger = primary.pair().await;
    let server = primary.register(&remote, SECONDARY, ADDRESS).await;
    primary.zone(Who::A1, "kept.example").await;
    let published = primary.zone(Who::A1, "published.example").await;
    primary
        .execute(&format!(
            "UPDATE dns_zone SET served = false, transfer_serial = serial, state = 'pending' \
             WHERE id = '{published}'"
        ))
        .await;
    let unserved = page(
        &asked(
            &primary,
            &remote,
            json!({ "zone": "published.example", "page": 1, "pageSize": 1 }),
        )
        .await,
    );
    assert_eq!(unserved["serial"], Value::Null, "{unserved}");
    assert_eq!(unserved["data"][0]["type"], "SOA", "{unserved}");
    let held = primary.zone(Who::A1, "held.example").await;
    let gone = primary.zone(Who::A2, "gone.example").await;
    primary
        .execute(&format!(
            "UPDATE dns_zone SET suspended = true WHERE id = '{held}'"
        ))
        .await;
    let deleted = primary
        .harness
        .call(Who::A2, "dns.zone.delete", json!({ "ids": [gone] }))
        .await;
    assert_eq!(data(&deleted)["deleted"], json!(1));
    let kept = page(
        &asked(
            &primary,
            &remote,
            json!({ "zone": "kept.example", "page": 1, "pageSize": 1 }),
        )
        .await,
    );
    assert_eq!(kept["data"].as_array().map(Vec::len), Some(1));

    let mut seen = Vec::new();
    for zone in [
        "absent.example",
        "held.example",
        "gone.example",
        "KEPT.example",
        "kept.example.",
        "kept",
        "*.kept.example",
    ] {
        let answer = asked(
            &primary,
            &remote,
            json!({ "zone": zone, "page": 1, "pageSize": 25 }),
        )
        .await;
        refused(&answer, 404, "dns.secondary.error.zone");
        let mut error = answer.json()["error"].clone();
        error.as_object_mut().map(|error| error.remove("requestId"));
        seen.push(error);
    }
    assert!(seen.windows(2).all(|pair| pair[0] == pair[1]), "{seen:?}");
    assert!(!seen[0].to_string().contains("example"), "{seen:?}");

    let unknown = asked(
        &primary,
        &stranger,
        json!({ "zone": "kept.example", "page": 1, "pageSize": 25 }),
    )
    .await;
    refused(&unknown, 404, "dns.secondary.error.unknown");
    for records in [
        json!({ "zone": "kept.example", "page": 0, "pageSize": 25 }),
        json!({ "zone": "kept.example", "page": 1, "pageSize": 0 }),
        json!({ "zone": "kept.example", "page": 1, "pageSize": 201 }),
        json!({ "zone": "", "page": 1, "pageSize": 25 }),
        json!({ "zone": "x".repeat(254), "page": 1, "pageSize": 25 }),
    ] {
        let answer = asked(&primary, &remote, records.clone()).await;
        assert_eq!(answer.status, 422, "{records}: {}", answer.body);
    }
    primary
        .execute(&format!(
            "UPDATE dns_secondary SET state = 'removing' WHERE id = '{server}'"
        ))
        .await;
    let removing = asked(
        &primary,
        &remote,
        json!({ "zone": "kept.example", "page": 1, "pageSize": 25 }),
    )
    .await;
    refused(&removing, 404, "dns.secondary.error.unknown");
    primary.finish(vec![remote, stranger]).await;
}

#[tokio::test]
async fn a_received_zone_shows_the_records_of_its_primary_page_by_page() {
    let copy = Copy::start().await;
    let zone = filled(&copy.primary, "shown.example").await;
    copy.sync().await;
    let replica = rows(
        copy.secondary(),
        "SELECT id FROM dns_replica WHERE name = 'shown.example'",
    )
    .await
    .remove(0);
    let whole = page(
        &asked(
            &copy.primary,
            &copy.remote,
            json!({ "zone": "shown.example", "page": 1, "pageSize": 200 }),
        )
        .await,
    );
    let shown = async |query: Value| copy.secondary().call(Who::Admin, RECORDS, query).await;

    let mut paged = Vec::new();
    for number in 1..=3 {
        let one = shown(json!({ "page": number, "pageSize": 3, "scope": { "id": replica } })).await;
        assert_eq!(data(&one)["total"], whole["total"]);
        paged.extend(data(&one)["data"].as_array().expect("rows").iter().cloned());
    }
    let expected: Vec<Value> = whole["data"]
        .as_array()
        .expect("rows")
        .iter()
        .map(|row| as_shown(row, "shown.example"))
        .collect();
    assert_eq!(paged, expected);
    assert_eq!(paged[0]["host"], json!("shown.example"));
    assert_eq!(paged[0]["type"], json!("SOA"));
    assert!(
        paged
            .iter()
            .filter(|row| ["SOA", "NS"].contains(&row["type"].as_str().expect("a type")))
            .all(
                |row| !row["value"].as_str().expect("a value").contains(". ")
                    && !row["value"].as_str().expect("a value").ends_with('.')
            )
    );
    let first = shown(json!({ "pageSize": 3, "scope": { "id": replica } })).await;
    assert_eq!(data(&first)["heading"], json!("DNS records: shown.example"));
    let notes = notes_of(&first);
    assert!(notes[0].starts_with("This zone comes from "), "{notes:?}");
    assert!(
        notes
            .iter()
            .any(|note| note.starts_with("Serial on the primary: ")),
        "{notes:?}"
    );

    let filtered = shown(json!({
        "scope": { "id": replica },
        "filters": [{ "key": "type", "op": "eq", "value": "A" }]
    }))
    .await;
    assert_eq!(
        error_of(&filtered).code,
        ErrorCode::Validation,
        "{filtered:?}"
    );
    let sorted =
        shown(json!({ "scope": { "id": replica }, "sort": { "key": "name", "dir": "asc" } })).await;
    assert_eq!(error_of(&sorted).code, ErrorCode::Validation, "{sorted:?}");
    for scope in [
        json!({}),
        json!({ "id": "not an id" }),
        json!({ "id": Id::generate().to_string() }),
        json!({ "id": copy.source }),
    ] {
        let missing = shown(json!({ "scope": scope })).await;
        assert_eq!(error_of(&missing).code, ErrorCode::NotFound, "{missing:?}");
        assert_eq!(
            error_of(&missing).key,
            "keel.error.not_found",
            "{missing:?}"
        );
    }
    let user = copy
        .secondary()
        .call(Who::A1, RECORDS, json!({ "scope": { "id": replica } }))
        .await;
    assert!(user.error().is_some(), "{user:?}");

    let deleted = copy
        .primary
        .harness
        .call(Who::A1, "dns.zone.delete", json!({ "ids": [zone] }))
        .await;
    assert_eq!(data(&deleted)["deleted"], json!(1));
    let refused = shown(json!({ "scope": { "id": replica } })).await;
    assert!(refused.error().is_none(), "{refused:?}");
    assert_eq!(data(&refused)["data"], json!([]));
    assert_eq!(data(&refused)["total"], json!(0));
    let notes = notes_of(&refused);
    assert!(
        notes.iter().any(|note| note.contains("did not answer")),
        "{notes:?}"
    );
    copy.finish().await;
}

async fn older(listener: &TcpListener, primary: &Primary) -> (Value, Value) {
    relay(
        listener,
        primary,
        |params| {
            if let Some(params) = params.as_object_mut() {
                params.remove("records");
            }
        },
        |answered| {
            if let Some(answered) = answered.as_object_mut() {
                answered.remove("panel");
            }
        },
    )
    .await
}

pub(crate) async fn without_waiting(listener: &TcpListener, primary: &Primary) -> (Value, Value) {
    let ask = |params: &mut Value| {
        if let Some(params) = params.as_object_mut() {
            params.remove("wait");
        }
    };
    relay(listener, primary, ask, |_| {}).await
}

async fn relay(
    listener: &TcpListener,
    primary: &Primary,
    ask: impl FnOnce(&mut Value),
    tell: impl FnOnce(&mut Value),
) -> (Value, Value) {
    let taken = Taken::next(listener).await;
    let mut forwarded = taken.sent.clone();
    ask(&mut forwarded);
    let answer = taken.forward(primary, &forwarded).await;
    let mut body = answer.json();
    tell(&mut body["data"]);
    let sent = taken.sent.clone();
    taken.reply(answer.status, &body).await;
    (sent, body["data"].clone())
}

pub(crate) struct Taken {
    socket: TcpStream,
    path: String,
    bearer: String,
    pub(crate) sent: Value,
}

impl Taken {
    pub(crate) async fn next(listener: &TcpListener) -> Self {
        let (mut socket, _) = timeout(STUB_PATIENCE, listener.accept())
            .await
            .expect("the secondary calls the primary")
            .expect("a connection");
        let mut taken = Vec::new();
        let mut buffer = [0_u8; 4096];
        let end = loop {
            let read = socket.read(&mut buffer).await.expect("the request");
            assert_ne!(read, 0, "the request ended early");
            taken.extend_from_slice(&buffer[..read]);
            if let Some(at) = taken.windows(4).position(|window| window == b"\r\n\r\n") {
                break at + 4;
            }
        };
        let head = String::from_utf8(taken[..end].to_vec()).expect("a text head");
        let path = head
            .lines()
            .next()
            .and_then(|line| line.split(' ').nth(1))
            .expect("a path")
            .to_owned();
        let header = |name: &str| {
            head.lines().find_map(|line| {
                let (key, value) = line.split_once(':')?;
                key.eq_ignore_ascii_case(name)
                    .then(|| value.trim().to_owned())
            })
        };
        let length: usize = header("content-length")
            .expect("a sized body")
            .parse()
            .expect("a length");
        while taken.len() < end + length {
            let read = socket.read(&mut buffer).await.expect("the body");
            assert_ne!(read, 0, "the body ended early");
            taken.extend_from_slice(&buffer[..read]);
        }
        Self {
            socket,
            path,
            bearer: header("authorization").expect("a credential"),
            sent: serde_json::from_slice(&taken[end..end + length]).expect("a JSON body"),
        }
    }

    pub(crate) async fn forward(&self, primary: &Primary, params: &Value) -> Answer {
        primary
            .http
            .request(
                "POST",
                &self.path,
                &[
                    ("authorization", self.bearer.as_str()),
                    ("content-type", "application/json"),
                ],
                Some(&params.to_string()),
            )
            .await
    }

    pub(crate) async fn reply(mut self, status: u16, body: &Value) {
        let text = body.to_string();
        let reply = format!(
            "HTTP/1.1 {status} OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{text}",
            text.len()
        );
        self.socket
            .write_all(reply.as_bytes())
            .await
            .expect("the answer");
        self.socket.shutdown().await.expect("the end");
    }
}

#[tokio::test]
async fn an_older_primary_is_reported_and_its_bookkeeping_kept() {
    let copy = Copy::start().await;
    copy.primary.zone(Who::A1, "old.example").await;
    copy.sync().await;
    let secondary = copy.secondary();
    let replica = rows(
        secondary,
        "SELECT id FROM dns_replica WHERE name = 'old.example'",
    )
    .await
    .remove(0);
    execute(
        secondary,
        &format!(
            "UPDATE dns_replica SET behind_since = '2000-01-01T00:00:00Z' WHERE id = '{replica}'"
        ),
    )
    .await;
    copy.primary
        .execute(&format!(
            "UPDATE dns_secondary SET seen_at = NULL, behind = '{{}}' WHERE id = '{}'",
            copy.server
        ))
        .await;
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("a port");
    let port = listener.local_addr().expect("an address").port();
    execute(
        secondary,
        &format!(
            "UPDATE peer_product SET url = 'http://127.0.0.1:{port}' WHERE id = '{}'",
            copy.remote.own
        ),
    )
    .await;
    let kept = "SELECT concat_ws(' ', digest, synced_at::text, failed_at::text, error) \
                FROM dns_primary";
    let before = rows(secondary, kept).await;

    let (shown, (sent, answered)) = tokio::join!(
        secondary.call(Who::Admin, RECORDS, json!({ "scope": { "id": replica } })),
        older(&listener, &copy.primary),
    );
    assert_eq!(data(&shown)["data"], json!([]), "{shown:?}");
    assert_eq!(data(&shown)["total"], json!(0));
    let digest = copy.primary_row("digest").await;
    assert_eq!(
        sent,
        json!({
            "digest": digest,
            "behind": ["old.example"],
            "records": { "zone": "old.example", "page": 1, "pageSize": 25 }
        })
    );
    assert_eq!(answered, json!({ "digest": digest }));
    assert_eq!(
        rows(
            &copy.primary.harness,
            &format!(
                "SELECT (seen_at IS NOT NULL)::text || ' ' || array_to_string(behind, ',') \
                 FROM dns_secondary WHERE id = '{}'",
                copy.server
            ),
        )
        .await,
        ["true old.example"]
    );
    assert_eq!(rows(secondary, kept).await, before);
    copy.finish().await;
}

#[tokio::test]
async fn an_unreachable_primary_leaves_an_empty_page_with_the_reason_in_notes_and_no_secret() {
    let copy = Copy::start().await;
    copy.primary.zone(Who::A1, "far.example").await;
    copy.sync().await;
    let secondary = copy.secondary();
    let replica = rows(secondary, "SELECT id FROM dns_replica")
        .await
        .remove(0);
    let port = {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("a port");
        listener.local_addr().expect("an address").port()
    };
    execute(
        secondary,
        &format!(
            "UPDATE peer_product SET url = 'http://127.0.0.1:{port}' WHERE id = '{}'",
            copy.remote.own
        ),
    )
    .await;

    let failed = secondary
        .call(Who::Admin, RECORDS, json!({ "scope": { "id": replica } }))
        .await;
    assert!(failed.error().is_none(), "{failed:?}");
    assert_eq!(data(&failed)["data"], json!([]));
    let notes = notes_of(&failed);
    let reason = notes
        .iter()
        .find(|note| note.contains("did not answer"))
        .unwrap_or_else(|| panic!("{notes:?}"));
    assert!(
        reason.contains(&format!("http://127.0.0.1:{port}")),
        "{reason}"
    );
    assert!(!format!("{failed:?}").contains(&copy.remote.token));
    copy.finish().await;
}

#[tokio::test]
async fn a_manual_primary_shows_no_records_and_says_why() {
    let site = Site::new();
    let harness = dns(&site).await;
    let source = manual(&harness, "legacy").await;
    let replica = replica_by_hand(&harness, &source, "legacy.example").await;
    let shown = harness
        .call(Who::Admin, RECORDS, json!({ "scope": { "id": replica } }))
        .await;
    assert_eq!(data(&shown)["data"], json!([]), "{shown:?}");
    assert_eq!(data(&shown)["total"], json!(0));
    assert!(
        notes_of(&shown)
            .iter()
            .any(|note| note == "legacy is not a Keel server, so its records are not shown here."),
        "{shown:?}"
    );
    harness.finish().await;
}

#[tokio::test]
async fn the_panel_of_the_primary_replaces_the_label_once_sent() {
    let copy = Copy::boot(
        |builder| builder.module(&keel_system::settings::MODULE),
        |builder| builder,
    )
    .await;
    copy.primary.zone(Who::A1, "named.example").await;
    copy.primary.zone(Who::A1, "zeta.example").await;
    let local = create(copy.secondary(), Who::A2, "zeta.example").await;
    state_becomes(copy.secondary(), &local, "active").await;
    copy.sync().await;
    let label = copy.primary_row("label").await;
    assert_ne!(label, PANEL);
    assert_eq!(copy.primary_row("panel").await, "");
    let digest = copy.primary_row("digest").await;
    let shell = async |value: &str| {
        let set = copy
            .primary
            .harness
            .call(
                Who::Admin,
                "settings.set",
                json!({ "key": "auth.shell_url", "value": value }),
            )
            .await;
        data(&set);
    };
    let sources = async || {
        let browsed = copy
            .secondary()
            .call(Who::Admin, "dns.zone.browse", json!({}))
            .await;
        let listed = copy
            .secondary()
            .call(Who::Admin, "dns.replica.list", json!({}))
            .await;
        [
            data(&browsed)["data"][0]["source"].clone(),
            data(&listed)["data"][0]["label"].clone(),
        ]
    };
    assert_eq!(sources().await, [json!(label), json!(label)]);

    shell(&format!("https://{PANEL}/")).await;
    copy.sync().await;
    assert_eq!(copy.primary_row("panel").await, PANEL);
    assert_eq!(copy.primary_row("digest").await, digest);
    assert_eq!(sources().await, [json!(PANEL), json!(PANEL)]);
    run_poll(copy.secondary()).await;
    assert_eq!(
        rows(
            copy.secondary(),
            "SELECT params_json->>'label' FROM notify_problem \
             WHERE key = 'dns.replica.conflict' AND cleared_at IS NULL",
        )
        .await,
        [PANEL]
    );

    shell("").await;
    copy.sync().await;
    assert_eq!(copy.primary_row("panel").await, "");
    assert_eq!(sources().await, [json!(label), json!(label)]);
    copy.finish().await;
}

pub(crate) async fn relayed_to(copy: &Copy) -> TcpListener {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("a port");
    let port = listener.local_addr().expect("an address").port();
    execute(
        copy.secondary(),
        &format!(
            "UPDATE peer_product SET url = 'http://127.0.0.1:{port}' WHERE id = '{}'",
            copy.remote.own
        ),
    )
    .await;
    listener
}

#[tokio::test]
async fn a_panel_out_of_the_rule_is_taken_as_none_and_the_zones_still_apply() {
    let copy = Copy::start().await;
    copy.primary.zone(Who::A1, "first.example").await;
    copy.sync().await;
    copy.primary.zone(Who::A1, "fresh.example").await;
    let listener = relayed_to(&copy).await;

    tokio::join!(
        copy.sync(),
        relay(
            &listener,
            &copy.primary,
            |_| {},
            |answered| answered["panel"] = json!("Keel-Panel.Example.net"),
        ),
    );
    assert_eq!(
        copy.replicas().await,
        ["first.example active", "fresh.example active"]
    );
    assert_eq!(copy.primary_row("panel").await, "");
    assert_eq!(copy.primary_row("error").await, "");
    copy.finish().await;
}

#[tokio::test]
async fn a_records_answer_out_of_contract_shows_no_row_and_names_the_reason() {
    let copy = Copy::start().await;
    filled(&copy.primary, "shown.example").await;
    copy.sync().await;
    let replica = rows(copy.secondary(), "SELECT id FROM dns_replica")
        .await
        .remove(0);
    let listener = relayed_to(&copy).await;

    let (shown, _) = tokio::join!(
        copy.secondary()
            .call(Who::Admin, RECORDS, json!({ "scope": { "id": replica } })),
        relay(
            &listener,
            &copy.primary,
            |_| {},
            |answered| answered["records"]["data"][0]["value"] = json!("192.0.2.1\u{7}"),
        ),
    );
    let count = shown
        .data()
        .and_then(|page| page["data"].as_array())
        .map_or(0, Vec::len);
    assert_eq!(count, 0, "{shown:?}");
    let said = format!("{shown:?}");
    assert!(
        said.contains("dns.replica.error.records")
            || said.contains("The primary sent records out of contract."),
        "{said}"
    );
    copy.finish().await;
}

#[tokio::test]
async fn the_panel_is_the_host_of_the_shell_url_or_none() {
    let primary = Primary::boot(|builder| builder.module(&keel_system::settings::MODULE)).await;
    let remote = primary.pair().await;
    primary.register(&remote, SECONDARY, ADDRESS).await;
    primary.zone(Who::A1, "named.example").await;
    for (shell, panel) in [
        (format!("https://{PANEL}/"), json!(PANEL)),
        ("https://Keel-Panel.Example.NET/".to_owned(), json!(PANEL)),
        (format!("https://{PANEL}:8443/"), json!(PANEL)),
        (format!("https://admin:hunter2@{PANEL}/"), json!(PANEL)),
        ("https://[::1]:8443/".to_owned(), json!("::1")),
        (format!("https://{PANEL}./"), Value::Null),
        ("https://панель.example/".to_owned(), Value::Null),
        ("https://localhost/".to_owned(), Value::Null),
        (String::new(), Value::Null),
    ] {
        let set = primary
            .harness
            .call(
                Who::Admin,
                "settings.set",
                json!({ "key": "auth.shell_url", "value": shell }),
            )
            .await;
        data(&set);
        let answer = asked(
            &primary,
            &remote,
            json!({ "zone": "named.example", "page": 1, "pageSize": 1 }),
        )
        .await;
        let answered = pulled(&answer);
        assert_eq!(answered["panel"], panel, "{shell}: {answered}");
        assert_eq!(answered["records"]["zone"], "named.example", "{shell}");
        assert!(!answer.body.contains("hunter2"), "{shell}: {}", answer.body);
    }
    primary.finish(vec![remote]).await;
}
