use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt};

use keel::prelude::*;
use keel::sdk::chrono::Duration;
use keel::sdk::serde_json;
use keel::types::{ErrorCode, Scope, Via};
use keel_system::cron::api::Outcome;
use keel_testkit::license::Issuer;
use keel_testkit::{Builder, Harness, Reply, Who, tokio};

use crate::secondary::{
    Primary, Remote, carried, count, expiring, field_error, plain, problems, read_only, secret_of,
    unlicensed,
};
use crate::support::{
    Site, composed, create, data, eventually, job_ends, peered, rows, run_job, serving_as,
    state_becomes,
};

pub(crate) const SYNC: &str = "dns.primary.sync";
pub(crate) const CREATE: &str = "dns.primary.create";
const EDIT: &str = "dns.primary.edit";
const GET: &str = "dns.primary.get";
const DELETE: &str = "dns.primary.delete";
const APPLY: &str = "dns.primary.apply";
pub(crate) const REPLICA_CREATE: &str = "dns.replica.create";
const REPLICA_DELETE: &str = "dns.replica.delete";
const SECONDARY: &str = "ns2.example.net";
const NOTIFIED: &str = "198.51.100.7";
const TRANSFER: &str = "192.0.2.10";
pub(crate) const MANUAL: &str = "192.0.2.53";
pub(crate) const SECRET: &str = "BwgJCgsMDQ4PEBESExQVFhcYGRobHB0eHyAhIiMkJSYnKCkqKywtLi8wMTIzNDU2";
const SHORT: &str = "c2hvcnQ=";
const ADD: &str = "dns.primary.add";
const TICK: &str = "dns.secondary.tick";
const FAILED: &str = "dns.primary.failed";

struct Join {
    primary: Primary,
    secondary: Harness,
    _site: Site,
}

impl Join {
    async fn start() -> Self {
        Self::boot(|builder| builder).await
    }

    async fn boot(extra: impl FnOnce(Builder) -> Builder) -> Self {
        let primary = Primary::start().await;
        let site = Site::new();
        let secondary = extra(peered(serving_as(&site, SECONDARY)))
            .module(&keel_system::settings::MODULE)
            .boot()
            .await;
        data(
            &secondary
                .call(
                    Who::Admin,
                    "settings.set",
                    json!({ "key": "auth.shell_url", "value": format!("https://{NOTIFIED}:8443") }),
                )
                .await,
        );
        Self {
            primary,
            secondary,
            _site: site,
        }
    }

    async fn add(&self, params: Value) -> Reply {
        let mut params = params;
        params["url"] = json!(self.primary.http.url(""));
        self.secondary.call(Who::Admin, ADD, params).await
    }

    async fn added(&self, code: &str) -> String {
        let added = self
            .add(json!({ "code": code, "addresses": [TRANSFER] }))
            .await;
        data(&added)["id"].as_str().expect("an id").to_owned()
    }

    async fn error(&self, source: &str) -> String {
        primary_column(&self.secondary, source, "error").await
    }

    async fn finish(self) {
        self.secondary.finish().await;
        self.primary.finish(vec![]).await;
    }
}

pub(crate) struct Copy {
    pub(crate) primary: Primary,
    pub(crate) remote: Remote,
    pub(crate) site: Site,
    pub(crate) source: String,
    pub(crate) server: String,
}

impl Copy {
    pub(crate) async fn start() -> Self {
        Self::boot(|builder| builder, |builder| builder).await
    }

    pub(crate) async fn boot(
        primary: impl FnOnce(Builder) -> Builder,
        secondary: impl FnOnce(Builder) -> Builder,
    ) -> Self {
        let primary = Primary::boot(primary).await;
        let site = Site::new();
        let remote = primary
            .pair_with(secondary(peered(serving_as(&site, SECONDARY))))
            .await;
        let server = primary.register(&remote, SECONDARY, NOTIFIED).await;
        let created = remote
            .harness
            .call(
                Who::Admin,
                CREATE,
                json!({ "peer": remote.own, "addresses": [TRANSFER] }),
            )
            .await;
        let source = data(&created)["id"].as_str().expect("an id").to_owned();
        Self {
            primary,
            remote,
            site,
            source,
            server,
        }
    }

    pub(crate) fn secondary(&self) -> &Harness {
        &self.remote.harness
    }

    pub(crate) async fn sync(&self) {
        run_job(self.secondary(), SYNC).await;
    }

    pub(crate) async fn replicas(&self) -> Vec<String> {
        replicas(self.secondary()).await
    }

    fn file(&self) -> String {
        file_of(&self.site, &self.source)
    }

    fn key(&self) -> String {
        format!("keel-{}", self.server.to_ascii_lowercase())
    }

    async fn secret(&self) -> String {
        secret_of(&self.primary, &self.remote).await
    }

    async fn expected(&self, names: &[&str]) -> String {
        let key = self.key();
        let secret = self.secret().await;
        let mut text =
            format!("key \"{key}\" {{ algorithm hmac-sha256; secret \"{secret}\"; }};\n");
        for name in names {
            let id = replica_id(self.secondary(), name).await;
            text.push_str(&statement(name, &id, &[TRANSFER], Some(&key)));
        }
        text
    }

    pub(crate) async fn primary_row(&self, column: &str) -> String {
        primary_column(self.secondary(), &self.source, column).await
    }

    pub(crate) async fn finish(self) {
        self.primary.finish(vec![self.remote]).await;
    }
}

async fn primary_column(harness: &Harness, source: &str, column: &str) -> String {
    rows(
        harness,
        &format!("SELECT coalesce({column}::text, '') FROM dns_primary WHERE id = '{source}'"),
    )
    .await
    .remove(0)
}

fn path_of(site: &Site, source: &str) -> std::path::PathBuf {
    site.path("named").join(format!(
        "keel-dns-primary-{}.conf",
        source.to_ascii_lowercase()
    ))
}

fn file_of(site: &Site, source: &str) -> String {
    fs::read_to_string(path_of(site, source)).unwrap_or_default()
}

fn include_of(site: &Site, source: &str) -> String {
    format!("include \"{}\";", path_of(site, source).display())
}

fn statement(name: &str, id: &str, addresses: &[&str], key: Option<&str>) -> String {
    let signed = key.map(|key| format!(" key \"{key}\"")).unwrap_or_default();
    let primaries: String = addresses
        .iter()
        .map(|address| format!("{address}{signed}; "))
        .collect();
    let notify = key
        .map(|key| format!("    allow-notify {{ key \"{key}\"; }};\n"))
        .unwrap_or_default();
    format!(
        "zone \"{name}\" {{\n    type secondary;\n    file \"/var/cache/bind/keel-dns-{}.db\";\n    primaries {{ {primaries}}};\n{notify}    allow-transfer {{ none; }};\n    notify no;\n}};\n",
        id.to_ascii_lowercase()
    )
}

