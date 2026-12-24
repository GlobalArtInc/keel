use keel::prelude::*;
use keel::sdk::chrono::Duration;
use keel_testkit::tokio::io::AsyncReadExt;
use keel_testkit::tokio::net::TcpListener;
use keel_testkit::tokio::time::{Duration as Wait, Instant, sleep, timeout};
use keel_testkit::{Harness, Who, tokio};

use crate::received::{Taken, relayed_to, without_waiting};
use crate::replicas::{Copy, SYNC, events};
use crate::secondary::{Primary, Remote, pulled, refused};
use crate::support::{data, eventually, follow, rows, state_becomes};

const SECONDARY: &str = "ns2.example.net";
const ADDRESS: &str = "198.51.100.7";
const AT_ONCE: Wait = Wait::from_secs(20);
const SOON: Wait = Wait::from_secs(15);
const LONG: u32 = 20;
const UNKNOWN: &str = "dns.secondary.error.unknown";

struct Asked {
    primary: Primary,
    remote: Remote,
    server: String,
    zone: String,
    digest: Value,
}

impl Asked {
    async fn start() -> Self {
        let primary = Primary::start().await;
        let remote = primary.pair().await;
        let server = primary.register(&remote, SECONDARY, ADDRESS).await;
        let zone = primary.zone(Who::A1, "kept.example").await;
        let digest = pulled(&primary.pull(&remote, json!({})).await)["digest"].clone();
        Self {
            primary,
            remote,
            server,
            zone,
            digest,
        }
    }

    fn question(&self, wait: u32) -> Value {
        json!({ "digest": self.digest, "wait": wait })
    }

    async fn stamp(&self, column: &str) -> String {
        rows(
            &self.primary.harness,
            &format!(
                "SELECT {column}::text FROM dns_secondary WHERE id = '{}'",
                self.server
            ),
        )
        .await
        .remove(0)
    }

    async fn act(&self, func: &str, params: Value) {
        data(&self.primary.harness.call(Who::Admin, func, params).await);
    }

    async fn finish(self) {
        self.primary.finish(vec![self.remote]).await;
    }
}

async fn free_connections(harness: &Harness) -> usize {
    let pool = harness.db().get_postgres_connection_pool();
    let mut held = Vec::new();
    while let Ok(connection) = timeout(Wait::from_secs(2), pool.acquire()).await {
        held.push(connection.expect("a connection"));
    }
    held.len()
}

async fn settled(copy: &Copy) {
    follow(copy.secondary(), true);
    copy.primary.zone(Who::A1, "first.example").await;
    eventually("the first zone on the secondary", async || {
        copy.replicas().await == ["first.example active"]
    })
    .await;
    sleep(Wait::from_secs(2)).await;
}

async fn reaches(copy: &Copy, expected: &[&str]) -> Wait {
    let started = Instant::now();
    eventually(&format!("the replicas {expected:?}"), async || {
        copy.replicas().await == expected
    })
    .await;
    started.elapsed()
}

#[tokio::test]
async fn a_new_zone_is_on_the_secondary_at_once() {
    let copy = Copy::start().await;
    settled(&copy).await;

    let started = Instant::now();
    let created = copy
        .primary
        .harness
        .call(
            Who::A1,
            "dns.zone.create",
            json!({ "name": "second.example" }),
        )
        .await;
    let zone = data(&created)["id"].clone();
    let id = zone.as_str().expect("an id");
    let (published, came) = tokio::join!(
        async {
            state_becomes(&copy.primary.harness, id, "active").await;
            started.elapsed()
        },
        async {
            reaches(&copy, &["first.example active", "second.example active"]).await;
            started.elapsed()
        }
    );
    sleep(Wait::from_secs(2)).await;
    let deleted = copy
        .primary
        .harness
        .call(Who::A1, "dns.zone.delete", json!({ "ids": [zone] }))
        .await;
    data(&deleted);
    let left = reaches(&copy, &["first.example active"]).await;
    println!(
        "a new zone took {came:?}, {published:?} of it on the primary, a removed one {left:?}"
    );
    assert!(came < AT_ONCE, "{came:?}, published after {published:?}");
    assert!(left < AT_ONCE, "{left:?}");
    assert_eq!(copy.primary_row("error").await, "");
    assert_eq!(
        rows(
            copy.secondary(),
            &format!("SELECT count(*)::text FROM cron_run WHERE job = '{SYNC}'"),
        )
        .await,
        ["0"]
    );
    copy.finish().await;
}

