use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::types::{AssistantRight, ErrorCode};
use keel_system::audit::api::Flush;
use keel_testkit::{CallOptions, Harness, Reply, Who, tokio};

use crate::stops::switch;
use crate::support::{
    Site, composed, composed_data, composed_ftp, data, eventually, panel, rows, run_job,
};

const LIST: &str = "hosting.service.list";
const POLL_JOB: &str = "notify.problems.poll";
const COLLECT_JOB: &str = "stats.collect";
const OPEN_DOWN: &str = "SELECT subject || ' ' || severity || ' ' || (params_json->>'state') FROM notify_problem WHERE key = 'hosting.service.down' AND open ORDER BY subject";

fn listed(reply: &Reply) -> Vec<String> {
    data(reply)["data"]
        .as_array()
        .expect("the rows")
        .iter()
        .map(|row| {
            format!(
                "{} {} {} {}",
                row["name"].as_str().expect("a name"),
                row["state"].as_str().expect("a state"),
                row["memoryMib"],
                row["since"]
            )
        })
        .collect()
}

async fn list(harness: &Harness) -> Vec<String> {
    listed(&harness.call(Who::Admin, LIST, json!({})).await)
}

fn systemctl(site: &Site) -> Vec<String> {
    site.calls()
        .into_iter()
        .filter(|line| {
            line.starts_with("systemctl ")
                && !line.contains(" show ")
                && !line.contains(" list-unit-files ")
        })
        .collect()
}

#[tokio::test]
async fn a_listed_service_restarts_and_an_unlisted_one_is_refused() {
    let site = Site::new();
    let harness = panel(&site).await;
    let running = |name: &str| format!("{name} active 7 \"2026-09-21T14:13:20Z\"");
    assert_eq!(
        list(&harness).await,
        [
            running("dovecot"),
            running("named"),
            running("nginx"),
            running("php8.3-fpm"),
            running("php8.4-fpm"),
            running("postfix"),
        ]
    );

    let restarted = harness
        .call(
            Who::Admin,
            "hosting.service.restart",
            json!({ "name": "nginx" }),
        )
        .await;
    assert_eq!(data(&restarted), &json!({ "name": "nginx" }));
    let reloaded = harness
        .call(
            Who::Admin,
            "hosting.service.reload",
            json!({ "name": "php8.4-fpm" }),
        )
        .await;
    assert_eq!(data(&reloaded), &json!({ "name": "php8.4-fpm" }));

    let refused = harness
        .call(
            Who::Admin,
            "hosting.service.restart",
            json!({ "name": "sshd" }),
        )
        .await;
    let error = refused.error().expect("an unlisted service is refused");
    assert_eq!(error.code, ErrorCode::Forbidden, "{error:?}");
    assert_eq!(error.key, "host.error.policy");
    for who in [Who::A1, Who::Reseller] {
        let refused = harness
            .call(who, "hosting.service.restart", json!({ "name": "nginx" }))
            .await;
        assert!(refused.error().is_some(), "{who:?} restarted nginx");
        assert!(harness.call(who, LIST, json!({})).await.error().is_some());
    }
    assert_eq!(
        systemctl(&site),
        ["systemctl restart nginx", "systemctl reload php8.4-fpm"]
    );
    harness.finish().await;
}

