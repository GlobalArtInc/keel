use std::time::Duration;

use keel_sdk::prelude::*;
use keel_sdk::sea_orm::{ConnectionTrait, TransactionTrait};
use keel_system::auth::{ACCOUNT_INACTIVE, MODULE as AUTH, SETTING_SHELL_URL};
use keel_testkit::{Answer, Harness, TestHttp, Who, tokio};

use super::idp::{Idp, SECRET, SUBJECT};

const SHELL: &str = "https://panel.example.org:9443";
const STAFF: &str = "00000000000000000000000002";
const LINKED: &str = "00000000000000000000000001";
const JSON: (&str, &str) = ("content-type", "application/json");
const PATIENCE: Duration = Duration::from_secs(30);
const CREATED: &str = "SELECT concat_ws(' ', p.login, p.level, p.role, p.lang, p.state, p.account_id, \
     i.method_id, i.subject, i.label, coalesce((SELECT 'password' FROM auth_password w \
     WHERE w.principal_id = p.id), 'no password')) \
     FROM keel_principal p JOIN auth_identity i ON i.principal_id = p.id";
const TRACES: &str = "SELECT concat_ws(' ', (SELECT count(*) FROM keel_principal), \
     (SELECT count(*) FROM auth_identity), (SELECT count(*) FROM auth_session), \
     (SELECT count(*) FROM keel_outbox WHERE module = 'auth'))";

struct Stand {
    harness: Harness,
    http: TestHttp,
    idp: Idp,
}

struct Begun {
    state: String,
    binder: String,
    code: String,
}

impl Stand {
    async fn open() -> Self {
        let harness = Harness::new()
            .module(&AUTH)
            .module(&keel_system::settings::MODULE);
        #[cfg(feature = "audit")]
        let harness = harness.module(&keel_system::audit::MODULE);
        let harness = harness.boot().await;
        let idp = Idp::serve(harness.clock().now()).await;
        let http = harness.http().await;
        let stand = Self { harness, http, idp };
        let shell = json!({ "key": SETTING_SHELL_URL, "value": SHELL });
        stand.admin("settings.set", shell).await;
        let account = stand.harness.principal(Who::A1).account_id;
        stand.method(stand.staff("user", account)).await;
        stand
    }

    fn staff(&self, level: &str, account: Id) -> Value {
        json!({
            "id": STAFF, "kind": "oidc", "name": "Staff", "issuer": self.idp.url(""),
            "clientId": "client-1", "secret": SECRET, "audience": "group", "group": "staff",
            "createLogin": true, "account": account, "level": level, "factor": "ask"
        })
    }

    async fn method(&self, draft: Value) {
        self.admin("auth.method.create", draft).await;
    }

    async fn admin(&self, func: &str, params: Value) {
        let reply = self.harness.call(Who::Admin, func, params).await;
        assert!(reply.data().is_some(), "{func}: {:?}", reply.error());
    }

    async fn rows(&self, sql: &str) -> Vec<String> {
        self.harness.database().rows(sql).await
    }

    async fn execute(&self, sql: &str) {
        let done = self.harness.db().execute_unprepared(sql).await;
        done.unwrap_or_else(|error| panic!("{sql}: {error}"));
    }

    fn told(&self, name: Option<&str>, groups: &[&str]) {
        self.idp.claims(json!({
            "preferred_username": name, "groups": groups, "email": "anna@corp.example"
        }));
    }

    async fn begin(&self, method: &str) -> Begun {
        let started = self
            .post("auth.provider.start", json!({ "method": method }))
            .await;
        assert_eq!(started.status, 200, "{}", started.body);
        let started = started.json()["data"].clone();
        let text = |name: &str| started[name].as_str().expect("a word").to_owned();
        Begun {
            state: text("state"),
            binder: text("binder"),
            code: self.idp.approve(&text("url")),
        }
    }

    async fn finish(&self, method: &str, begun: &Begun) -> Answer {
        let params = json!({
            "method": method, "state": begun.state, "binder": begun.binder, "code": begun.code
        });
        self.post("auth.provider.finish", params).await
    }

    async fn enter(&self, method: &str) -> Answer {
        let begun = self.begin(method).await;
        self.finish(method, &begun).await
    }

    async fn post(&self, func: &str, params: Value) -> Answer {
        let path = format!("/api/v1/call/{func}");
        self.http
            .request("POST", &path, &[JSON], Some(&params.to_string()))
            .await
    }