async fn replicas(harness: &Harness) -> Vec<String> {
    rows(
        harness,
        "SELECT name || ' ' || state || coalesce(' ' || error, '') FROM dns_replica \
         ORDER BY name, state = 'held', created_at",
    )
    .await
}

async fn replica_id(harness: &Harness, name: &str) -> String {
    rows(
        harness,
        &format!("SELECT id FROM dns_replica WHERE name = '{name}' AND state <> 'held'"),
    )
    .await
    .remove(0)
}

async fn manual(harness: &Harness, label: &str) -> String {
    let created = harness
        .call(
            Who::Admin,
            CREATE,
            json!({ "label": label, "addresses": [MANUAL] }),
        )
        .await;
    data(&created)["id"].as_str().expect("an id").to_owned()
}

pub(crate) async fn replica_by_hand(harness: &Harness, primary: &str, name: &str) -> String {
    let created = harness
        .call(
            Who::Admin,
            REPLICA_CREATE,
            json!({ "primary": primary, "name": name }),
        )
        .await;
    let id = data(&created)["id"].as_str().expect("an id").to_owned();
    let sql = format!("SELECT state FROM dns_replica WHERE id = '{id}'");
    eventually("the replica served", async || {
        rows(harness, &sql).await == ["active"]
    })
    .await;
    id
}

fn refused(reply: &Reply, code: ErrorCode, key: &str) {
    let error = reply.error().unwrap_or_else(|| panic!("{reply:?}"));
    assert_eq!(error.code, code, "{reply:?}");
    assert_eq!(error.key, key, "{reply:?}");
}

pub(crate) async fn events(harness: &Harness) -> Vec<String> {
    rows(
        harness,
        "SELECT type FROM keel_outbox WHERE type LIKE 'dns.replica.%' ORDER BY seq",
    )
    .await
}

#[tokio::test]
async fn a_linked_primary_copies_the_zones_its_pull_lists() {
    let copy = Copy::start().await;
    let first = copy.primary.zone(Who::A1, "a.org").await;
    let second = copy.primary.zone(Who::A2, "b.org").await;
    copy.sync().await;

    assert_eq!(copy.replicas().await, ["a.org active", "b.org active"]);
    let serials = rows(
        copy.secondary(),
        "SELECT serial::text FROM dns_replica ORDER BY name",
    )
    .await;
    let mut pulled = Vec::new();
    for zone in [&first, &second] {
        pulled.extend(
            rows(
                &copy.primary.harness,
                &format!("SELECT serial::text FROM dns_zone WHERE id = '{zone}'"),
            )
            .await,
        );
    }
    assert_eq!(serials, pulled);
    assert_eq!(copy.file(), copy.expected(&["a.org", "b.org"]).await);
    let meta = fs::metadata(path_of(&copy.site, &copy.source)).expect("the file");
    assert_eq!(meta.permissions().mode() & 0o777, 0o640);
    let owner = fs::metadata(copy.site.path("owner")).expect("the test user");
    assert_eq!(meta.gid(), owner.gid());
    let index = copy.site.index();
    let lines: Vec<&str> = index.lines().collect();
    let at = lines
        .iter()
        .position(|line| *line == include_of(&copy.site, &copy.source))
        .unwrap_or_else(|| panic!("{index}"));
    assert!(
        lines[at - 1].starts_with("primaries \"keel-secondaries\""),
        "{index}"
    );

    let secret = copy.secret().await;
    let shown = copy
        .secondary()
        .call(Who::Admin, GET, json!({ "id": copy.source }))
        .await;
    let shown = data(&shown);
    assert_eq!(shown["keyName"], json!(copy.key()));
    assert_eq!(shown["replicas"], json!(2));
    assert!(shown["syncedAt"].is_string() && shown["error"].is_null());
    assert!(!shown.to_string().contains(&secret));
    assert_eq!(
        events(copy.secondary()).await,
        ["dns.replica.created", "dns.replica.created"]
    );
    eventually("the audit of the apply", async || {
        rows(
            copy.secondary(),
            "SELECT count(*)::text FROM audit_call WHERE function = 'dns.primary.apply'",
        )
        .await
            != ["0"]
    })
    .await;
    assert_eq!(
        carried(copy.secondary(), &secret).await,
        Vec::<String>::new()
    );

    let digest = copy.primary_row("digest").await;
    copy.sync().await;
    assert_eq!(copy.primary_row("digest").await, digest);
    assert_eq!(events(copy.secondary()).await.len(), 2);
    copy.finish().await;
}

#[tokio::test]
async fn an_answer_with_one_invalid_value_changes_nothing() {
    let copy = Copy::start().await;
    let kept = copy.primary.zone(Who::A1, "kept.org").await;
    copy.sync().await;
    let file = copy.file();
    let digest = copy.primary_row("digest").await;

    copy.primary.zone(Who::A1, "new.org").await;
    copy.primary
        .execute(&format!(
            "UPDATE dns_zone SET name = 'Upper.org' WHERE id = '{kept}'"
        ))
        .await;
    assert_eq!(job_ends(copy.secondary(), SYNC).await, Outcome::Failed);
    assert_eq!(copy.replicas().await, ["kept.org active"]);
    assert_eq!(copy.file(), file);
    assert_eq!(copy.primary_row("digest").await, digest);
    assert_eq!(copy.primary_row("error").await, "dns.primary.error.answer");
    assert_ne!(copy.primary_row("failed_at").await, "");
    copy.finish().await;
}

#[tokio::test]
async fn a_replica_named_like_a_local_zone_is_held_and_served_once_the_zone_is_gone() {
    let copy = Copy::start().await;
    copy.primary.zone(Who::A1, "shared.org").await;
    let local = create(copy.secondary(), Who::A2, "shared.org").await;
    state_becomes(copy.secondary(), &local, "active").await;
    copy.sync().await;

    assert_eq!(
        copy.replicas().await,
        ["shared.org held dns.replica.error.taken"]
    );
    assert_eq!(copy.file(), "");
    assert!(
        !copy
            .site
            .index()
            .contains(&include_of(&copy.site, &copy.source))
    );

    let deleted = copy
        .secondary()
        .call(Who::A2, "dns.zone.delete", json!({ "ids": [local] }))
        .await;
    assert_eq!(data(&deleted)["deleted"], json!(1));
    copy.sync().await;
    assert_eq!(copy.replicas().await, ["shared.org active"]);
    assert_eq!(copy.file(), copy.expected(&["shared.org"]).await);
    copy.finish().await;
}