#[tokio::test]
async fn an_assistant_with_the_right_to_change_restarts_a_service_and_does_nothing_else_to_it() {
    let site = Site::new();
    let harness = composed(&site)
        .module(&keel_system::audit::MODULE)
        .boot()
        .await;
    let nginx = json!({ "name": "nginx" });
    let reading = harness.assistant(Who::Admin, &[]);
    let acting = harness.assistant(
        Who::Admin,
        &[AssistantRight::Change, AssistantRight::Remove],
    );
    for (assistant, function) in [
        (&reading, "hosting.service.restart"),
        (&acting, "hosting.service.start"),
        (&acting, "hosting.service.stop"),
        (&acting, "hosting.service.reload"),
    ] {
        let reply = harness
            .call_as_principal(assistant, function, nginx.clone())
            .await;
        assert_eq!(
            reply.error().expect("a refusal").key,
            "keel.error.token_scope",
            "{function}"
        );
    }

    let options = CallOptions {
        request_id: Some("req-assistant".to_owned()),
        ..CallOptions::default()
    };
    let restarted = harness
        .call_with(&acting, "hosting.service.restart", nginx.clone(), options)
        .await;
    assert_eq!(data(&restarted), &nginx);
    assert_eq!(systemctl(&site), ["systemctl restart nginx"]);
    harness
        .registry()
        .services()
        .get::<Flush>()
        .expect("the audit module provides the flush")
        .flush()
        .await
        .expect("the audit is written");
    assert_eq!(
        harness.unmarked("req-assistant").await,
        Vec::<String>::new()
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_stopped_service_raises_a_problem_the_next_poll_clears() {
    let site = Site::new();
    let harness = panel(&site).await;
    run_job(&harness, POLL_JOB).await;
    assert!(rows(&harness, OPEN_DOWN).await.is_empty());

    let stopped = harness
        .call(
            Who::Admin,
            "hosting.service.stop",
            json!({ "name": "postfix" }),
        )
        .await;
    assert_eq!(data(&stopped), &json!({ "name": "postfix" }));
    assert!(
        list(&harness)
            .await
            .contains(&"postfix inactive null null".to_owned())
    );
    run_job(&harness, POLL_JOB).await;
    assert_eq!(
        rows(&harness, OPEN_DOWN).await,
        ["postfix warning inactive"]
    );

    let started = harness
        .call(
            Who::Admin,
            "hosting.service.start",
            json!({ "name": "postfix" }),
        )
        .await;
    assert_eq!(data(&started), &json!({ "name": "postfix" }));
    run_job(&harness, POLL_JOB).await;
    assert!(rows(&harness, OPEN_DOWN).await.is_empty());
    assert_eq!(
        systemctl(&site),
        ["systemctl stop postfix", "systemctl start postfix"]
    );
    harness.finish().await;
}

#[tokio::test]
async fn the_memory_and_uptime_of_every_running_service_are_sampled_per_service() {
    let site = Site::new();
    site.stop("dovecot");
    let now: DateTime<Utc> = "2026-09-24T00:05:00Z".parse().expect("an instant");
    let harness = composed(&site).clock(now).boot().await;
    run_job(&harness, COLLECT_JOB).await;
    let samples = rows(
        &harness,
        "SELECT DISTINCT key || ' ' || subject || ' ' || (value >= 0)::text FROM stats_sample WHERE key LIKE 'hosting.service.%' ORDER BY 1",
    )
    .await;
    let mut expected = Vec::new();
    for key in ["hosting.service.memory", "hosting.service.uptime"] {
        for name in ["named", "nginx", "php8.3-fpm", "php8.4-fpm", "postfix"] {
            expected.push(format!("{key} {name} true"));
        }
    }
    assert_eq!(samples, expected);
    assert_eq!(
        rows(
            &harness,
            "SELECT DISTINCT key || ' ' || value::text FROM stats_sample WHERE key LIKE 'hosting.service.%' ORDER BY 1"
        )
        .await,
        ["hosting.service.memory 7340032", "hosting.service.uptime 208300"]
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_service_of_a_turned_off_part_is_started_only_by_turning_the_part_on() {
    let site = Site::new();
    let harness = composed_ftp(&site).boot().await;
    let vsftpd = async || {
        let page = harness.call(Who::Admin, LIST, json!({})).await;
        let rows = data(&page)["data"].as_array().expect("the rows").clone();
        let row = rows.into_iter().find(|row| row["name"] == "vsftpd");
        let row = row.expect("vsftpd is listed");
        [
            "state",
            "component",
            "componentOff",
            "stoppedByComponent",
            "componentIds",
            "turnsOn",
        ]
        .map(|key| row[key].clone())
    };
    let turn = async |func: &str, params: Value, rests: bool| {
        data(&harness.call(Who::Admin, func, params).await);
        eventually("vsftpd follows its part", async || {
            site.path("stopped-vsftpd").exists() == rests
        })
        .await;
    };
    let act = async |verb: &str| {
        let func = format!("hosting.service.{verb}");
        harness
            .call(Who::Admin, &func, json!({ "name": "vsftpd" }))
            .await
    };
    let ftp = json!(["hosting.ftp"]);

    turn("keel.component.off", json!({ "ids": ftp }), true).await;
    assert_eq!(
        vsftpd().await,
        [
            json!("inactive"),
            json!("FTP server is turned off"),
            json!(true),
            json!(true),
            ftp.clone(),
            json!("FTP server"),
        ]
    );
    let before = systemctl(&site);
    for verb in ["start", "restart", "reload"] {
        let refused = act(verb).await;
        let error = refused.error().expect("the part is turned off");
        assert_eq!(error.code, ErrorCode::Conflict, "{verb}: {error:?}");
        assert_eq!(error.key, "hosting.service.error.component_off");
        assert_eq!(error.params["name"], "FTP server");
    }
    assert_eq!(systemctl(&site), before);
    data(&act("stop").await);

    turn(
        "keel.component.off",
        json!({ "ids": ["hosting.site"] }),
        true,
    )
    .await;
    let both = vsftpd().await;
    assert_eq!(
        [both[4].clone(), both[5].clone()],
        [
            json!(["hosting.site", "hosting.ftp"]),
            json!("Web server, FTP server")
        ]
    );
    let php = json!({ "name": "php8.4-fpm" });
    let refused = harness.call(Who::Admin, "hosting.service.start", php).await;
    let error = refused.error().expect("the web server is turned off");
    assert_eq!(error.key, "hosting.service.error.component_off");
    assert_eq!(error.params["name"], "Web server");
    turn("keel.component.on", json!({ "ids": both[4] }), false).await;
    let on = [
        json!("active"),
        json!("FTP server"),
        json!(false),
        json!(false),
        Value::Null,
        Value::Null,
    ];
    assert_eq!(vsftpd().await, on);
    data(&act("restart").await);

    let hide = json!({ "ids": ftp, "hide": true });
    turn("keel.component.off", hide, false).await;
    assert_eq!(vsftpd().await, on);
    data(&act("restart").await);
    harness.finish().await;
}

#[tokio::test]
async fn mariadb_turned_off_alone_is_no_problem_and_its_row_leads_back_to_it() {
    let site = Site::new();
    let harness = composed_data(&site).boot().await;
    let mariadb = json!({ "name": "mariadb" });
    let row = async || {
        let page = harness.call(Who::Admin, LIST, json!({})).await;
        let rows = data(&page)["data"].as_array().expect("the rows").clone();
        let row = rows.into_iter().find(|row| row["name"] == "mariadb");
        let row = row.expect("mariadb is listed");
        ["state", "component", "componentIds", "turnsOn"].map(|key| row[key].clone())
    };
    data(
        &harness
            .call(Who::Admin, "hosting.service.stop", mariadb.clone())
            .await,
    );
    run_job(&harness, POLL_JOB).await;
    assert_eq!(
        rows(&harness, OPEN_DOWN).await,
        ["mariadb warning inactive"]
    );

    let program = "hosting.database:mariadb";
    switch(&harness, "off", program).await;
    run_job(&harness, POLL_JOB).await;
    assert!(rows(&harness, OPEN_DOWN).await.is_empty());
    assert_eq!(
        row().await,
        [
            json!("inactive"),
            json!("MariaDB is turned off"),
            json!([program]),
            json!("MariaDB"),
        ]
    );
    let refused = harness
        .call(Who::Admin, "hosting.service.start", mariadb)
        .await;
    let error = refused.error().expect("MariaDB is turned off");
    assert_eq!(error.key, "hosting.service.error.component_off");
    assert_eq!(error.params["name"], "MariaDB");

    switch(&harness, "on", program).await;
    assert_eq!(
        row().await,
        [
            json!("active"),
            json!("Databases"),
            Value::Null,
            Value::Null
        ]
    );
    harness.finish().await;
}
