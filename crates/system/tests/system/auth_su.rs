use std::path::{Path, PathBuf};

use keel_sdk::chrono::Duration;
use keel_sdk::prelude::*;
use keel_sdk::runtime::{CallBuilder, Services};
use keel_sdk::sea_orm::prelude::DateTimeUtc;
use keel_sdk::system::{Client, NewPrincipal, PermissionCatalogue, PrincipalSource};
use keel_system::auth::{
    IDLE_MINUTES, KIND_SESSION, KIND_SU, MODULE, REASON_SU_EXIT, REASON_SU_REFUSED, SU_ENDED,
};
use keel_testkit::{Answer, EVENTS_PATH, Harness, HttpOptions, TestHttp, Who, tokio};

const PASSWORD: &str = "correct-horse";
const JSON: (&str, &str) = ("content-type", "application/json");

fn snapshots_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/snapshots")
}

async fn boot() -> (Harness, TestHttp) {
    let harness = Harness::new().module(&MODULE).boot().await;
    for who in [Who::Admin, Who::Reseller, Who::A1] {
        let id = harness.principal(who).id;
        let set = harness
            .call(
                Who::Owner,
                "auth.password.set",
                json!({ "principal": id, "password": PASSWORD }),
            )
            .await;
        assert!(set.data().is_some(), "{who}: {:?}", set.error());
    }
    let http = harness.http().await;
    (harness, http)
}

async fn login(http: &TestHttp, who: Who) -> String {
    let answer = http
        .request(
            "POST",
            "/api/v1/call/auth.login",
            &[JSON],
            Some(&json!({ "login": who.login(), "password": PASSWORD }).to_string()),
        )
        .await;
    assert_eq!(answer.status, 200, "{who}: {}", answer.body);
    answer
        .session_cookie()
        .unwrap_or_else(|| panic!("no session cookie for {who}: {:?}", answer.headers))
}

async fn call(http: &TestHttp, cookie: &str, func: &str, params: Value) -> Answer {
    http.request(
        "POST",
        &format!("/api/v1/call/{func}"),
        &[("cookie", cookie), JSON],
        Some(&params.to_string()),
    )
    .await
}

async fn boot_with(http: &TestHttp, cookie: &str) -> Answer {
    http.request("GET", "/api/v1/boot", &[("cookie", cookie)], None)
        .await
}

async fn create_principal(harness: &Harness, login: &str, level: Level, account: Id) -> Id {
    let reply = harness
        .call(
            Who::Owner,
            "keel.principal.create",
            json!({ "login": login, "level": level, "account": account }),
        )
        .await;
    let data = reply
        .data()
        .unwrap_or_else(|| panic!("keel.principal.create {login}: {:?}", reply.error()));
    data["id"].as_str().expect("an id").parse().expect("a ulid")
}

fn error_of(answer: &Answer, status: u16, code: &str, key: &str) {
    assert_eq!(answer.status, status, "{}", answer.body);
    let body = answer.json();
    assert_eq!(body["error"]["code"], json!(code), "{}", answer.body);
    assert_eq!(body["error"]["key"], json!(key), "{}", answer.body);
}

fn account_ids(page: &Value) -> Vec<String> {
    page["data"]["data"]
        .as_array()
        .expect("rows")
        .iter()
        .filter_map(|row| row["id"].as_str().map(str::to_owned))
        .collect()
}