#[tokio::test]
async fn a_replica_inside_a_zone_of_another_source_is_held() {
    let copy = Copy::start().await;
    copy.primary.zone(Who::A1, "www.local.org").await;
    copy.primary.zone(Who::A1, "x.manual.org").await;
    copy.primary.zone(Who::A1, "free.org").await;
    let local = create(copy.secondary(), Who::A2, "local.org").await;
    state_becomes(copy.secondary(), &local, "active").await;
    let other = manual(copy.secondary(), "legacy").await;
    replica_by_hand(copy.secondary(), &other, "manual.org").await;
    copy.sync().await;

    assert_eq!(
        copy.replicas().await,
        [
            "free.org active",
            "manual.org active",
            "www.local.org held dns.replica.error.inside",
            "x.manual.org held dns.replica.error.inside"
        ]
    );
    assert_eq!(copy.file(), copy.expected(&["free.org"]).await);
    copy.finish().await;
}

#[tokio::test]
async fn of_two_primaries_naming_one_zone_the_first_keeps_it() {
    let copy = Copy::start().await;
    copy.primary.zone(Who::A1, "both.org").await;
    let first = manual(copy.secondary(), "legacy").await;
    let hand = replica_by_hand(copy.secondary(), &first, "both.org").await;
    copy.sync().await;

    assert_eq!(
        copy.replicas().await,
        ["both.org active", "both.org held dns.replica.error.taken"]
    );
    assert_eq!(replica_id(copy.secondary(), "both.org").await, hand);
    assert_eq!(copy.file(), "");
    let taken = copy
        .secondary()
        .call(
            Who::Admin,
            REPLICA_CREATE,
            json!({ "primary": manual(copy.secondary(), "later").await, "name": "both.org" }),
        )
        .await;
    field_error(
        &taken,
        ErrorCode::Validation,
        "name",
        "dns.replica.error.taken",
    );

    let deleted = copy
        .secondary()
        .call(Who::Admin, DELETE, json!({ "ids": [first] }))
        .await;
    assert_eq!(data(&deleted)["deleted"], json!(1));
    eventually("the file of the first primary removed", async || {
        !path_of(&copy.site, &first).exists()
    })
    .await;
    copy.sync().await;
    assert_eq!(copy.replicas().await, ["both.org active"]);
    assert_eq!(copy.file(), copy.expected(&["both.org"]).await);
    assert!(!copy.site.index().contains(&include_of(&copy.site, &first)));
    copy.finish().await;
}

#[tokio::test]
async fn a_customer_cannot_create_a_zone_named_like_or_inside_a_replica() {
    let copy = Copy::start().await;
    copy.primary.zone(Who::A1, "copied.org").await;
    copy.sync().await;
    assert_eq!(copy.replicas().await, ["copied.org active"]);
    let secondary = copy.secondary();

    for func in ["dns.zone.check", "dns.zone.create"] {
        let same = secondary
            .call(Who::A1, func, json!({ "name": "Copied.org" }))
            .await;
        let error = same.error().unwrap_or_else(|| panic!("{func}: {same:?}"));
        assert_eq!(
            error.fields[0].key.as_deref(),
            Some("dns.zone.error.exists"),
            "{func}: {same:?}"
        );
        let inside = secondary
            .call(Who::A1, func, json!({ "name": "www.copied.org" }))
            .await;
        let error = inside
            .error()
            .unwrap_or_else(|| panic!("{func}: {inside:?}"));
        assert_eq!(
            error.fields[0].key.as_deref(),
            Some("dns.zone.error.inside_foreign_zone"),
            "{func}: {inside:?}"
        );
    }
    for (name, foreign) in [("copied.org", true), ("free.org", false)] {
        let claimed = secondary
            .call(Who::A1, "dns.zone.claim", json!({ "name": name }))
            .await;
        assert_eq!(data(&claimed)["foreign"], json!(foreign), "{name}");
    }
    let a1 = secondary.fixtures().accounts.a1;
    let handed = secondary
        .call(
            Who::Admin,
            "dns.zone.create",
            json!({ "name": "www.copied.org", "account": a1 }),
        )
        .await;
    assert_eq!(data(&handed)["accountId"], json!(a1.to_string()));
    copy.finish().await;
}

#[tokio::test]
async fn a_zone_gone_from_the_pull_loses_its_replica() {
    let copy = Copy::start().await;
    copy.primary.zone(Who::A1, "stays.org").await;
    let gone = copy.primary.zone(Who::A1, "gone.org").await;
    copy.sync().await;
    assert_eq!(
        copy.replicas().await,
        ["gone.org active", "stays.org active"]
    );

    let deleted = copy
        .primary
        .harness
        .call(Who::A1, "dns.zone.delete", json!({ "ids": [gone] }))
        .await;
    assert_eq!(data(&deleted)["deleted"], json!(1));
    copy.sync().await;
    assert_eq!(copy.replicas().await, ["stays.org active"]);
    assert_eq!(copy.file(), copy.expected(&["stays.org"]).await);
    assert_eq!(
        events(copy.secondary()).await,
        [
            "dns.replica.created",
            "dns.replica.created",
            "dns.replica.deleted"
        ]
    );
    copy.finish().await;
}

#[tokio::test]
async fn a_primary_that_removed_the_secondary_keeps_its_replicas_until_the_primary_is_deleted() {
    let copy = Copy::start().await;
    copy.primary.zone(Who::A1, "revoked.org").await;
    copy.sync().await;
    assert_eq!(copy.replicas().await, ["revoked.org active"]);
    let served = copy.file();
    let key = copy.primary_row("key_name").await;
    let digest = copy.primary_row("digest").await;

    let deleted = copy
        .primary
        .harness
        .call(
            Who::Admin,
            "dns.secondary.delete",
            json!({ "ids": [copy.server] }),
        )
        .await;
    assert_eq!(data(&deleted)["deleted"], json!(1));
    assert_eq!(job_ends(copy.secondary(), SYNC).await, Outcome::Failed);
    assert_eq!(copy.replicas().await, ["revoked.org active"]);
    assert_eq!(copy.file(), served);
    assert!(
        copy.site
            .index()
            .contains(&include_of(&copy.site, &copy.source))
    );
    assert_eq!(copy.primary_row("key_name").await, key);
    assert_eq!(copy.primary_row("digest").await, digest);
    assert_eq!(
        copy.primary_row("error").await,
        "dns.secondary.error.unknown"
    );

    let removed = copy
        .secondary()
        .call(Who::Admin, DELETE, json!({ "ids": [copy.source] }))
        .await;
    assert_eq!(data(&removed)["deleted"], json!(1));
    eventually("the file of the primary removed", async || {
        !path_of(&copy.site, &copy.source).exists()
    })
    .await;
    assert_eq!(copy.replicas().await, Vec::<String>::new());
    assert!(
        !copy
            .site
            .index()
            .contains(&include_of(&copy.site, &copy.source))
    );
    copy.finish().await;
}

