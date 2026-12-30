use keel::prelude::*;
use keel_testkit::{Who, tokio};

use crate::support::{Site, panel};

type Item = (String, Vec<String>);

fn items_of(boot: &Value, group: &str) -> Vec<Item> {
    let text = |value: &Value| value.as_str().expect("a string").to_owned();
    boot["menu"]
        .as_array()
        .expect("groups")
        .iter()
        .find(|candidate| candidate["id"] == group)
        .expect("the group is in the menu")["items"]
        .as_array()
        .expect("items")
        .iter()
        .map(|item| {
            let tabs = item["children"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|tab| text(&tab["path"]))
                .collect();
            (text(&item["path"]), tabs)
        })
        .collect()
}

fn expected(items: &[(&str, &[&str])]) -> Vec<Item> {
    items
        .iter()
        .map(|(path, tabs)| {
            (
                (*path).to_owned(),
                tabs.iter().map(|tab| (*tab).to_owned()).collect(),
            )
        })
        .collect()
}

#[tokio::test]
async fn the_panel_menu_gathers_the_screens_into_sections_and_only_an_administrator_finds_services_and_config_files_under_the_server()
 {
    let site = Site::new();
    let harness = panel(&site).await;
    let http = harness.http().await;
    let mut seen = Vec::new();
    let mut server = Vec::new();
    let mut settings = Vec::new();
    for who in [Who::Admin, Who::A1, Who::Reseller] {
        let answer = http.get(who, "/api/v1/boot").await;
        assert_eq!(answer.status, 200, "{}", answer.body);
        let boot = answer.json();
        let copies = boot["menu"]
            .as_array()
            .expect("groups")
            .iter()
            .flat_map(|group| group["items"].as_array().into_iter().flatten())
            .flat_map(|item| item["children"].as_array().into_iter().flatten())
            .find(|entry| entry["path"] == "panel/backup/backups")
            .expect("the copies are in the menu");
        assert_eq!(copies["func"], "hosting.backup.overview", "{who:?}");
        seen.push(items_of(&boot, "panel"));
        server.push(items_of(&boot, "monitor"));
        settings.push(boot["menu"].to_string());
    }
    http.stop().await.expect("the server stops");
    harness.finish().await;
    let [admin, user, reseller]: [Vec<Item>; 3] = seen.try_into().expect("three menus");
    assert_eq!(
        admin,
        expected(&[
            ("panel/apps", &[]),
            ("panel/web", &["panel/web/sites", "panel/web/certificates"]),
            ("panel/files", &[]),
            ("panel/ftp", &[]),
            (
                "panel/db",
                &[
                    "panel/db/databases",
                    "panel/db/database-users",
                    "panel/db/servers"
                ]
            ),
            (
                "panel/mail",
                &["panel/mail/mail-domains", "panel/mail/mailboxes"]
            ),
            (
                "panel/backup",
                &[
                    "panel/backup/backups",
                    "panel/backup/rules",
                    "panel/backup/storages"
                ]
            ),
            #[cfg(feature = "access")]
            ("panel/schedule", &[]),
            ("panel/users", &[]),
        ])
    );
    let below: &[(&str, &[&str])] = &[("monitor/problems", &[]), ("monitor/tasks", &[])];
    assert_eq!(
        server,
        [
            expected(&[
                ("monitor/problems", &[]),
                ("monitor/services", &[]),
                ("monitor/addresses", &[]),
                ("monitor/health", &[]),
                ("monitor/tasks", &[]),
                ("monitor/schedule", &[]),
                ("monitor/server-log", &[]),
                ("monitor/config", &[]),
            ]),
            expected(below),
            expected(below),
        ]
    );
    let paths: Vec<&str> = user.iter().map(|(path, _)| path.as_str()).collect();
    assert_eq!(
        paths,
        [
            "panel/web",
            "panel/files",
            "panel/ftp",
            "panel/db",
            "panel/mail",
            "panel/backup",
            #[cfg(feature = "access")]
            "panel/schedule",
            "panel/users"
        ]
    );
    assert!(
        settings
            .iter()
            .all(|menu| !menu.contains("system/backup-storages"))
    );
    for below in [&user, &reseller] {
        let backup = below
            .iter()
            .find(|(path, _)| path == "panel/backup")
            .expect("the backup section");
        assert_eq!(
            backup.1,
            ["panel/backup/backups", "panel/backup/backup-schedules"]
        );
        let db = below
            .iter()
            .find(|(path, _)| path == "panel/db")
            .expect("the database section");
        assert_eq!(db.1, ["panel/db/databases", "panel/db/database-users"]);
    }
}
