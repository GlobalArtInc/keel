use std::path::Path;
use std::str::FromStr;

use keel_dbclient::MODULE;
use keel_dbclient::api::{DbClient, Password, Server, ServerKind, Tls};
use keel_sdk::prelude::*;
use sqlx::mysql::MySqlConnectOptions;
use sqlx::postgres::PgConnectOptions;

const DIRECTORY: &str = "KEEL_TEST_TLS_DIR";
const POSTGRES: &str = "KEEL_TEST_TLS_POSTGRES_URL";
const MARIADB: &str = "KEEL_TEST_TLS_MARIADB_URL";
const TLS: &str = "dbclient.error.tls";

fn client() -> Arc<dyn DbClient> {
    let mut registrar = Registrar::new(MODULE.id);
    (MODULE.init)(&mut registrar).expect("init registers");
    registrar
        .into_registrations()
        .expect("the registrations are valid")
        .provides
        .get::<dyn DbClient>()
        .expect("the module provides the client")
}

fn setup(variable: &str) -> Option<(String, String, String)> {
    let (Ok(directory), Ok(url)) = (std::env::var(DIRECTORY), std::env::var(variable)) else {
        eprintln!("{DIRECTORY} or {variable} is not set; the TLS test is skipped");
        return None;
    };
    let read = |file: &str| {
        std::fs::read_to_string(Path::new(&directory).join(file))
            .unwrap_or_else(|_| panic!("{DIRECTORY} holds {file}"))
    };
    Some((url, read("ca.pem"), read("other.pem")))
}

async fn verify_checks_the_name_and_the_chain(base: Server, ca: String, other: String) {
    let client = client();
    let with = |host: &str, ca: Option<&str>| Server {
        host: host.to_owned(),
        tls: Tls::Verify {
            ca: ca.map(str::to_owned),
        },
        ..base.clone()
    };
    let probe = client
        .probe(&with("localhost", Some(&ca)))
        .await
        .expect("the server's own CA and its name pass");
    assert!(probe.supported, "{probe:?}");
    let wrong_name = client
        .probe(&with("127.0.0.1", Some(&ca)))
        .await
        .unwrap_err();
    assert_eq!(wrong_name.key(), TLS, "{wrong_name}");
    let wrong_ca = client
        .probe(&with("localhost", Some(&other)))
        .await
        .unwrap_err();
    assert_eq!(wrong_ca.key(), TLS, "{wrong_ca}");
    let public_roots = client.probe(&with("localhost", None)).await.unwrap_err();
    assert_eq!(public_roots.key(), TLS, "{public_roots}");
}

#[tokio::test]
async fn postgres_with_verify_accepts_its_own_ca_and_name_and_refuses_another_name_or_ca() {
    let Some((url, ca, other)) = setup(POSTGRES) else {
        return;
    };
    let options = PgConnectOptions::from_str(&url).expect("the test URL parses");
    let password = url
        .split_once("://")
        .and_then(|(_, rest)| rest.rsplit_once('@'))
        .and_then(|(credentials, _)| credentials.split_once(':'))
        .map(|(_, password)| password.to_owned())
        .expect("the test URL carries a password");
    let base = Server {
        kind: ServerKind::Postgresql,
        host: String::new(),
        port: options.get_port(),
        socket: None,
        login: options.get_username().to_owned(),
        password: Password::new(password),
        maintenance_db: "postgres".to_owned(),
        tls: Tls::Off,
    };
    verify_checks_the_name_and_the_chain(base, ca, other).await;
}

#[tokio::test]
async fn mariadb_with_verify_accepts_its_own_ca_and_name_and_refuses_another_name_or_ca() {
    let Some((url, ca, other)) = setup(MARIADB) else {
        return;
    };
    let options = MySqlConnectOptions::from_str(&url).expect("the test URL parses");
    let password = url
        .split_once("://")
        .and_then(|(_, rest)| rest.rsplit_once('@'))
        .and_then(|(credentials, _)| credentials.split_once(':'))
        .map(|(_, password)| password.to_owned())
        .expect("the test URL carries a password");
    let base = Server {
        kind: ServerKind::Mariadb,
        host: String::new(),
        port: options.get_port(),
        socket: None,
        login: options.get_username().to_owned(),
        password: Password::new(password),
        maintenance_db: String::new(),
        tls: Tls::Off,
    };
    verify_checks_the_name_and_the_chain(base, ca, other).await;
}
