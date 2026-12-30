use std::fs;

use keel_containers_apps::{Fault, Texts, catalog, read, sum};

const APP: &str = include_str!("../catalog/wordpress/app.yaml");
const SETUP: &str = include_str!("../catalog/wordpress/setup.yaml");
const COMPOSE: &str = include_str!("../catalog/wordpress/compose.yaml");
const FILES: &[(&str, &str)] = &[
    ("setup.php", include_str!("../catalog/wordpress/setup.php")),
    (
        "workers.conf",
        include_str!("../catalog/wordpress/workers.conf"),
    ),
    (
        "limits.ini",
        include_str!("../catalog/wordpress/limits.ini"),
    ),
];
const REVISIONS: &str = include_str!("../catalog/revisions.txt");
const PORTS: &str = r#"ports: ["127.0.0.1:${PORT}:80"]"#;
const UPGRADE: &str = r#"MARIADB_AUTO_UPGRADE: "1""#;
const WEB_LIMIT: &str = "mem_limit: 768m\n";

struct Example {
    app: String,
    setup: String,
    compose: String,
}

impl Example {
    fn new() -> Self {
        Self {
            app: APP.to_owned(),
            setup: SETUP.to_owned(),
            compose: COMPOSE.to_owned(),
        }
    }

    fn texts(&self) -> Texts<'_> {
        Texts {
            id: "wordpress",
            app: &self.app,
            setup: &self.setup,
            compose: &self.compose,
            files: FILES,
            revisions: REVISIONS,
        }
    }

    fn faults(&self) -> Vec<Fault> {
        read(&self.texts()).err().unwrap_or_default()
    }
}

fn swap(text: &mut String, from: &str, to: &str) {
    assert!(text.contains(from), "{from:?} is not in the text");
    *text = text.replacen(from, to, 1);
}

fn app_with(from: &str, to: &str) -> Vec<Fault> {
    let mut example = Example::new();
    swap(&mut example.app, from, to);
    example.faults()
}

fn compose_with(from: &str, to: &str) -> Vec<Fault> {
    let mut example = Example::new();
    swap(&mut example.compose, from, to);
    example.faults()
}

fn web_with(line: &str) -> Vec<Fault> {
    compose_with(WEB_LIMIT, &format!("{WEB_LIMIT}    {line}\n"))
}

#[track_caller]
fn finds(faults: &[Fault], wanted: impl Fn(&Fault) -> bool) {
    assert!(faults.iter().any(wanted), "{faults:#?}");
}

#[test]
fn every_shipped_description_keeps_the_rules() {
    let catalog = catalog();
    let told: Vec<String> = catalog
        .broken
        .iter()
        .flat_map(|broken| {
            let faults = broken.faults.iter();
            faults.map(move |fault| format!("{}: {fault}", broken.id))
        })
        .collect();
    assert!(told.is_empty(), "{}", told.join("\n"));
    let ids: Vec<&str> = catalog.apps.iter().map(|app| app.id.as_str()).collect();
    assert_eq!(ids, ["wordpress", "nextcloud", "gitea"]);
}

#[test]
fn every_directory_of_the_catalog_is_shipped() {
    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/catalog");
    let mut directories: Vec<String> = fs::read_dir(root)
        .unwrap()
        .map(Result::unwrap)
        .filter(|entry| entry.path().is_dir())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    directories.sort();
    let mut shipped: Vec<String> = catalog().apps.into_iter().map(|app| app.id).collect();
    shipped.sort();
    assert_eq!(shipped, directories);
}

#[test]
fn the_example_the_rules_are_broken_on_is_whole() {
    assert_eq!(Example::new().faults(), []);
}

#[test]
fn a_text_that_is_not_yaml_is_an_error_and_not_a_panic() {
    let faults = app_with("id: wordpress", "id: [");
    finds(&faults, |fault| {
        matches!(
            fault,
            Fault::Unreadable {
                file: "app.yaml",
                ..
            }
        )
    });
    let faults = compose_with("services:", "services: [");
    finds(&faults, |fault| matches!(fault, Fault::Refused { .. }));
}

