use keel_sdk::prelude::*;
use keel_system::audit::api::Flush;
use keel_system::{audit, auth, backup, cron, notify, settings, tasks, update};
use keel_testkit::{Harness, TestHttp, Who, tokio};

const PASSWORD: &str = "correct-horse";
const JSON: (&str, &str) = ("content-type", "application/json");

async fn boot() -> (Harness, TestHttp) {
    let harness = Harness::new()
        .module(&auth::MODULE)
        .module(&settings::MODULE)
        .module(&audit::MODULE)
        .module(&tasks::MODULE)
        .module(&backup::MODULE)
        .module(&cron::MODULE)
        .module(&notify::MODULE)
        .module(&update::MODULE)
        .boot()
        .await;
    let http = harness.http().await;
    (harness, http)
}

async fn boot_of(http: &TestHttp, who: Who) -> Value {
    let answer = http.get(who, "/api/v1/boot").await;
    assert_eq!(answer.status, 200, "{}", answer.body);
    answer.json()
}

fn arranged(boot: &Value) -> Vec<(String, bool)> {
    boot["dashboard"]
        .as_array()
        .expect("the dashboard")
        .iter()
        .map(|widget| {
            (
                widget["func"].as_str().expect("a function").to_owned(),
                widget["aside"] == json!(true),
            )
        })
        .collect()
}

fn funcs(boot: &Value) -> Vec<String> {
    let mut funcs: Vec<String> = boot["dashboard"]
        .as_array()
        .expect("the dashboard")
        .iter()
        .map(|widget| widget["func"].as_str().expect("a function").to_owned())
        .collect();
    funcs.sort();
    funcs
}

fn tiles(boot: &Value) -> Vec<(String, Option<String>)> {
    boot["shortcuts"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|tile| {
            (
                tile["screen"].as_str().expect("a screen").to_owned(),
                tile["badge"].as_str().map(str::to_owned),
            )
        })
        .collect()
}

#[tokio::test]
async fn the_platform_cards_and_tiles_reach_an_administrator_and_the_account_cards_reach_everyone_else()
 {
    let (harness, http) = boot().await;
    let admin = boot_of(&http, Who::Admin).await;
    assert_eq!(
        funcs(&admin),
        [
            "audit.list",
            "auth.session.active",
            "keel.widget.accounts",
            "notify.problem.list",
            "task.list",
            "update.about",
            "update.notes"
        ]
    );
    assert_eq!(
        tiles(&admin),
        [
            ("backup.create".to_owned(), None),
            ("update.check".to_owned(), Some("update.badge".to_owned()))
        ]
    );
    let left = [
        "keel.widget.accounts",
        "update.about",
        "auth.session.active",
        "task.list",
        "update.notes",
    ];
    let right = ["notify.problem.list", "audit.list"];
    let arranged = arranged(&admin);
    for (func, aside) in &arranged {
        assert_eq!(*aside, right.contains(&func.as_str()), "{func}");
    }
    let placed: Vec<&str> = arranged.iter().map(|(func, _)| func.as_str()).collect();
    assert_eq!(placed, [&left[..], &right[..]].concat());
    let signins = admin["dashboard"]
        .as_array()
        .expect("the dashboard")
        .iter()
        .find(|widget| widget["func"] == json!("audit.list"))
        .expect("the sign-ins");
    assert_eq!(
        signins["query"]["filters"],
        json!([{ "key": "function", "value": "auth.login" }])
    );
    let reseller = boot_of(&http, Who::Reseller).await;
    assert_eq!(
        funcs(&reseller),
        ["auth.session.active", "keel.widget.accounts", "task.list"]
    );
    let user = boot_of(&http, Who::A1).await;
    assert_eq!(funcs(&user), ["auth.session.active", "task.list"]);
    for boot in [&reseller, &user] {
        assert!(tiles(boot).is_empty());
    }
    http.stop().await.expect("the server stops");
    harness.finish().await;
}

#[tokio::test]
async fn sign_ins_are_rows_of_the_root_account_so_only_an_administrator_reads_them_and_nobody_else_reads_an_address()
 {
    let (harness, http) = boot().await;
    for who in [Who::A1, Who::Reseller] {
        let set = harness
            .call(
                Who::Owner,
                "auth.password.set",
                json!({ "principal": harness.principal(who).id, "password": PASSWORD }),
            )
            .await;
        assert!(set.data().is_some(), "{who}: {:?}", set.error());
    }
    for (login, password, status) in [("a1", PASSWORD, 200), ("a1", "wrong-horse", 401)] {
        let answer = http
            .request(
                "POST",
                "/api/v1/call/auth.login",
                &[JSON, ("x-forwarded-for", "198.51.100.7")],
                Some(&json!({ "login": login, "password": password }).to_string()),
            )
            .await;
        assert_eq!(answer.status, status, "{}", answer.body);
    }
    harness
        .registry()
        .services()
        .get::<Flush>()
        .expect("the audit module provides Flush")
        .flush()
        .await
        .expect("the trail is flushed");
    let filters = json!([{ "key": "function", "op": "eq", "value": "auth.login" }]);
    let totals = async |who: Who| {
        let reply = harness
            .call(who, "audit.list", json!({ "filters": filters }))
            .await;
        reply
            .data()
            .unwrap_or_else(|| panic!("audit.list as {who}: {:?}", reply.error()))["total"]
            .as_u64()
            .expect("a total")
    };
    assert_eq!(totals(Who::Admin).await, 2);
    for who in [Who::Reseller, Who::A1, Who::A2, Who::Unrelated] {
        assert_eq!(totals(who).await, 0, "{who} read a sign-in");
    }
    http.stop().await.expect("the server stops");
    harness.finish().await;
}