#[tokio::test]
async fn login_boot_list_su_narrows_the_list_and_fills_the_actor_then_su_exit_returns() {
    let (harness, http) = boot().await;
    let admin = harness.principal(Who::Admin).clone();
    let a1 = harness.principal(Who::A1).clone();
    let cookie = login(&http, Who::Admin).await;

    let booted = boot_with(&http, &cookie).await;
    assert_eq!(booted.status, 200, "{}", booted.body);
    assert_eq!(booted.json()["principal"]["login"], json!("admin"));
    assert_eq!(booted.json()["principal"]["actor"], json!(null));
    let admin_etag = booted.header("etag").expect("an ETag").to_owned();

    let wide = call(&http, &cookie, "keel.account.list", json!({})).await;
    assert_eq!(wide.status, 200, "{}", wide.body);
    assert_eq!(wide.json()["data"]["total"], json!(5));
    assert_eq!(wide.json()["meta"]["principal"]["actor"], json!(null));

    let entered = call(&http, &cookie, "auth.su", json!({ "principal": a1.id })).await;
    assert_eq!(entered.status, 200, "{}", entered.body);
    assert_eq!(entered.set_cookie(), None, "{:?}", entered.headers);
    assert_eq!(
        entered.json()["data"]["principal"],
        json!({
            "id": a1.id,
            "login": "a1",
            "level": "user",
            "account": a1.account_id,
            "actor": { "id": admin.id, "login": "admin", "level": "admin", "via": "su" }
        })
    );

    let narrow = call(&http, &cookie, "keel.account.list", json!({})).await;
    assert_eq!(narrow.status, 200, "{}", narrow.body);
    assert_eq!(narrow.json()["data"]["total"], json!(1));
    assert_eq!(account_ids(&narrow.json()), [a1.account_id.to_string()]);
    assert_eq!(
        narrow.json()["meta"]["principal"],
        json!({
            "id": a1.id,
            "login": "a1",
            "level": "user",
            "account": a1.account_id,
            "actor": { "id": admin.id, "login": "admin", "level": "admin", "via": "su" }
        })
    );

    let delegated = boot_with(&http, &cookie).await;
    assert_eq!(delegated.status, 200, "{}", delegated.body);
    assert_eq!(delegated.json()["principal"]["login"], json!("a1"));
    assert_eq!(
        delegated.json()["principal"]["actor"],
        json!({ "id": admin.id, "login": "admin", "level": "admin", "via": "su" })
    );
    let su_etag = delegated.header("etag").expect("an ETag").to_owned();
    assert_ne!(su_etag, admin_etag);

    let rows = harness
        .database()
        .rows(
            "SELECT kind || ' ' || coalesce(actor_principal_id, '-') || ' ' || (parent_id_hash IS NOT NULL)::text || ' ' || (su_id_hash IS NOT NULL)::text FROM auth_session ORDER BY kind DESC",
        )
        .await;
    assert_eq!(
        rows,
        [
            format!("{KIND_SU} {} true false", admin.id),
            format!("{KIND_SESSION} - false true")
        ]
    );
    let linked = harness
        .database()
        .rows(
            "SELECT count(*)::text FROM auth_session parent JOIN auth_session child ON child.id_hash = parent.su_id_hash AND child.parent_id_hash = parent.id_hash",
        )
        .await;
    assert_eq!(linked, ["1"]);

    let exited = call(&http, &cookie, "auth.su.exit", json!({})).await;
    assert_eq!(exited.status, 200, "{}", exited.body);
    assert_eq!(exited.set_cookie(), None, "{:?}", exited.headers);
    assert_eq!(
        exited.json()["data"]["principal"],
        json!({ "id": admin.id, "login": "admin", "level": "admin", "account": admin.account_id, "actor": null })
    );
    assert_eq!(
        exited.json()["meta"]["principal"]["actor"]["via"],
        json!("su")
    );

    let back = call(&http, &cookie, "keel.account.list", json!({})).await;
    assert_eq!(back.status, 200, "{}", back.body);
    assert_eq!(back.json()["data"]["total"], json!(5));
    assert_eq!(back.json()["meta"]["principal"]["login"], json!("admin"));
    assert_eq!(back.json()["meta"]["principal"]["actor"], json!(null));
    let returned = boot_with(&http, &cookie).await;
    assert_eq!(returned.json()["principal"]["actor"], json!(null));
    assert_eq!(returned.header("etag"), Some(admin_etag.as_str()));

    let after = harness
        .database()
        .rows(
            "SELECT kind || ' ' || coalesce(reason, '-') || ' ' || (su_id_hash IS NOT NULL)::text FROM auth_session ORDER BY kind DESC",
        )
        .await;
    assert_eq!(
        after,
        [
            format!("{KIND_SU} {REASON_SU_EXIT} false"),
            format!("{KIND_SESSION} - false")
        ]
    );
    http.stop().await.expect("the server stops");
    harness.finish().await;
}

