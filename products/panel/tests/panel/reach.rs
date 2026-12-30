use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use keel::prelude::*;
use keel::sdk::runtime::CallBuilder;
use keel::sdk::sea_orm::{ConnectionTrait, Database, DbBackend, Statement};
use keel::sdk::system::{Client, PasswordMoment, ReachCaller, SignInReach};
use keel_testkit::{Answer, Harness, TestHttp, Who, tokio};

use crate::support::{Site, composed, data};

const PASSWORD: &str = "a long enough password";
const JSON: (&str, &str) = ("content-type", "application/json");

struct Caller {
    name: &'static str,
    header: (&'static str, String),
    nested: bool,
}

async fn seed(harness: &Harness, account: Id, name: &str, principal: Option<Id>) -> String {
    let id = Id::generate().to_string();
    harness
        .db()
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "INSERT INTO hosting_user (id, account_id, name, home, shell, state, on_host, principal_id, created_at, updated_at) VALUES ($1, $2, $3, $4, false, 'active', true, $5, now(), now())",
            [
                id.as_str().into(),
                account.to_string().into(),
                name.into(),
                format!("/var/www/{name}").into(),
                principal.map(|id| id.to_string()).into(),
            ],
        ))
        .await
        .expect("the row of a hosting user");
    id
}

async fn post(http: &TestHttp, header: &(&str, String), func: &str, params: Value) -> Answer {
    http.request(
        "POST",
        &format!("/api/v1/call/{func}"),
        &[(header.0, header.1.as_str()), JSON],
        Some(&params.to_string()),
    )
    .await
}

async fn login(http: &TestHttp, who: Who) -> (&'static str, String) {
    let answer = http
        .request(
            "POST",
            "/api/v1/call/auth.login",
            &[JSON],
            Some(&json!({ "login": who.login(), "password": PASSWORD }).to_string()),
        )
        .await;
    assert_eq!(answer.status, 200, "{who}: {}", answer.body);
    ("cookie", answer.session_cookie().expect("a session cookie"))
}

async fn flags(http: &TestHttp, caller: &Caller) -> BTreeMap<String, (bool, bool, String)> {
    let listed = post(http, &caller.header, "hosting.user.list", json!({})).await;
    assert_eq!(listed.status, 200, "{}: {}", caller.name, listed.body);
    listed.json()["data"]["data"]
        .as_array()
        .expect("rows")
        .iter()
        .map(|row| {
            (
                row["name"].as_str().expect("a name").to_owned(),
                (
                    row["canSetPassword"].as_bool().expect("canSetPassword"),
                    row["canEnter"].as_bool().expect("canEnter"),
                    row["principalId"].as_str().unwrap_or_default().to_owned(),
                ),
            )
        })
        .collect()
}

async fn answers(http: &TestHttp, caller: &Caller, principal: &str) -> (bool, bool) {
    let entered = post(
        http,
        &caller.header,
        "auth.su",
        json!({ "principal": principal }),
    )
    .await;
    if entered.status == 200 {
        let exited = post(http, &caller.header, "auth.su.exit", json!({})).await;
        assert_eq!(exited.status, 200, "{}: {}", caller.name, exited.body);
    }
    let set = post(
        http,
        &caller.header,
        "auth.password.set",
        json!({ "principal": principal, "password": PASSWORD }),
    )
    .await;
    (set.status == 200, entered.status == 200)
}