    async fn until_waiting(&self, sign_ins: usize) {
        let deadline = tokio::time::Instant::now() + PATIENCE;
        let waiting = "SELECT pid::text FROM pg_stat_activity \
             WHERE datname = current_database() AND wait_event_type = 'Lock'";
        while self.rows(waiting).await.len() < sign_ins {
            assert!(
                tokio::time::Instant::now() < deadline,
                "nothing waited on a lock"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    async fn refused(&self, method: &str, key: &str, params: Value) {
        let before = self.rows(TRACES).await;
        let answer = self.enter(method).await;
        let error = &answer.json()["error"];
        assert_eq!((&error["key"], &error["params"]), (&json!(key), &params));
        assert!(answer.session_cookie().is_none(), "{}", answer.body);
        assert_eq!(self.rows(TRACES).await, before, "{key} {params}");
    }
}

fn entered(answer: &Answer) -> Value {
    assert_eq!(answer.status, 200, "{}", answer.body);
    assert!(answer.session_cookie().is_some(), "{}", answer.body);
    answer.json()["data"]["principal"].clone()
}

#[tokio::test]
async fn the_first_sign_in_of_a_member_creates_a_login_and_later_ones_leave_its_level_alone() {
    let stand = Stand::open().await;
    stand.told(Some("Anna"), &["staff"]);
    let first = entered(&stand.enter(STAFF).await);
    let account = stand.harness.principal(Who::A1).account_id;
    let created = [format!(
        "anna user owner en active {account} {STAFF} {SUBJECT} anna@corp.example no password"
    )];
    assert_eq!(stand.rows(CREATED).await, created);
    assert_eq!(
        (&first["login"], &first["level"]),
        (&json!("anna"), &json!("user"))
    );
    let events = "SELECT concat_ws(' ', module, subject_json ->> 'kind', subject_json ->> 'id', \
         subject_json ->> 'accountId', data_json) FROM keel_outbox \
         WHERE type = 'keel.principal.created' AND data_json ->> 'login' = 'anna'";
    let id = first["id"].as_str().expect("an id");
    let data = json!({ "id": id, "login": "anna", "accountId": account });
    let told = stand.rows(events).await;
    assert_eq!(told.len(), 1, "{told:?}");
    let (head, body) = told[0].split_once('{').expect("the data");
    assert_eq!(head, format!("auth keel.principal {id} {account} "));
    let body: Value = keel_sdk::serde_json::from_str(&format!("{{{body}")).expect("the data");
    assert_eq!(body, data);

    let reseller = stand.harness.principal(Who::Reseller).account_id;
    let raised = stand.staff("reseller", reseller);
    stand.admin("auth.method.update", raised).await;
    let again = entered(&stand.enter(STAFF).await);
    assert_eq!(again, first);
    assert_eq!(stand.rows(CREATED).await, created);
    assert_eq!(stand.rows(events).await.len(), 1);
    let methods = stand.rows("SELECT DISTINCT method FROM auth_session").await;
    assert_eq!(methods, [STAFF]);

    #[cfg(feature = "audit")]
    {
        let audited = "SELECT principal_login || ' ' || status FROM audit_call \
             WHERE function = 'auth.provider.finish'";
        let deadline = tokio::time::Instant::now() + PATIENCE;
        while stand.rows(audited).await.len() < 2 {
            assert!(tokio::time::Instant::now() < deadline, "nothing is audited");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert_eq!(stand.rows(audited).await, ["anna committed"; 2]);
    }
    stand.harness.finish().await;
}

#[tokio::test]
async fn a_name_in_use_or_of_the_installation_itself_never_opens_or_makes_a_login() {
    let stand = Stand::open().await;
    let a2 = stand.harness.principal(Who::A2).id;
    stand
        .execute(&format!(
            "UPDATE keel_principal SET login = 'Berta' WHERE id = '{a2}'"
        ))
        .await;
    for (told, login) in [("a1", "a1"), ("A1", "a1"), ("berta", "berta")] {
        stand.told(Some(told), &["staff"]);
        let taken = json!({ "login": login });
        stand.refused(STAFF, "auth.error.login_taken", taken).await;
    }
    let long = "a".repeat(65);
    let unfit = ["owner", "peer-x", "Plugin-x", "an na", "", long.as_str()];
    for told in unfit.map(Some).into_iter().chain([None]) {
        stand.told(told, &["staff"]);
        let unnamed = json!({ "name": "Staff" });
        stand.refused(STAFF, "auth.error.login_name", unnamed).await;
    }
    stand.harness.finish().await;
}

#[tokio::test]
async fn only_a_member_of_the_group_of_a_method_that_creates_logins_gets_and_keeps_one() {
    let stand = Stand::open().await;
    let mut linked = stand.staff("user", stand.harness.principal(Who::A1).account_id);
    let draft = linked.as_object_mut().expect("an object");
    draft.extend([
        ("id".to_owned(), json!(LINKED)),
        ("name".to_owned(), json!("Linked")),
        ("createLogin".to_owned(), json!(false)),
    ]);
    stand.method(linked).await;
    let name = |name: &str| json!({ "name": name });
    stand.told(Some("anna"), &["Staff", "guests"]);
    stand
        .refused(STAFF, "auth.error.group", name("Staff"))
        .await;
    stand.told(Some("anna"), &["staff"]);
    stand
        .refused(LINKED, "auth.error.identity_unknown", name("Linked"))
        .await;
    entered(&stand.enter(STAFF).await);
    stand.told(Some("anna"), &["guests"]);
    stand
        .refused(STAFF, "auth.error.group", name("Staff"))
        .await;
    stand.harness.finish().await;
}

#[tokio::test]
async fn an_account_that_cannot_take_the_login_leaves_no_trace_of_it() {
    let stand = Stand::open().await;
    stand.told(Some("anna"), &["staff"]);
    let account = stand.harness.principal(Who::A1).account_id;
    stand
        .admin("keel.account.suspend", json!({ "id": account }))
        .await;
    stand.refused(STAFF, ACCOUNT_INACTIVE, Value::Null).await;
    stand
        .execute(&format!(
            "UPDATE auth_method SET new_level = 'admin' WHERE id = '{STAFF}'"
        ))
        .await;
    let kind = stand
        .rows(&format!(
            "SELECT kind FROM keel_account WHERE id = '{account}'"
        ))
        .await;
    let misfit = json!({ "level": "admin", "kind": kind[0] });
    stand
        .refused(STAFF, "auth.error.level_account", misfit)
        .await;
    stand
        .execute(&format!(
            "UPDATE auth_method SET create_login = false, new_account_id = NULL, new_level = NULL \
             WHERE id = '{STAFF}'"
        ))
        .await;
    let unknown = json!({ "name": "Staff" });
    stand
        .refused(STAFF, "auth.error.identity_unknown", unknown)
        .await;
    stand.harness.finish().await;
}

#[tokio::test]
async fn two_first_sign_ins_of_one_person_at_once_make_one_login() {
    let stand = Stand::open().await;
    stand.told(Some("anna"), &["staff"]);
    let (one, other) = (stand.begin(STAFF).await, stand.begin(STAFF).await);
    let held = stand.harness.db().begin().await.expect("a transaction");
    held.execute_unprepared(&format!(
        "SELECT pg_advisory_xact_lock(hashtextextended(\
         E'auth_identity:{STAFF}\\n{}\\n{SUBJECT}', 0))",
        stand.idp.url("")
    ))
    .await
    .expect("the person is held");
    let (one, other, ()) = tokio::join!(
        stand.finish(STAFF, &one),
        stand.finish(STAFF, &other),
        async {
            stand.until_waiting(2).await;
            held.rollback().await.expect("the person is let through");
        }
    );
    assert_eq!(entered(&one), entered(&other));
    assert_eq!(stand.rows(CREATED).await.len(), 1);
    let sessions = stand.rows("SELECT principal_id FROM auth_session").await;
    assert_eq!(sessions.len(), 2);
    stand.harness.finish().await;
}

#[tokio::test]
async fn a_name_another_transaction_takes_meanwhile_is_refused_too() {
    let stand = Stand::open().await;
    stand.told(Some("anna"), &["staff"]);
    let begun = stand.begin(STAFF).await;
    let account = stand.harness.principal(Who::A2).account_id;
    let held = stand.harness.db().begin().await.expect("a transaction");
    held.execute_unprepared(&format!(
        "INSERT INTO keel_principal (id, account_id, login, level, created_at, updated_at) \
         VALUES ('{}', '{account}', 'anna', 'user', now(), now())",
        Id::generate()
    ))
    .await
    .expect("the name is taken");
    let (answer, ()) = tokio::join!(stand.finish(STAFF, &begun), async {
        stand.until_waiting(1).await;
        held.commit().await.expect("the name is kept");
    });
    assert_eq!(answer.status, 409, "{}", answer.body);
    let error = &answer.json()["error"];
    assert_eq!(error["key"], json!("auth.error.login_taken"));
    assert_eq!(stand.rows(CREATED).await, [""; 0]);
    stand.harness.finish().await;
}

#[tokio::test]
async fn a_person_linked_to_another_login_meanwhile_starts_again_and_enters_that_login() {
    let stand = Stand::open().await;
    stand.told(Some("anna"), &["staff"]);
    let begun = stand.begin(STAFF).await;
    let a2 = stand.harness.principal(Who::A2).id;
    let logins = "SELECT login FROM keel_principal ORDER BY login";
    let before = stand.rows(logins).await;
    let held = stand.harness.db().begin().await.expect("a transaction");
    held.execute_unprepared(&format!(
        "INSERT INTO auth_identity (id, method_id, principal_id, issuer, subject, created_at) \
         VALUES ('meanwhile', '{STAFF}', '{a2}', '{}', '{SUBJECT}', now())",
        stand.idp.url("")
    ))
    .await
    .expect("the person is linked");
    let (answer, ()) = tokio::join!(stand.finish(STAFF, &begun), async {
        stand.until_waiting(1).await;
        held.commit().await.expect("the link is kept");
    });
    assert_eq!(answer.status, 401, "{}", answer.body);
    assert_eq!(answer.json()["error"]["key"], json!("auth.error.flow"));
    assert!(answer.session_cookie().is_none(), "{}", answer.body);
    assert_eq!(stand.rows(logins).await, before);
    assert_eq!(entered(&stand.enter(STAFF).await)["login"], json!("a2"));
    stand.harness.finish().await;
}