#[tokio::test]
async fn an_older_answer_to_the_job_does_not_undo_what_the_question_applied_meanwhile() {
    let copy = Copy::start().await;
    copy.primary.zone(Who::A1, "first.example").await;
    copy.sync().await;
    let held = copy.primary_row("digest").await;
    let before = events(copy.secondary()).await.len();
    let listener = relayed_to(&copy).await;
    copy.primary.zone(Who::A1, "second.example").await;
    follow(copy.secondary(), true);
    let question = Taken::next(&listener).await;
    assert_eq!(question.sent["wait"], json!(LONG));
    assert_eq!(question.sent["digest"], json!(held));

    let by_the_job = json!({ "digest": held, "behind": [] });
    let older = question.forward(&copy.primary, &by_the_job).await;
    assert_eq!(pulled(&older)["zones"].as_array().map(Vec::len), Some(2));
    copy.primary.zone(Who::A1, "third.example").await;
    let newer = question.forward(&copy.primary, &question.sent).await;
    let expected = [
        "first.example active",
        "second.example active",
        "third.example active",
    ];
    tokio::join!(copy.sync(), async {
        let job = Taken::next(&listener).await;
        assert_eq!(job.sent, by_the_job);
        question.reply(newer.status, &newer.json()).await;
        reaches(&copy, &expected).await;
        job.reply(older.status, &older.json()).await;
    });

    assert_eq!(copy.replicas().await, expected);
    assert_eq!(
        json!(copy.primary_row("digest").await),
        pulled(&newer)["digest"]
    );
    assert_eq!(
        events(copy.secondary()).await[before..],
        ["dns.replica.created", "dns.replica.created"]
    );
    assert_eq!(copy.primary_row("error").await, "");
    copy.finish().await;
}

#[tokio::test]
async fn a_question_without_a_change_answers_its_digest_after_the_wait_and_stamps_twice() {
    let asked = Asked::start().await;
    for wait in [0, 26] {
        let answer = asked
            .primary
            .pull(&asked.remote, asked.question(wait))
            .await;
        assert_eq!(answer.status, 422, "{}", answer.body);
    }
    let at_once = Instant::now();
    pulled(
        &asked
            .primary
            .pull(
                &asked.remote,
                json!({ "digest": "0".repeat(64), "wait": LONG }),
            )
            .await,
    );
    assert!(at_once.elapsed() < SOON);

    let started = Instant::now();
    let mut question = asked.question(2);
    question["behind"] = json!(["old.example"]);
    let (answer, ()) = tokio::join!(asked.primary.pull(&asked.remote, question), async {
        eventually("the stamp of the question", async || {
            asked.stamp("behind").await == "{old.example}"
        })
        .await;
        asked.primary.harness.clock().advance(Duration::minutes(1));
        let job = json!({ "digest": asked.digest, "behind": ["new.example"] });
        pulled(&asked.primary.pull(&asked.remote, job).await);
        asked.primary.harness.clock().advance(Duration::minutes(1));
    });
    assert!(started.elapsed() >= Wait::from_secs(2));
    assert_eq!(pulled(&answer), json!({ "digest": asked.digest }));
    let now = asked.primary.harness.clock().now().to_rfc3339();
    assert_eq!(
        asked
            .stamp(&format!("(seen_at = '{now}'::timestamptz)"))
            .await,
        "true"
    );
    assert_eq!(asked.stamp("behind").await, "{new.example}");
    asked.finish().await;
}

#[tokio::test]
async fn every_change_of_the_list_or_the_key_answers_the_question_that_waits() {
    let mut asked = Asked::start().await;
    let account = json!({ "id": asked.primary.harness.fixtures().account_of(Who::A1) });
    let changes = [
        ("dns.zone.create", json!({ "name": "new.example" })),
        (
            "dns.zone.edit",
            json!({ "id": asked.zone, "refresh": 7200, "retry": 3600, "expire": 604_800, "minimum": 3600 }),
        ),
        ("keel.account.suspend", account.clone()),
        ("keel.account.resume", account),
        ("dns.zone.delete", json!({ "ids": [asked.zone] })),
        ("dns.secondary.rotate", json!({ "id": asked.server })),
    ];
    for (func, params) in changes {
        let started = Instant::now();
        let (answer, ()) = tokio::join!(
            asked.primary.pull(&asked.remote, asked.question(LONG)),
            async {
                sleep(Wait::from_millis(300)).await;
                asked.act(func, params).await;
            }
        );
        let answer = pulled(&answer);
        assert!(started.elapsed() < SOON, "{func}: {:?}", started.elapsed());
        assert_ne!(answer["digest"], asked.digest, "{func}");
        assert!(answer["key"]["secret"].is_string(), "{func}");
        sleep(Wait::from_secs(1)).await;
        asked.digest =
            pulled(&asked.primary.pull(&asked.remote, json!({})).await)["digest"].clone();
    }
    let (answer, ()) = tokio::join!(
        asked.primary.pull(&asked.remote, asked.question(LONG)),
        async {
            sleep(Wait::from_millis(300)).await;
            asked
                .act("dns.secondary.delete", json!({ "ids": [asked.server] }))
                .await;
        }
    );
    refused(&answer, 404, UNKNOWN);
    asked.finish().await;
}

#[tokio::test]
async fn a_link_removed_while_its_question_waits_gets_no_key_and_no_list() {
    let asked = Asked::start().await;
    let (answer, ()) = tokio::join!(
        asked.primary.pull(&asked.remote, asked.question(LONG)),
        async {
            sleep(Wait::from_millis(300)).await;
            asked
                .act("peer.delete", json!({ "id": asked.remote.link }))
                .await;
            assert_eq!(asked.stamp("state").await, "active");
            asked
                .act("dns.zone.create", json!({ "name": "new.example" }))
                .await;
        }
    );
    refused(&answer, 404, UNKNOWN);
    assert!(!answer.body.contains("secret"), "{}", answer.body);
    asked.finish().await;
}