#[tokio::test]
async fn the_list_offers_what_auth_su_and_auth_password_set_would_do_for_every_kind_of_caller() {
    let site = Site::new();
    let harness = composed(&site).boot().await;
    let accounts = harness.fixtures().accounts.clone();
    for who in [Who::Admin, Who::Reseller, Who::A1] {
        let id = harness.principal(who).id;
        data(
            &harness
                .call(
                    Who::Owner,
                    "auth.password.set",
                    json!({ "principal": id, "password": PASSWORD }),
                )
                .await,
        );
    }
    let id = |who| Some(harness.principal(who).id);
    let alice = seed(&harness, accounts.a1, "alice", id(Who::A1)).await;
    seed(&harness, accounts.reseller, "res", id(Who::Reseller)).await;
    seed(&harness, accounts.root, "adm", id(Who::Admin)).await;
    seed(&harness, accounts.a2, "foreign", id(Who::Unrelated)).await;
    let none = seed(&harness, accounts.a2, "none", None).await;
    let read = async |who, id: &str| {
        data(
            &harness
                .call(who, "hosting.user.values", json!({ "id": id }))
                .await,
        )
        .clone()
    };
    let linked = read(Who::Reseller, &alice).await;
    assert_eq!(
        linked["passwordSet"],
        json!(harness.clock().now().format("%b %-d, %Y").to_string())
    );
    assert_eq!(linked["loginHint"], json!("The login cannot be changed"));
    assert_eq!(linked["home"], json!("/var/www/alice"));
    assert_eq!(read(Who::Reseller, &none).await["passwordSet"], json!(null));
    assert_eq!(read(Who::A1, &alice).await["passwordSet"], json!(null));
    let http = harness.http().await;

    let admin = Caller {
        name: "admin",
        header: login(&http, Who::Admin).await,
        nested: false,
    };
    check(
        &http,
        &admin,
        &[
            ("adm", false, false),
            ("alice", true, true),
            ("foreign", true, true),
            ("none", false, false),
            ("res", true, true),
        ],
    )
    .await;
    let reseller = Caller {
        name: "reseller",
        header: login(&http, Who::Reseller).await,
        nested: false,
    };
    check(
        &http,
        &reseller,
        &[
            ("alice", true, true),
            ("foreign", false, false),
            ("none", false, false),
            ("res", false, false),
        ],
    )
    .await;
    let user = Caller {
        name: "user",
        header: login(&http, Who::A1).await,
        nested: false,
    };
    check(&http, &user, &[("alice", false, false)]).await;
    let token = post(
        &http,
        &admin.header,
        "auth.token.create",
        json!({ "name": "reach" }),
    )
    .await;
    assert_eq!(token.status, 200, "{}", token.body);
    let token = Caller {
        name: "token",
        header: (
            "authorization",
            format!(
                "Bearer {}",
                token.json()["data"]["token"].as_str().expect("a token")
            ),
        ),
        nested: false,
    };
    check(
        &http,
        &token,
        &[
            ("adm", false, false),
            ("alice", true, false),
            ("foreign", true, false),
            ("none", false, false),
            ("res", true, false),
        ],
    )
    .await;
    let nested = Caller {
        name: "nested",
        header: login(&http, Who::Admin).await,
        nested: true,
    };
    let entered = post(
        &http,
        &nested.header,
        "auth.su",
        json!({ "principal": harness.principal(Who::Reseller).id }),
    )
    .await;
    assert_eq!(entered.status, 200, "{}", entered.body);
    check(
        &http,
        &nested,
        &[
            ("alice", true, false),
            ("foreign", false, false),
            ("none", false, false),
            ("res", false, false),
        ],
    )
    .await;

    let grant = harness
        .call(
            Who::Admin,
            "auth.grant.set",
            json!({ "principal": harness.principal(Who::Reseller).id, "key": "auth.su", "granted": false }),
        )
        .await;
    data(&grant);
    let without = Caller {
        name: "reseller without auth.su",
        header: login(&http, Who::Reseller).await,
        nested: false,
    };
    check(
        &http,
        &without,
        &[
            ("alice", true, false),
            ("foreign", false, false),
            ("none", false, false),
            ("res", false, false),
        ],
    )
    .await;
    http.stop().await.expect("the server stops");
    harness.finish().await;
}

async fn check(http: &TestHttp, caller: &Caller, rows: &[(&str, bool, bool)]) {
    let listed = flags(http, caller).await;
    let names: Vec<&str> = listed.keys().map(String::as_str).collect();
    let wanted: Vec<&str> = rows.iter().map(|(name, ..)| *name).collect();
    assert_eq!(names, wanted, "{}", caller.name);
    for (name, password, enter) in rows {
        let (shown_password, shown_enter, principal) = &listed[*name];
        assert_eq!(
            (*shown_password, *shown_enter),
            (*password, *enter),
            "{} offers on {name}",
            caller.name
        );
        if principal.is_empty() {
            continue;
        }
        assert_eq!(
            answers(http, caller, principal).await,
            (*password, *enter),
            "{} is answered on {name}",
            caller.name
        );
        if caller.nested {
            let still = post(http, &caller.header, "hosting.user.list", json!({})).await;
            assert_eq!(
                still.json()["meta"]["principal"]["actor"]["login"],
                json!("admin"),
                "{}",
                still.body
            );
        }
    }
}

#[tokio::test]
async fn a_page_of_principals_is_answered_by_one_statement_and_an_unknown_one_as_out_of_reach() {
    let site = Site::new();
    let harness = composed(&site).boot().await;
    let reach = harness
        .registry()
        .services()
        .get::<dyn SignInReach>()
        .expect("auth answers the reach");
    let statements = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&statements);
    let mut connection = Database::connect(harness.database().url())
        .await
        .expect("a connection of the test");
    connection.set_metric_callback(move |_| {
        counted.fetch_add(1, Ordering::SeqCst);
    });
    let admin = harness.principal(Who::Admin).clone();
    let handle = CallBuilder::new(admin, "req-reach")
        .client(Some(Client {
            session: Some("a session".to_owned()),
            ..Client::default()
        }))
        .read(connection);
    let call = handle.call(json!({}));
    let unknown = Id::generate();
    let page = [
        harness.principal(Who::A1).id,
        harness.principal(Who::A2).id,
        harness.principal(Who::Reseller).id,
        harness.principal(Who::Unrelated).id,
        unknown,
    ];
    let answered = reach
        .reach(ReachCaller::of(&call), &page, call.db())
        .await
        .expect("the reach of a page");
    assert_eq!(statements.load(Ordering::SeqCst), 1);
    assert_eq!(answered.len(), page.len());
    assert!(
        page[..4]
            .iter()
            .all(|id| answered[id].password && answered[id].enter)
    );
    assert!(!answered[&unknown].password && !answered[&unknown].enter);

    let never = reach
        .password_set_at(ReachCaller::of(&call), page[0], call.db())
        .await
        .expect("the moment of a password");
    assert_eq!(never, Some(PasswordMoment::Never));
    assert_eq!(
        reach
            .password_set_at(ReachCaller::of(&call), unknown, call.db())
            .await
            .expect("an unknown principal"),
        None
    );
    harness.finish().await;
}