#[test]
fn a_login_has_no_default() {
    let faults = app_with("kind: login }", "kind: login, default: admin }");
    finds(
        &faults,
        |fault| matches!(fault, Fault::LoginDefault { name } if name == "adminLogin"),
    );
}

#[test]
fn rule_1_what_the_reader_refuses() {
    let faults = web_with("privileged: true");
    finds(&faults, |fault| {
        matches!(
            fault,
            Fault::Refused {
                file: "compose.yaml",
                ..
            }
        )
    });
}

#[test]
fn rule_2_an_image_without_a_digest() {
    let pinned =
        "php8.4-apache@sha256:0e2cddfaa14243973d6954a01d82f73e6c493cb350b4458a1a9230694118b311";
    let faults = compose_with(pinned, "php8.4-apache");
    finds(
        &faults,
        |fault| matches!(fault, Fault::Image { service, .. } if service == "web"),
    );
}

#[test]
fn rule_3_memory() {
    let faults = compose_with(&format!("    {WEB_LIMIT}"), "");
    finds(
        &faults,
        |fault| matches!(fault, Fault::NoMemoryLimit { service, .. } if service == "web"),
    );
    let faults = app_with("least: 1536", "least: 1279");
    finds(&faults, |fault| {
        matches!(
            fault,
            Fault::Memory {
                total: 1280,
                least: 1279
            }
        )
    });
}

#[test]
fn rule_4_one_port_on_the_loopback_and_a_healthcheck() {
    for ports in [
        r#"ports: ["${PORT}:80"]"#,
        r#"ports: ["0.0.0.0:${PORT}:80"]"#,
        r#"ports: ["127.0.0.1:8080:80"]"#,
        r#"ports: ["127.0.0.1:${PORT}:80", "127.0.0.1:8081:81"]"#,
    ] {
        let faults = compose_with(PORTS, ports);
        finds(
            &faults,
            |fault| matches!(fault, Fault::Port { service, .. } if service == "web"),
        );
    }
    let mut example = Example::new();
    let opened = format!("{UPGRADE}\n    ports: [\"127.0.0.1:3306:3306\"]");
    swap(&mut example.compose, UPGRADE, &opened);
    swap(&mut example.setup, UPGRADE, &opened);
    finds(
        &example.faults(),
        |fault| matches!(fault, Fault::Port { service, .. } if service == "db"),
    );
    let mut example = Example::new();
    let (before, _) = example
        .compose
        .split_once("    healthcheck:\n      test: [\"CMD-SHELL\"")
        .unwrap();
    example.compose = format!("{before}volumes: {{ db: {{}}, site: {{}} }}\n");
    finds(
        &example.faults(),
        |fault| matches!(fault, Fault::NoHealthcheck { service } if service == "web"),
    );
}