#[tokio::test]
async fn a_refusal_of_the_primary_other_than_an_unknown_server_keeps_the_replicas() {
    let issuer = Issuer::generate().expect("a throwaway license key");
    let copy = Copy::boot(
        |builder| {
            builder
                .module(&keel_system::license::MODULE)
                .license_key(issuer.key())
        },
        |builder| builder,
    )
    .await;
    copy.primary.zone(Who::A1, "kept.org").await;
    copy.sync().await;
    let served = copy.file();
    let link = copy.remote.link.clone();
    let scopes = format!("SELECT inbound_scopes_json::text FROM peer_product WHERE id = '{link}'");
    let granted = rows(&copy.primary.harness, &scopes).await.remove(0);
    let grant = async |scopes: &str| {
        rows(
            &copy.primary.harness,
            &format!(
                "UPDATE peer_product SET inbound_scopes_json = '{scopes}'::jsonb \
                 WHERE id = '{link}' RETURNING id"
            ),
        )
        .await;
    };

    grant(r#"{"functions": ["dns.zone.list"], "level": "admin"}"#).await;
    assert_eq!(job_ends(copy.secondary(), SYNC).await, Outcome::Failed);
    assert_eq!(copy.replicas().await, ["kept.org active"]);
    assert_eq!(copy.file(), served);
    assert_eq!(copy.primary_row("error").await, "dns.primary.error.refused");
    grant(&granted).await;
    copy.sync().await;
    assert_eq!(copy.primary_row("error").await, "");

    unlicensed(&copy.primary.harness, &issuer).await;
    assert_eq!(job_ends(copy.secondary(), SYNC).await, Outcome::Failed);
    assert_eq!(copy.replicas().await, ["kept.org active"]);
    assert_eq!(copy.file(), served);
    assert_eq!(copy.primary_row("error").await, "dns.primary.error.refused");
    copy.finish().await;
}

#[tokio::test]
async fn without_the_feature_the_secondary_keeps_serving_and_does_not_call_the_primary() {
    let issuer = Issuer::generate().expect("a throwaway license key");
    let copy = Copy::boot(
        |builder| builder,
        |builder| {
            builder
                .module(&keel_system::license::MODULE)
                .license_key(issuer.key())
        },
    )
    .await;
    copy.primary.zone(Who::A1, "kept.org").await;
    copy.sync().await;
    let served = copy.file();
    let seen = "SELECT seen_at::text FROM dns_secondary";
    let before = rows(&copy.primary.harness, seen).await;

    unlicensed(copy.secondary(), &issuer).await;
    copy.primary.harness.clock().advance(Duration::minutes(1));
    copy.primary.zone(Who::A1, "later.org").await;
    copy.sync().await;
    assert_eq!(copy.replicas().await, ["kept.org active"]);
    assert_eq!(copy.file(), served);
    assert!(
        copy.site
            .index()
            .contains(&include_of(&copy.site, &copy.source))
    );
    assert_eq!(rows(&copy.primary.harness, seen).await, before);
    copy.finish().await;
}

#[tokio::test]
async fn an_answer_asked_under_a_digest_the_row_no_longer_holds_is_dropped_and_its_zones_are_not_audited()
 {
    let copy = Copy::start().await;
    copy.primary.zone(Who::A1, "first.org").await;
    copy.sync().await;
    let asked = copy.primary_row("digest").await;
    let secret = copy.secret().await;
    let mut internal = copy.secondary().principal(Who::Admin).clone();
    internal.via = Via::Internal;
    let answer = |digest: &str, names: &[&str]| {
        let zones: Vec<Value> = names
            .iter()
            .map(|name| json!({ "name": name, "serial": null }))
            .collect();
        json!({
            "id": copy.source,
            "change": "pulled",
            "asked": asked,
            "digest": digest,
            "key": { "name": copy.key(), "algorithm": "hmac-sha256", "secret": secret },
            "count": names.len(),
            "zones": zones,
        })
    };
    let newer = "b".repeat(64);
    let older = "c".repeat(64);

    let applied = copy
        .secondary()
        .call_as_principal(
            &internal,
            APPLY,
            answer(&newer, &["first.org", "second.org"]),
        )
        .await;
    data(&applied);
    let dropped = copy
        .secondary()
        .call_as_principal(&internal, APPLY, answer(&older, &["first.org"]))
        .await;
    data(&dropped);
    assert_eq!(copy.primary_row("digest").await, newer);
    assert_eq!(
        rows(
            copy.secondary(),
            "SELECT name FROM dns_replica ORDER BY name"
        )
        .await,
        ["first.org", "second.org"]
    );
    eventually(
        "the three applies audited without their zones",
        async || {
            rows(
                copy.secondary(),
                "SELECT (params_redacted->>'zones') || ' ' || (params_redacted->>'count') \
             FROM audit_call WHERE function = 'dns.primary.apply' \
             ORDER BY params_redacted->>'count'",
            )
            .await
                == ["*** 1", "*** 1", "*** 2"]
        },
    )
    .await;
    copy.finish().await;
}

#[tokio::test]
async fn a_key_name_another_primary_holds_fails_the_sync_with_the_error_of_the_module() {
    let copy = Copy::start().await;
    copy.primary.zone(Who::A1, "keyed.org").await;
    let created = copy
        .secondary()
        .call(
            Who::Admin,
            CREATE,
            json!({
                "label": "hand",
                "addresses": [MANUAL],
                "key": { "name": copy.key(), "algorithm": "hmac-sha256", "secret": SECRET },
            }),
        )
        .await;
    data(&created);

    assert_eq!(job_ends(copy.secondary(), SYNC).await, Outcome::Failed);
    assert_eq!(
        copy.primary_row("error").await,
        "dns.primary.error.key_name"
    );
    assert_eq!(copy.replicas().await, Vec::<String>::new());
    assert_eq!(
        rows(
            copy.secondary(),
            &format!("SELECT error FROM cron_run WHERE job = '{SYNC}' AND outcome = 'failed'"),
        )
        .await,
        ["validation: keel.error.validation"]
    );
    copy.finish().await;
}

#[tokio::test]
async fn a_read_only_token_cannot_sync_a_primary() {
    let copy = Copy::start().await;
    copy.primary.zone(Who::A1, "read.org").await;
    let mut reader = copy.secondary().principal(Who::Admin).clone();
    reader.scope = Scope::ReadOnly;

    let reply = copy
        .secondary()
        .call_as_principal(&reader, SYNC, json!({ "id": copy.source }))
        .await;
    refused(&reply, ErrorCode::Forbidden, "keel.error.token_read_only");
    assert_eq!(copy.replicas().await, Vec::<String>::new());
    assert_eq!(
        rows(
            &copy.primary.harness,
            "SELECT coalesce(seen_at::text, '') FROM dns_secondary"
        )
        .await,
        [""]
    );
    copy.finish().await;
}

#[tokio::test]
async fn a_primary_file_that_turns_bad_leaves_the_index_and_lets_the_rest_apply() {
    let copy = Copy::start().await;
    copy.primary.zone(Who::A1, "linked.org").await;
    let hand = manual(copy.secondary(), "hand").await;
    replica_by_hand(copy.secondary(), &hand, "hand.org").await;
    let local = create(copy.secondary(), Who::A1, "local.org").await;
    state_becomes(copy.secondary(), &local, "active").await;
    copy.sync().await;
    assert_eq!(
        copy.replicas().await,
        ["hand.org active", "linked.org active"]
    );

    copy.site
        .refuse_while_included(&[&path_of(&copy.site, &hand)]);
    let fresh = create(copy.secondary(), Who::A1, "fresh.org").await;
    state_becomes(copy.secondary(), &fresh, "active").await;
    let line = format!(
        "{}:1: the test refuses this file",
        path_of(&copy.site, &hand).display()
    );
    let refused = [
        "hand.org error dns.replica.error.refused",
        "linked.org active",
    ];
    assert_eq!(copy.replicas().await, refused);
    assert_eq!(primary_column(copy.secondary(), &hand, "error").await, line);
    copy.sync().await;
    assert_eq!(copy.replicas().await, refused);
    assert_eq!(primary_column(copy.secondary(), &hand, "error").await, line);
    let index = copy.site.index();
    assert!(!index.contains(&include_of(&copy.site, &hand)), "{index}");
    assert!(
        index.contains(&include_of(&copy.site, &copy.source)),
        "{index}"
    );
    for zone in ["local.org", "fresh.org"] {
        assert!(
            index.contains(&copy.site.include(zone).display().to_string()),
            "{index}"
        );
    }
    copy.finish().await;
}

fn refusal_of(site: &Site, source: &str) -> String {
    format!(
        "{}:1: the test refuses this file",
        path_of(site, source).display()
    )
}

async fn manual_with_replica(harness: &Harness, label: &str) -> String {
    let source = manual(harness, label).await;
    replica_by_hand(harness, &source, &format!("{label}.org")).await;
    source
}

#[tokio::test]
async fn two_primary_files_refused_at_once_both_leave_the_index_and_the_rest_apply() {
    let site = Site::new();
    let harness = peered(composed(&site)).boot().await;
    let mut sources = Vec::new();
    for label in ["first", "second", "third"] {
        sources.push(manual_with_replica(&harness, label).await);
    }
    let local = create(&harness, Who::A1, "local.org").await;
    state_becomes(&harness, &local, "active").await;

    site.refuse_while_included(&[&path_of(&site, &sources[0]), &path_of(&site, &sources[1])]);
    let fresh = create(&harness, Who::A1, "fresh.org").await;
    state_becomes(&harness, &fresh, "active").await;
    assert_eq!(
        replicas(&harness).await,
        [
            "first.org error dns.replica.error.refused",
            "second.org error dns.replica.error.refused",
            "third.org active",
        ]
    );
    for source in &sources[..2] {
        assert_eq!(
            primary_column(&harness, source, "error").await,
            refusal_of(&site, source)
        );
    }
    assert_eq!(primary_column(&harness, &sources[2], "error").await, "");
    let index = site.index();
    for source in &sources[..2] {
        assert!(!index.contains(&include_of(&site, source)), "{index}");
    }
    assert!(index.contains(&include_of(&site, &sources[2])), "{index}");
    for zone in ["local.org", "fresh.org"] {
        assert!(
            index.contains(&site.include(zone).display().to_string()),
            "{index}"
        );
    }
    harness.finish().await;
}

#[tokio::test]
async fn an_index_refused_again_without_the_blamed_file_fails_and_blames_no_other_primary() {
    let site = Site::new();
    let harness = peered(composed(&site)).boot().await;
    let blamed = manual_with_replica(&harness, "first").await;
    let other = manual_with_replica(&harness, "second").await;

    site.refuse_while_included(&[&path_of(&site, &blamed)]);
    site.refuse_naming_nobody();
    let fresh = create(&harness, Who::A1, "fresh.org").await;
    state_becomes(&harness, &fresh, "error").await;
    assert_eq!(
        replicas(&harness).await,
        [
            "first.org error dns.replica.error.refused",
            "second.org active"
        ]
    );
    assert_eq!(
        primary_column(&harness, &blamed, "error").await,
        refusal_of(&site, &blamed)
    );
    assert_eq!(primary_column(&harness, &other, "error").await, "");
    harness.finish().await;
}

#[tokio::test]
async fn deleting_a_zone_while_a_primary_file_is_refused_takes_the_primary_out_first() {
    let site = Site::new();
    let harness = peered(composed(&site)).boot().await;
    let source = manual_with_replica(&harness, "hand").await;
    let local = create(&harness, Who::A1, "local.org").await;
    state_becomes(&harness, &local, "active").await;

    site.refuse_while_included(&[&path_of(&site, &source)]);
    data(
        &harness
            .call(Who::A1, "dns.zone.delete", json!({ "ids": [local] }))
            .await,
    );
    eventually("the files of the zone removed", async || {
        !site.include("local.org").exists() && !site.zone_file("local.org").exists()
    })
    .await;
    assert_eq!(
        replicas(&harness).await,
        ["hand.org error dns.replica.error.refused"]
    );
    assert_eq!(
        primary_column(&harness, &source, "error").await,
        refusal_of(&site, &source)
    );
    let index = site.index();
    assert!(!index.contains(&include_of(&site, &source)), "{index}");
    assert!(
        !index.contains(&site.include("local.org").display().to_string()),
        "{index}"
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_link_deleted_on_the_secondary_removes_its_primary() {
    let copy = Copy::start().await;
    copy.primary.zone(Who::A1, "unlinked.org").await;
    copy.sync().await;
    assert_eq!(copy.replicas().await, ["unlinked.org active"]);

    let deleted = copy
        .secondary()
        .call(Who::Admin, "peer.delete", json!({ "id": copy.remote.own }))
        .await;
    data(&deleted);
    copy.sync().await;
    assert_eq!(
        rows(copy.secondary(), "SELECT count(*)::text FROM dns_primary").await,
        ["0"]
    );
    assert_eq!(copy.replicas().await, Vec::<String>::new());
    eventually("the file removed", async || {
        !path_of(&copy.site, &copy.source).exists()
    })
    .await;
    copy.finish().await;
}

#[tokio::test]
async fn an_unreachable_primary_keeps_its_replicas_served() {
    let copy = Copy::start().await;
    copy.primary.zone(Who::A1, "steady.org").await;
    copy.sync().await;
    let file = copy.expected(&["steady.org"]).await;
    assert_eq!(copy.file(), file);
    let synced = copy.primary_row("synced_at").await;

    let Copy {
        primary,
        remote,
        site,
        source,
        ..
    } = copy;
    primary.http.stop().await.expect("the primary stops");
    let secondary = &remote.harness;
    assert_eq!(job_ends(secondary, SYNC).await, Outcome::Failed);
    assert_eq!(replicas(secondary).await, ["steady.org active"]);
    assert_eq!(file_of(&site, &source), file);
    let column = async |name: &str| primary_column(secondary, &source, name).await;
    assert_eq!(column("error").await, "dns.primary.error.unreachable");
    assert_ne!(column("failed_at").await, "");
    assert_eq!(column("synced_at").await, synced);
    remote.harness.finish().await;
    primary.harness.finish().await;
}

#[tokio::test]
async fn a_replica_file_refused_by_the_check_keeps_the_previous_one() {
    let copy = Copy::start().await;
    copy.primary.zone(Who::A1, "kept.example").await;
    copy.sync().await;
    let file = copy.file();
    assert_eq!(file, copy.expected(&["kept.example"]).await);

    copy.primary.zone(Who::A1, "broken.example").await;
    copy.site.fail_checks(true);
    copy.sync().await;
    let line = "zone broken.example/IN: the zone of the test is broken";
    assert_eq!(
        copy.replicas().await,
        [
            format!("broken.example error {line}"),
            "kept.example active".to_owned()
        ]
    );
    assert_eq!(copy.file(), file);
    assert_eq!(copy.primary_row("error").await, line);

    copy.site.fail_checks(false);
    copy.sync().await;
    assert_eq!(
        copy.replicas().await,
        ["broken.example active", "kept.example active"]
    );
    assert_eq!(
        copy.file(),
        copy.expected(&["broken.example", "kept.example"]).await
    );
    assert_eq!(copy.primary_row("error").await, "");
    copy.finish().await;
}

#[tokio::test]
async fn a_manual_primary_serves_the_replicas_an_administrator_adds() {
    let site = Site::new();
    let harness = peered(composed(&site)).boot().await;
    let attempt = |algorithm: &str, secret: &str| {
        json!({
            "label": "legacy",
            "addresses": [MANUAL, "2001:db8::53"],
            "key": { "name": "Transfer.Example.NET", "algorithm": algorithm, "secret": secret },
        })
    };
    let short = harness
        .call(Who::Admin, CREATE, attempt("hmac-sha512", SHORT))
        .await;
    field_error(
        &short,
        ErrorCode::Validation,
        "key.secret",
        "dns.primary.error.secret",
    );
    assert!(!format!("{short:?}").contains(SHORT), "{short:?}");
    let md5 = harness
        .call(Who::Admin, CREATE, attempt("hmac-md5", SECRET))
        .await;
    field_error(
        &md5,
        ErrorCode::Validation,
        "key.algorithm",
        "dns.primary.error.algorithm",
    );
    let created = harness
        .call(Who::Admin, CREATE, attempt("hmac-sha512", SECRET))
        .await;
    let shown = data(&created);
    assert_eq!(shown["keyName"], json!("transfer.example.net"));
    assert_eq!(shown["keyAlgorithm"], json!("hmac-sha512"));
    assert!(!shown.to_string().contains(SECRET));
    let source = shown["id"].as_str().expect("an id").to_owned();

    let replica = replica_by_hand(&harness, &source, "Legacy.Example").await;
    assert_eq!(replicas(&harness).await, ["legacy.example active"]);
    let key = "transfer.example.net";
    assert_eq!(
        file_of(&site, &source),
        format!("key \"{key}\" {{ algorithm hmac-sha512; secret \"{SECRET}\"; }};\n")
            + &statement(
                "legacy.example",
                &replica,
                &[MANUAL, "2001:db8::53"],
                Some(key)
            )
    );
    assert!(site.index().contains(&include_of(&site, &source)));
    eventually("the audit of the creation", async || {
        rows(
            &harness,
            "SELECT count(*)::text FROM audit_call WHERE function = 'dns.primary.create'",
        )
        .await
            != ["0"]
    })
    .await;
    assert_eq!(carried(&harness, SECRET).await, Vec::<String>::new());
    assert_eq!(carried(&harness, SHORT).await, Vec::<String>::new());

    let deleted = harness
        .call(Who::Admin, REPLICA_DELETE, json!({ "ids": [replica] }))
        .await;
    assert_eq!(data(&deleted)["deleted"], json!(1));
    eventually("the file removed after the index", async || {
        !path_of(&site, &source).exists()
    })
    .await;
    assert!(!site.index().contains(&include_of(&site, &source)));
    harness.finish().await;
}

#[tokio::test]
async fn a_linked_primary_refuses_a_replica_by_hand() {
    let copy = Copy::start().await;
    copy.primary.zone(Who::A1, "pulled.org").await;
    copy.sync().await;
    let secondary = copy.secondary();
    let pulled = replica_id(secondary, "pulled.org").await;

    let added = secondary
        .call(
            Who::Admin,
            REPLICA_CREATE,
            json!({ "primary": copy.source, "name": "hand.org" }),
        )
        .await;
    refused(&added, ErrorCode::Conflict, "dns.replica.error.linked");
    let removed = secondary
        .call(Who::Admin, REPLICA_DELETE, json!({ "ids": [pulled] }))
        .await;
    refused(&removed, ErrorCode::Conflict, "dns.replica.error.linked");
    let keyed = secondary
        .call(
            Who::Admin,
            EDIT,
            json!({
                "id": copy.source,
                "label": "edge",
                "addresses": [TRANSFER],
                "key": { "name": "transfer.example.net", "algorithm": "hmac-sha256", "secret": SECRET },
            }),
        )
        .await;
    field_error(
        &keyed,
        ErrorCode::Validation,
        "key",
        "dns.primary.error.linked",
    );
    let twice = secondary
        .call(
            Who::Admin,
            CREATE,
            json!({ "peer": copy.remote.own, "addresses": [TRANSFER] }),
        )
        .await;
    field_error(
        &twice,
        ErrorCode::Validation,
        "peer",
        "dns.primary.error.exists",
    );
    assert_eq!(copy.replicas().await, ["pulled.org active"]);
    copy.finish().await;
}

#[tokio::test]
async fn the_error_of_a_primary_reads_in_the_language_of_the_caller() {
    let site = Site::new();
    let harness = crate::support::dns(&site).await;
    let stored = [
        (
            "far",
            "'dns.primary.error.unreachable'",
            "'{\"url\": \"https://ns.example.net\", \"reason\": \"connection refused\"}'",
        ),
        (
            "refusing",
            "'dns.primary.error.refused'",
            "'{\"url\": \"https://ns.example.net\", \"status\": 403, \"key\": \"dns.secondary.error.unknown\"}'",
        ),
        ("checked", "'/etc/bind/x.conf:1: unknown option'", "NULL"),
    ];
    for (label, error, params) in stored {
        let id = manual(&harness, label).await;
        rows(
            &harness,
            &format!(
                "UPDATE dns_primary SET error = {error}, error_params = {params}, failed_at = now() \
                 WHERE id = '{id}' RETURNING id"
            ),
        )
        .await;
    }
    let mut russian = harness.principal(Who::Admin).clone();
    russian.lang = "ru".to_owned();
    let english = harness.principal(Who::Admin).clone();
    let listed = async |principal| {
        let reply = harness
            .call_as_principal(principal, "dns.primary.list", json!({}))
            .await;
        let mut errors: Vec<(String, String)> = data(&reply)["data"]
            .as_array()
            .expect("a page")
            .iter()
            .map(|row| {
                (
                    row["label"].as_str().expect("a label").to_owned(),
                    row["error"].as_str().expect("an error").to_owned(),
                )
            })
            .collect();
        errors.sort();
        errors
    };
    let pairs = |texts: [&str; 3]| -> Vec<(String, String)> {
        ["checked", "far", "refusing"]
            .into_iter()
            .zip(texts)
            .map(|(label, text)| (label.to_owned(), text.to_owned()))
            .collect()
    };
    assert_eq!(
        listed(&english).await,
        pairs([
            "/etc/bind/x.conf:1: unknown option",
            "The primary server https://ns.example.net could not be reached: connection refused",
            "The primary server refused the sync: No active secondary server is registered for this link",
        ])
    );
    assert_eq!(
        listed(&russian).await,
        pairs([
            "/etc/bind/x.conf:1: unknown option",
            "Основной сервер https://ns.example.net недоступен: connection refused",
            "Основной сервер отказал в синхронизации: Для этой связи не зарегистрирован активный вторичный сервер",
        ])
    );
    harness.finish().await;
}

#[tokio::test]
async fn the_list_of_secondary_zones_offers_no_actions() {
    let site = Site::new();
    let harness = crate::support::dns(&site).await;
    let http = harness.http().await;
    let list = http
        .get(Who::Admin, "/api/v1/functions/dns.replica.list")
        .await;
    assert_eq!(list.status, 200, "{}", list.body);
    let ui = &list.json()["ui"];
    assert_eq!(ui["empty"]["title"], json!("dns.replica.empty"));
    assert!(ui.get("actions").is_none(), "{ui}");
    assert!(ui.get("row_actions").is_none(), "{ui}");
    harness.finish().await;
}

#[tokio::test]
async fn the_secondary_adds_a_primary_by_address_and_code_in_one_call() {
    let join = Join::start().await;
    join.primary.zone(Who::A1, "joined.org").await;
    let code = join.primary.invite().await;
    let added = join
        .add(json!({ "code": code, "addresses": [TRANSFER] }))
        .await;
    let shown = data(&added);
    assert_eq!(shown["addresses"], json!([TRANSFER]));
    assert_eq!(
        shown["error"],
        json!("Waiting for the primary to add this server")
    );
    let source = shown["id"].as_str().expect("an id").to_owned();
    assert_eq!(job_ends(&join.secondary, SYNC).await, Outcome::Failed);
    assert_eq!(join.error(&source).await, "dns.primary.error.pending");
    run_job(&join.primary.harness, TICK).await;
    assert_eq!(
        rows(
            &join.primary.harness,
            "SELECT nameserver || '|' || array_to_string(addresses, ',') FROM dns_secondary"
        )
        .await,
        [format!("|{NOTIFIED}")]
    );
    run_job(&join.secondary, SYNC).await;
    assert_eq!(replicas(&join.secondary).await, ["joined.org active"]);
    assert_eq!(join.error(&source).await, "");
    assert_eq!(carried(&join.secondary, &code).await, Vec::<String>::new());
    assert_eq!(
        carried(&join.primary.harness, &code).await,
        Vec::<String>::new()
    );
    let marked = |function: &str| {
        join.secondary
            .registry()
            .function(function)
            .expect("a function")
            .descriptor()
            .params
            .as_value()["properties"]["code"]["x-keel"]
            .clone()
    };
    assert_eq!(marked(ADD), json!({ "secret": true }));
    assert_eq!(marked(ADD), marked("peer.create"));
    let described = join
        .secondary
        .registry()
        .function("dns.primary.list")
        .expect("a function")
        .descriptor()
        .clone();
    let ui = serde_json::to_value(&described.ui).expect("a screen");
    let actions: Vec<&str> = ui["actions"]
        .as_array()
        .expect("actions")
        .iter()
        .filter_map(|action| action["id"].as_str())
        .collect();
    assert_eq!(actions, ["add", "edit", "sync", "delete"], "{ui}");
    join.finish().await;
}

#[tokio::test]
async fn a_wrong_or_used_code_leaves_nothing_on_either_side() {
    let join = Join::start().await;
    let code = join.primary.invite().await;
    let last = if code.ends_with('A') { "B" } else { "A" };
    let wrong = format!("{}{last}", &code[..code.len() - 1]);
    let refused = join.add(json!({ "code": wrong })).await;
    field_error(&refused, ErrorCode::Peer, "code", "peer.error.code");
    assert_eq!(count(&join.primary.harness, "peer_product").await, "0");
    assert_eq!(
        count(&join.primary.harness, "dns_secondary_invite").await,
        "1"
    );
    let other = join.primary.pair_by(&code, plain()).await;
    let used = join.add(json!({ "code": code })).await;
    field_error(&used, ErrorCode::Peer, "code", "peer.error.code");
    for table in ["peer_product", "dns_primary"] {
        assert_eq!(count(&join.secondary, table).await, "0", "{table}");
    }
    assert_eq!(count(&join.primary.harness, "peer_product").await, "1");
    other.harness.finish().await;
    join.finish().await;
}

#[tokio::test]
async fn an_existing_link_is_pointed_to_existing_connection() {
    let copy = Copy::start().await;
    let code = copy.primary.invite().await;
    let url = copy.primary.http.url("");
    let call = async |params: Value| copy.secondary().call(Who::Admin, ADD, params).await;
    let again = call(json!({ "url": url, "code": code })).await;
    field_error(
        &again,
        ErrorCode::Validation,
        "code",
        "dns.primary.error.paired",
    );
    assert_eq!(count(&copy.primary.harness, "peer_pair_code").await, "1");
    assert_eq!(count(copy.secondary(), "dns_primary").await, "1");
    let both = call(json!({ "peer": copy.remote.own, "url": url })).await;
    field_error(
        &both,
        ErrorCode::Validation,
        "url",
        "keel.schema.additionalProperties",
    );
    let bare = call(json!({ "url": url })).await;
    field_error(&bare, ErrorCode::Validation, "code", "keel.schema.required");
    copy.finish().await;
}

#[tokio::test]
async fn a_partial_success_offers_the_link_under_existing_connection() {
    let join = Join::start().await;
    let code = join.primary.invite().await;
    let partly = join.add(json!({ "code": code })).await;
    let error = partly.error().unwrap_or_else(|| panic!("{partly:?}"));
    assert_eq!(error.code, ErrorCode::Conflict, "{error:?}");
    assert_eq!(error.key, "dns.primary.error.partly", "{error:?}");
    let url = error.params["url"].as_str().expect("a url");
    assert!(url.starts_with("http://127.0.0.1:"), "{error:?}");
    let reason = error.params["reason"].as_str().expect("a reason");
    assert!(!reason.is_empty() && !reason.contains(&code), "{error:?}");
    assert_eq!(count(&join.secondary, "dns_primary").await, "0");
    let link = rows(&join.secondary, "SELECT id FROM peer_product")
        .await
        .remove(0);
    let offered = join
        .secondary
        .call(Who::Admin, "dns.primary.peers", json!({}))
        .await;
    assert!(data(&offered).to_string().contains(&link), "{offered:?}");
    let finished = join
        .secondary
        .call(
            Who::Admin,
            ADD,
            json!({ "peer": link, "addresses": [TRANSFER] }),
        )
        .await;
    assert_eq!(data(&finished)["peer"], json!(link));
    join.finish().await;
}

#[tokio::test]
async fn pending_and_unknown_before_any_sync_raise_nothing_for_ten_minutes() {
    let join = Join::start().await;
    let code = join.primary.invite().await;
    let source = join.added(&code).await;
    assert_eq!(job_ends(&join.secondary, SYNC).await, Outcome::Failed);
    assert_eq!(join.error(&source).await, "dns.primary.error.pending");
    assert_eq!(problems(&join.secondary, FAILED).await, Vec::<Value>::new());
    join.primary
        .execute("DELETE FROM dns_secondary_invite")
        .await;
    assert_eq!(job_ends(&join.secondary, SYNC).await, Outcome::Failed);
    assert_eq!(join.error(&source).await, "dns.primary.error.not_added");
    assert_eq!(problems(&join.secondary, FAILED).await, Vec::<Value>::new());
    join.secondary.clock().advance(Duration::minutes(11));
    assert_eq!(job_ends(&join.secondary, SYNC).await, Outcome::Failed);
    let raised = problems(&join.secondary, FAILED).await;
    assert_eq!(raised.len(), 1, "{raised:?}");
    assert_eq!(raised[0]["error"], json!("dns.primary.error.not_added"));
    join.finish().await;
}

#[tokio::test]
async fn unknown_after_a_sync_still_raises_at_once() {
    let copy = Copy::start().await;
    copy.sync().await;
    data(
        &copy
            .primary
            .harness
            .call(
                Who::Admin,
                "dns.secondary.delete",
                json!({ "ids": [copy.server] }),
            )
            .await,
    );
    assert_eq!(job_ends(copy.secondary(), SYNC).await, Outcome::Failed);
    assert_eq!(
        copy.primary_row("error").await,
        "dns.secondary.error.unknown"
    );
    let raised = problems(copy.secondary(), FAILED).await;
    assert_eq!(raised.len(), 1, "{raised:?}");
    assert_eq!(raised[0]["error"], json!("dns.secondary.error.unknown"));
    copy.finish().await;
}

#[tokio::test]
async fn the_add_of_a_primary_refuses_a_read_only_token_and_a_degraded_license() {
    let issuer = Issuer::generate().expect("a throwaway license key");
    let join = Join::boot(|builder| {
        builder
            .module(&keel_system::license::MODULE)
            .license_key(issuer.key())
    })
    .await;
    let code = join.primary.invite().await;
    let url = join.primary.http.url("");
    let params = json!({ "url": url, "code": code, "addresses": [TRANSFER] });
    let untouched = async || {
        assert_eq!(count(&join.primary.harness, "peer_pair_code").await, "1");
        assert_eq!(
            count(&join.primary.harness, "dns_secondary_invite").await,
            "1"
        );
        for harness in [&join.primary.harness, &join.secondary] {
            assert_eq!(count(harness, "peer_product").await, "0");
        }
        assert_eq!(count(&join.secondary, "dns_primary").await, "0");
    };
    let mut reader = join.secondary.principal(Who::Admin).clone();
    reader.scope = Scope::ReadOnly;
    let read = join
        .secondary
        .call_as_principal(&reader, ADD, params.clone())
        .await;
    refused(&read, ErrorCode::Forbidden, "keel.error.token_read_only");
    untouched().await;

    expiring(&join.secondary, &issuer).await;
    read_only(&join.secondary).await;
    let stale = join.secondary.call(Who::Admin, ADD, params.clone()).await;
    refused(&stale, ErrorCode::License, "keel.error.license");
    assert_eq!(
        stale.error().expect("an error").params["state"],
        json!("read_only")
    );
    untouched().await;

    unlicensed(&join.secondary, &issuer).await;
    let unlisted = join.secondary.call(Who::Admin, ADD, params).await;
    refused(&unlisted, ErrorCode::License, "keel.error.license");
    untouched().await;
    join.finish().await;
}