#[tokio::test]
async fn the_list_names_auth_su_first_in_the_row_and_it_answers_with_a_delegation_for_that_login() {
    let site = Site::new();
    let harness = composed(&site).boot().await;
    let accounts = harness.fixtures().accounts.clone();
    data(
        &harness
            .call(
                Who::Owner,
                "auth.password.set",
                json!({ "principal": harness.principal(Who::Admin).id, "password": PASSWORD }),
            )
            .await,
    );
    data(
        &harness
            .call(
                Who::Owner,
                "auth.password.set",
                json!({ "principal": harness.principal(Who::A1).id, "password": PASSWORD }),
            )
            .await,
    );
    let alice_login = harness.principal(Who::A1).id;
    seed(&harness, accounts.a1, "alice", Some(alice_login)).await;
    let http = harness.http().await;
    let admin = Caller {
        name: "admin",
        header: login(&http, Who::Admin).await,
        nested: false,
    };
    let served = http
        .request(
            "GET",
            "/api/v1/functions/hosting.user.list",
            &[(admin.header.0, admin.header.1.as_str())],
            None,
        )
        .await;
    assert_eq!(served.status, 200, "{}", served.body);
    let descriptor = served.json();
    let ui = &descriptor["ui"];
    assert_eq!(ui["row_actions"][0], json!("enter"));
    let action = ui["actions"]
        .as_array()
        .expect("actions")
        .iter()
        .find(|action| action["id"] == json!("enter"))
        .expect("the action enter");
    assert_eq!(action["function"], json!("auth.su"));
    assert_eq!(action["params"], json!({ "principal": "$principalId" }));
    assert_eq!(action["icon"], json!("log-in"));
    assert_eq!(
        action["hidden_if"],
        json!({ "not": { "truthy": "canEnter" } })
    );
    assert!(action.get("confirm").is_none(), "{action}");
    let listed = flags(&http, &admin).await;
    let (_, enter, principal) = &listed["alice"];
    assert!(*enter);
    let entered = post(
        &http,
        &admin.header,
        "auth.su",
        json!({ "principal": principal }),
    )
    .await;
    assert_eq!(entered.status, 200, "{}", entered.body);
    let delegation = &entered.json()["data"]["principal"];
    assert_eq!(delegation["id"], json!(principal));
    assert_eq!(delegation["actor"]["login"], json!("admin"));
    assert_eq!(delegation["actor"]["via"], json!("su"));

    let client = Caller {
        name: "client",
        header: login(&http, Who::A1).await,
        nested: false,
    };
    let listed = flags(&http, &client).await;
    assert!(!listed["alice"].1, "a client is not offered the sign-in");
    http.stop().await.expect("the server stops");
    harness.finish().await;
}

#[tokio::test]
async fn an_administrator_under_the_login_of_a_user_gives_the_shell_only_after_leaving_it() {
    let site = Site::new();
    let harness = composed(&site).boot().await;
    let user = harness.principal(Who::A1);
    let alice = seed(&harness, user.account_id, "alice", Some(user.id)).await;
    data(
        &harness
            .call(
                Who::Owner,
                "auth.password.set",
                json!({ "principal": harness.principal(Who::Admin).id, "password": PASSWORD }),
            )
            .await,
    );
    let http = harness.http().await;
    let admin = login(&http, Who::Admin).await;
    let wanted = json!({ "id": alice, "shell": true });
    let entered = post(&http, &admin, "auth.su", json!({ "principal": user.id })).await;
    assert_eq!(entered.status, 200, "{}", entered.body);
    let refused = post(&http, &admin, "hosting.user.edit", wanted.clone()).await;
    assert_eq!(refused.status, 403, "{}", refused.body);
    let error = refused.json()["error"].clone();
    assert_eq!(error["code"], json!("forbidden_field"));
    assert_eq!(error["fields"][0]["path"], json!("shell"));
    let exited = post(&http, &admin, "auth.su.exit", json!({})).await;
    assert_eq!(exited.status, 200, "{}", exited.body);
    let given = post(&http, &admin, "hosting.user.edit", wanted).await;
    assert_eq!(given.status, 200, "{}", given.body);
    assert_eq!(given.json()["data"]["shell"], json!(true));
    http.stop().await.expect("the server stops");
    harness.finish().await;
}