#[tokio::test]
async fn su_goes_down_the_ladder_inside_the_scope_only_and_needs_a_session_that_is_not_delegated() {
    let (harness, http) = boot().await;
    let accounts = harness.fixtures().accounts.clone();
    let a1 = harness.principal(Who::A1).id;
    let unrelated = harness.principal(Who::Unrelated).id;
    let reseller = harness.principal(Who::Reseller).id;
    let second_reseller =
        create_principal(&harness, "reseller2", Level::Reseller, accounts.reseller).await;
    let second_admin = create_principal(&harness, "admin2", Level::Admin, accounts.root).await;

    let reseller_cookie = login(&http, Who::Reseller).await;
    let outside = call(
        &http,
        &reseller_cookie,
        "auth.su",
        json!({ "principal": unrelated }),
    )
    .await;
    error_of(&outside, 404, "not_found", "keel.error.not_found");
    let same_level = call(
        &http,
        &reseller_cookie,
        "auth.su",
        json!({ "principal": second_reseller }),
    )
    .await;
    error_of(&same_level, 403, "forbidden", "auth.error.not_below");
    let entered = call(
        &http,
        &reseller_cookie,
        "auth.su",
        json!({ "principal": a1 }),
    )
    .await;
    assert_eq!(entered.status, 200, "{}", entered.body);
    let as_a1 = call(&http, &reseller_cookie, "keel.account.list", json!({})).await;
    assert_eq!(as_a1.json()["data"]["total"], json!(1));
    assert_eq!(
        as_a1.json()["meta"]["principal"]["actor"]["login"],
        json!("reseller")
    );

    let admin_cookie = login(&http, Who::Admin).await;
    let peer = call(
        &http,
        &admin_cookie,
        "auth.su",
        json!({ "principal": second_admin }),
    )
    .await;
    error_of(&peer, 403, "forbidden", "auth.error.not_below");
    let outside_su = call(&http, &admin_cookie, "auth.su.exit", json!({})).await;
    error_of(&outside_su, 422, "validation", "auth.error.not_delegated");
    let entered = call(
        &http,
        &admin_cookie,
        "auth.su",
        json!({ "principal": reseller }),
    )
    .await;
    assert_eq!(entered.status, 200, "{}", entered.body);
    let nested = call(&http, &admin_cookie, "auth.su", json!({ "principal": a1 })).await;
    error_of(&nested, 409, "conflict", "auth.error.su_nested");
    let by_user = http
        .post(Who::A1, "/api/v1/call/auth.su", &json!({ "principal": a1 }))
        .await;
    error_of(&by_user, 403, "forbidden", "keel.error.level");

    let token = harness
        .call(Who::Admin, "auth.token.create", json!({ "name": "cli" }))
        .await;
    let token = token.data().expect("a token")["token"]
        .as_str()
        .expect("the plaintext")
        .to_owned();
    let under_token = http
        .request(
            "POST",
            "/api/v1/call/auth.su",
            &[("authorization", &format!("Bearer {token}")), JSON],
            Some(&json!({ "principal": a1 }).to_string()),
        )
        .await;
    error_of(&under_token, 422, "validation", "auth.error.session_only");

    let revoked = harness
        .database()
        .rows(&format!(
            "UPDATE auth_session SET revoked_at = now(), reason = 'test' WHERE kind = '{KIND_SESSION}' AND principal_id = '{}' RETURNING id_hash",
            harness.principal(Who::Admin).id
        ))
        .await;
    assert_eq!(revoked.len(), 1);
    let gone = call(&http, &admin_cookie, "auth.su.exit", json!({})).await;
    error_of(&gone, 401, "unauthenticated", "keel.error.unauthenticated");
    let listed = call(&http, &admin_cookie, "keel.account.list", json!({})).await;
    assert_eq!(listed.status, 401, "{}", listed.body);
    http.stop().await.expect("the server stops");
    harness.finish().await;
}