#[test]
fn rule_5_a_service_of_both_texts_is_the_same() {
    let faults = compose_with(UPGRADE, r#"MARIADB_AUTO_UPGRADE: "0""#);
    finds(
        &faults,
        |fault| matches!(fault, Fault::Differs { name } if name == "services.db"),
    );
}

#[test]
fn rule_6_a_secret_stands_in_environment_only() {
    for line in [
        r#"command: ["run", "${DB_PASSWORD}"]"#,
        r#"entrypoint: ["run", "--password=${DB_PASSWORD}"]"#,
        r#"labels: { password: "${DB_PASSWORD}" }"#,
    ] {
        let faults = web_with(line);
        finds(
            &faults,
            |fault| matches!(fault, Fault::SecretOutsideEnvironment { service, .. } if service == "web"),
        );
    }
    let faults = compose_with("127.0.0.1/wp-login.php", "127.0.0.1/${DB_PASSWORD}");
    finds(&faults, |fault| {
        matches!(fault, Fault::SecretOutsideEnvironment { .. })
    });
}

#[test]
fn rule_7_variables_are_declared_used_and_of_their_phase() {
    let faults = compose_with(UPGRADE, "KEPT: ${ADMIN_PASSWORD}");
    finds(
        &faults,
        |fault| matches!(fault, Fault::SetupVariable { name } if name == "ADMIN_PASSWORD"),
    );
    let faults = compose_with(UPGRADE, "KEPT: ${NOBODY:-x}");
    finds(
        &faults,
        |fault| matches!(fault, Fault::Undeclared { name, .. } if name == "NOBODY"),
    );
    let faults = app_with("variables:\n", "variables:\n  IDLE: { from: domain }\n");
    finds(
        &faults,
        |fault| matches!(fault, Fault::Unused { name } if name == "IDLE"),
    );
}

#[test]
fn rule_8_every_volume_is_copied_or_left_out_with_a_reason() {
    let faults = compose_with("site: {} }", "site: {}, more: {} }");
    finds(
        &faults,
        |fault| matches!(fault, Fault::UncopiedVolume { name } if name == "more"),
    );
    let faults = app_with("volumes: [site, db]", "volumes: [site, db, gone]");
    finds(
        &faults,
        |fault| matches!(fault, Fault::UnknownVolume { name } if name == "gone"),
    );
    let faults = app_with(
        "volumes: [site, db], stop: true",
        "volumes: [site], stop: true, skip: [{ name: db, reason: \"\" }]",
    );
    finds(
        &faults,
        |fault| matches!(fault, Fault::NoReason { name } if name == "db"),
    );
    let faults = web_with("cap_add: [SETFCAP]");
    finds(
        &faults,
        |fault| matches!(fault, Fault::Capabilities { service, .. } if service == "web"),
    );
    let faults = compose_with(
        "      - site:/var/www/html\n",
        "      - /srv/site:/var/www/html\n",
    );
    finds(
        &faults,
        |fault| matches!(fault, Fault::Folder { service, .. } if service == "web"),
    );
}

#[test]
fn rule_8_no_volume_and_no_network_has_a_name_of_its_own() {
    for (volumes, name) in [
        ("{ db: { name: shared }, site: {} }", "shared"),
        ("{ db: { name: wordpress_db }, site: {} }", "wordpress_db"),
    ] {
        let mut example = Example::new();
        for text in [&mut example.setup, &mut example.compose] {
            swap(text, "{ db: {}, site: {} }", volumes);
        }
        let faults = example.faults();
        for text in ["setup.yaml", "compose.yaml"] {
            finds(
                &faults,
                |fault| matches!(fault, Fault::OwnName { file, name: own } if *file == text && own == name),
            );
        }
    }
    let networks = "\nnetworks: { default: { name: shared } }\nvolumes: { db: {}, site: {} }";
    let faults = compose_with("\nvolumes: { db: {}, site: {} }", networks);
    finds(
        &faults,
        |fault| matches!(fault, Fault::OwnName { file: "compose.yaml", name } if name == "shared"),
    );
}

#[test]
fn rule_9_a_changed_text_needs_a_new_revision() {
    let faults = compose_with("retries: 10", "retries: 11");
    finds(&faults, |fault| {
        matches!(fault, Fault::Changed { revision: 1, .. })
    });
    let faults = app_with("revision: 1", "revision: 2");
    finds(&faults, |fault| {
        matches!(fault, Fault::Unrecorded { revision: 2, .. })
    });
    let faults = app_with("revision: 1", "revision: 0");
    finds(&faults, |fault| matches!(fault, Fault::RevisionZero));
}

#[test]
fn rule_9_a_changed_file_needs_a_new_revision_too() {
    let example = Example::new();
    for changed in 0..FILES.len() {
        let mut files = FILES.to_vec();
        let content = format!("{}\n", files[changed].1);
        files[changed].1 = &content;
        let faults = read(&Texts {
            files: &files,
            ..example.texts()
        })
        .err()
        .unwrap_or_default();
        finds(&faults, |fault| {
            matches!(fault, Fault::Changed { revision: 1, .. })
        });
    }
}

#[test]
fn the_sum_keeps_the_texts_and_the_files_apart() {
    let of = |app: &str, setup: &str, files: &[(&str, &str)]| {
        sum(&Texts {
            id: "a",
            app,
            setup,
            compose: "",
            files,
            revisions: "",
        })
    };
    assert_ne!(of("a", "bc", &[]), of("ab", "c", &[]));
    assert_ne!(of("a", "b", &[("cd", "e")]), of("a", "b", &[("c", "de")]));
    assert_ne!(of("a", "b", &[("c", "")]), of("a", "b", &[]));
}