#[tokio::test]
async fn a_newer_question_releases_the_older_and_a_waiting_one_holds_no_connection() {
    let asked = Asked::start().await;
    let free = free_connections(&asked.primary.harness).await;
    let started = Instant::now();
    let ((older, released), newer) = tokio::join!(
        async {
            let older = asked
                .primary
                .pull(&asked.remote, asked.question(LONG))
                .await;
            (older, started.elapsed())
        },
        async {
            sleep(Wait::from_millis(500)).await;
            let (newer, ()) = tokio::join!(
                asked.primary.pull(&asked.remote, asked.question(5)),
                async {
                    sleep(Wait::from_millis(500)).await;
                    assert_eq!(free_connections(&asked.primary.harness).await, free);
                }
            );
            newer
        }
    );
    let same = json!({ "digest": asked.digest });
    assert_eq!(pulled(&older), same);
    assert!(released < Wait::from_secs(5), "{released:?}");
    assert_eq!(pulled(&newer), same);
    asked.finish().await;
}

#[tokio::test]
async fn a_stop_of_the_module_releases_the_question() {
    let asked = Asked::start().await;
    let question = asked.question(LONG);
    let Asked {
        primary, remote, ..
    } = asked;
    let Primary {
        harness,
        http,
        site: _site,
    } = primary;
    let bearer = format!("Bearer {}", remote.token);
    let started = Instant::now();
    let headers = [
        ("authorization", bearer.as_str()),
        ("content-type", "application/json"),
    ];
    let body = question.to_string();
    let (answer, ()) = tokio::join!(
        http.request(
            "POST",
            "/api/v1/call/dns.secondary.pull",
            &headers,
            Some(&body),
        ),
        async {
            sleep(Wait::from_millis(500)).await;
            harness.release().await;
        }
    );
    assert!(started.elapsed() < SOON, "{:?}", started.elapsed());
    assert_eq!(pulled(&answer), json!({ "digest": question["digest"] }));
    http.stop().await.expect("the server stops");
    remote.harness.finish().await;
}

async fn turned_to_a_stub(copy: &Copy) -> TcpListener {
    settled(copy).await;
    let listener = relayed_to(copy).await;
    copy.primary.zone(Who::A1, "second.example").await;
    listener
}

#[tokio::test]
async fn a_primary_that_does_not_wait_is_left_to_the_job() {
    let copy = Copy::start().await;
    let listener = turned_to_a_stub(&copy).await;
    let mut unchanged = 0;
    while unchanged < 3 {
        let (sent, answered) = without_waiting(&listener, &copy.primary).await;
        assert_eq!(sent["wait"], json!(LONG));
        let same = answered == json!({ "digest": sent["digest"] });
        unchanged = if same { unchanged + 1 } else { 0 };
    }
    assert!(
        timeout(Wait::from_secs(4), listener.accept())
            .await
            .is_err(),
        "the older primary is asked again"
    );
    assert_eq!(copy.primary_row("error").await, "");
    let ((), (sent, _)) = tokio::join!(copy.sync(), without_waiting(&listener, &copy.primary));
    assert_eq!(sent.get("wait"), None);
    copy.finish().await;
}

#[tokio::test]
async fn a_primary_that_refuses_the_wait_is_left_to_the_job() {
    let copy = Copy::start().await;
    copy.primary.zone(Who::A1, "first.example").await;
    copy.sync().await;
    let listener = relayed_to(&copy).await;
    follow(copy.secondary(), true);
    let question = Taken::next(&listener).await;
    let mut params = question.sent.clone();
    params["wait"] = json!(26);
    let refusal = question.forward(&copy.primary, &params).await;
    assert_eq!(refusal.status, 422, "{}", refusal.body);
    question.reply(refusal.status, &refusal.json()).await;
    assert!(
        timeout(Wait::from_secs(9), listener.accept())
            .await
            .is_err(),
        "a refusal of the wait is retried as a failure"
    );
    assert_eq!(copy.primary_row("error").await, "");
    copy.finish().await;
}

#[tokio::test]
async fn a_primary_deleted_on_the_secondary_ends_its_question() {
    let copy = Copy::start().await;
    let listener = turned_to_a_stub(&copy).await;
    let (mut socket, _) = timeout(SOON, listener.accept())
        .await
        .expect("the secondary asks")
        .expect("a connection");
    let deleted = copy
        .secondary()
        .call(
            Who::Admin,
            "dns.primary.delete",
            json!({ "ids": [copy.source] }),
        )
        .await;
    data(&deleted);
    let ended = timeout(Wait::from_secs(10), async {
        let mut taken = Vec::new();
        socket.read_to_end(&mut taken).await
    })
    .await;
    assert!(ended.is_ok(), "the question is still open");
    assert!(
        timeout(Wait::from_secs(3), listener.accept())
            .await
            .is_err(),
        "the deleted primary is asked again"
    );
    copy.finish().await;
}