#[tokio::test]
async fn inside_su_the_actor_stays_filled_while_the_parent_slides_and_idle_expiry_ends_both() {
    let (harness, http) = boot().await;
    let a1 = harness.principal(Who::A1).id;
    let cookie = login(&http, Who::Admin).await;
    let entered = call(&http, &cookie, "auth.su", json!({ "principal": a1 })).await;
    assert_eq!(entered.status, 200, "{}", entered.body);
    let step = 10;
    for tick in 1..=6 {
        harness.clock().advance(Duration::minutes(step));
        let answer = call(&http, &cookie, "keel.account.list", json!({})).await;
        assert_eq!(
            answer.status,
            200,
            "after {} minutes: {}",
            tick * step,
            answer.body
        );
        assert_eq!(
            answer.json()["meta"]["principal"]["actor"]["login"],
            json!("admin"),
            "after {} minutes",
            tick * step
        );
        assert_eq!(answer.json()["meta"]["principal"]["login"], json!("a1"));
    }
    let idle = harness
        .database()
        .rows("SELECT count(DISTINCT idle_until)::text FROM auth_session")
        .await;
    assert_eq!(idle, ["1"]);
    harness.clock().advance(Duration::minutes(IDLE_MINUTES + 1));
    let expired = call(&http, &cookie, "keel.account.list", json!({})).await;
    error_of(
        &expired,
        401,
        "unauthenticated",
        "keel.error.unauthenticated",
    );
    let fresh = login(&http, Who::Admin).await;
    let as_admin = call(&http, &fresh, "keel.account.list", json!({})).await;
    assert_eq!(as_admin.status, 200, "{}", as_admin.body);
    assert_eq!(as_admin.json()["meta"]["principal"]["actor"], json!(null));
    http.stop().await.expect("the server stops");
    harness.finish().await;
}

#[tokio::test]
async fn a_session_entered_from_a_kept_one_slides_by_its_days_and_never_outlives_it() {
    let (harness, http) = boot().await;
    let params = json!({ "login": Who::Admin.login(), "password": PASSWORD, "remember": true });
    let kept = http
        .request(
            "POST",
            "/api/v1/call/auth.login",
            &[JSON],
            Some(&params.to_string()),
        )
        .await;
    let cookie = kept.session_cookie().expect("a session cookie");
    let a1 = harness.principal(Who::A1).id;
    let entered = call(&http, &cookie, "auth.su", json!({ "principal": a1 })).await;
    assert_eq!(entered.status, 200, "{}", entered.body);
    let left = "SELECT remembered::text || ' ' || (absolute_until - idle_until)::text \
         FROM auth_session";
    assert_eq!(harness.database().rows(left).await, ["true 60 days"; 2]);
    for (passed, between) in [(20, "40 days"), (29, "11 days"), (29, "00:00:00")] {
        harness.clock().advance(Duration::days(passed));
        let answer = call(&http, &cookie, "keel.account.list", json!({})).await;
        assert_eq!(answer.status, 200, "{}", answer.body);
        assert_eq!(answer.json()["meta"]["principal"]["login"], json!("a1"));
        let expected = format!("true {between}");
        assert_eq!(
            harness.database().rows(left).await,
            [expected.as_str(), expected.as_str()]
        );
    }
    harness.clock().advance(Duration::days(12));
    let aged = call(&http, &cookie, "keel.account.list", json!({})).await;
    error_of(&aged, 401, "unauthenticated", "keel.error.unauthenticated");
    http.stop().await.expect("the server stops");
    harness.finish().await;
}

async fn sql(harness: &Harness, text: String) -> Vec<String> {
    harness.database().rows(&text).await
}

async fn granted(harness: &Harness, principal: Id, key: &str, granted: bool) {
    let reply = harness
        .call(
            Who::Admin,
            "auth.grant.set",
            json!({ "principal": principal, "key": key, "granted": granted }),
        )
        .await;
    assert!(reply.data().is_some(), "{key}: {:?}", reply.error());
}

async fn ends(harness: &Harness, http: &TestHttp, cookie: &str, why: &str) {
    let refused = call(
        http,
        cookie,
        "keel.principal.get",
        json!({ "id": harness.principal(Who::A1).id }),
    )
    .await;
    assert_eq!(refused.status, 403, "{why}: {}", refused.body);
    error_of(&refused, 403, "forbidden", SU_ENDED);
    assert_eq!(refused.set_cookie(), None, "{why}: {:?}", refused.headers);
    assert_eq!(
        sql(
            harness,
            format!(
                "SELECT (SELECT count(*) FROM auth_session WHERE kind = '{KIND_SU}' AND revoked_at IS NULL) || ' ' || (SELECT count(*) FROM auth_session WHERE su_id_hash IS NOT NULL) || ' ' || (SELECT string_agg(DISTINCT reason, ',') FROM auth_session WHERE kind = '{KIND_SU}')"
            ),
        )
        .await,
        [format!("0 0 {REASON_SU_REFUSED}")],
        "{why}"
    );
    stays_the_reseller(http, cookie, why).await;
}

async fn stays_the_reseller(http: &TestHttp, cookie: &str, why: &str) {
    let own = boot_with(http, cookie).await;
    assert_eq!(own.status, 200, "{why}: {}", own.body);
    assert_eq!(own.json()["principal"]["login"], json!("reseller"), "{why}");
    assert_eq!(own.json()["principal"]["actor"], json!(null), "{why}");
}

#[tokio::test]
async fn an_open_session_under_another_user_ends_at_the_next_request_after_its_rule_stops_holding()
{
    let (harness, http) = boot().await;
    let a1 = harness.principal(Who::A1).clone();
    let reseller = harness.principal(Who::Reseller).id;
    let unrelated = harness.principal(Who::Unrelated).account_id;
    let cookie = login(&http, Who::Reseller).await;
    let enter = async || {
        let entered = call(&http, &cookie, "auth.su", json!({ "principal": a1.id })).await;
        assert_eq!(entered.status, 200, "{}", entered.body);
        let inside = boot_with(&http, &cookie).await;
        assert_eq!(inside.json()["principal"]["login"], json!("a1"));
    };
    let update = |id: Id, column: &str, value: String| {
        sql(
            &harness,
            format!("UPDATE keel_principal SET {column} = '{value}' WHERE id = '{id}'"),
        )
    };

    for raised in ["reseller", "admin"] {
        enter().await;
        update(a1.id, "level", raised.to_owned()).await;
        ends(&harness, &http, &cookie, raised).await;
        update(a1.id, "level", "user".to_owned()).await;
        stays_the_reseller(&http, &cookie, "the level came back").await;
    }

    enter().await;
    update(reseller, "level", "user".to_owned()).await;
    ends(&harness, &http, &cookie, "the caller is lowered").await;
    update(reseller, "level", "reseller".to_owned()).await;

    for key in ["auth.su", "keel.principal.read"] {
        enter().await;
        granted(&harness, reseller, key, false).await;
        ends(&harness, &http, &cookie, key).await;
        granted(&harness, reseller, key, true).await;
    }

    enter().await;
    update(a1.id, "account_id", unrelated.to_string()).await;
    ends(&harness, &http, &cookie, "the target is out of reach").await;
    http.stop().await.expect("the server stops");
    harness.finish().await;
}

#[tokio::test]
async fn a_stream_that_ends_the_session_it_was_opened_in_tells_the_client_to_read_its_session_again()
 {
    let (harness, plain) = boot().await;
    plain.stop().await.expect("the server stops");
    let http = harness
        .http_with(HttpOptions {
            sse_keep_alive: std::time::Duration::from_millis(200),
            ..HttpOptions::default()
        })
        .await;
    let a1 = harness.principal(Who::A1).id;
    let cookie = login(&http, Who::Reseller).await;
    let entered = call(&http, &cookie, "auth.su", json!({ "principal": a1 })).await;
    assert_eq!(entered.status, 200, "{}", entered.body);
    let mut stream = http
        .stream(EVENTS_PATH, &[("cookie", cookie.as_str())])
        .await;
    assert_eq!(stream.status(), 200);
    stream.next().await;
    let beat = stream.next().await;
    assert!(beat.comments.iter().any(|c| c == "keep-alive"), "{beat:?}");

    sql(
        &harness,
        format!("UPDATE keel_principal SET level = 'admin' WHERE id = '{a1}'"),
    )
    .await;
    let last = stream.next_event().await;
    assert_eq!(last.event.as_deref(), Some("meta.invalidate"), "{last:?}");
    assert_eq!(last.json(), json!({ "meta": null }));
    assert!(
        stream
            .closes_within(std::time::Duration::from_secs(5))
            .await
    );
    assert_eq!(
        sql(
            &harness,
            format!("SELECT reason FROM auth_session WHERE kind = '{KIND_SU}'")
        )
        .await,
        [REASON_SU_REFUSED]
    );
    stays_the_reseller(&http, &cookie, "the stream consumed the refusal").await;
    drop(stream);
    http.stop().await.expect("the server stops");
    harness.finish().await;
}

struct RaisedMeanwhile(Arc<dyn PrincipalSource>);

#[async_trait]
impl PrincipalSource for RaisedMeanwhile {
    async fn by_id(&self, id: Id, db: &Db) -> Result<Option<Principal>> {
        Ok(self.0.by_id(id, db).await?.map(|mut principal| {
            principal.level = Level::Reseller;
            principal
        }))
    }

    async fn by_login(&self, login: &str, db: &Db) -> Result<Option<Principal>> {
        self.0.by_login(login, db).await
    }

    async fn by_external(&self, origin: &str, id: &str, db: &Db) -> Result<Option<Principal>> {
        self.0.by_external(origin, id, db).await
    }

    async fn of_external_id(&self, id: &str, db: &Db) -> Result<Vec<Principal>> {
        self.0.of_external_id(id, db).await
    }

    async fn at_or_above(&self, level: Level, db: &Db) -> Result<Vec<Principal>> {
        self.0.at_or_above(level, db).await
    }

    async fn of_account(&self, account: Id, db: &Db) -> Result<Vec<Principal>> {
        self.0.of_account(account, db).await
    }

    async fn touch_acl(&self, id: Id, db: &Db) -> Result<()> {
        self.0.touch_acl(id, db).await
    }

    async fn create(&self, new: NewPrincipal, now: DateTimeUtc, db: &Db) -> Result<Principal> {
        self.0.create(new, now, db).await
    }
}

async fn handled(harness: &Harness, who: Who, func: &str, params: Value) -> KeelError {
    let known = harness.registry().services();
    let mut services = Services::new();
    services.provide::<dyn PermissionCatalogue>(known.get().expect("the permissions"));
    services.provide::<dyn PrincipalSource>(Arc::new(RaisedMeanwhile(
        known.get().expect("the principals"),
    )));
    let call = CallBuilder::new(harness.principal(who).clone(), "req-handled")
        .services(Arc::new(services))
        .client(Some(Client {
            session: Some("a-session".to_owned()),
            ..Client::default()
        }))
        .read(harness.db().clone())
        .call(params);
    let function = harness.registry().function(func).expect("registered");
    (function.def().handler())(call)
        .await
        .expect_err("the handler refuses by itself")
}

#[tokio::test]
async fn the_handlers_refuse_a_target_raised_after_the_first_read_and_a_caller_below_a_reseller() {
    let (harness, http) = boot().await;
    let a1 = harness.principal(Who::A1).id;
    let raised = handled(
        &harness,
        Who::Reseller,
        "auth.su",
        json!({ "principal": a1 }),
    )
    .await;
    assert_eq!(raised.key(), "auth.error.not_below");
    let low = handled(
        &harness,
        Who::A2,
        "auth.password.set",
        json!({ "principal": a1, "password": PASSWORD }),
    )
    .await;
    assert_eq!(low.key(), "keel.error.level");
    assert_eq!(low.params()["level"], json!("reseller"));
    http.stop().await.expect("the server stops");
    harness.finish().await;
}

#[tokio::test]
async fn the_su_descriptors_match_their_snapshots() {
    let harness = Harness::new().module(&MODULE).boot().await;
    let names = harness.snapshot_descriptors(Level::Reseller, snapshots_dir());
    assert!(names.contains(&"auth.su".to_owned()), "{names:?}");
    assert!(names.contains(&"auth.su.exit".to_owned()), "{names:?}");
    let names = harness.snapshot_descriptors(Level::User, snapshots_dir());
    assert!(!names.contains(&"auth.su".to_owned()), "{names:?}");
    assert!(names.contains(&"auth.su.exit".to_owned()), "{names:?}");
    let descriptor = harness
        .registry()
        .function("auth.su")
        .expect("auth.su is registered")
        .descriptor();
    assert_eq!(descriptor.access.permission.as_deref(), Some("auth.su"));
    harness.finish().await;
}
