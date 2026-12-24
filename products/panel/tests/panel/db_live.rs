use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use keel::prelude::*;
use keel::sdk::sea_orm::{ConnectionTrait, DbBackend, Statement};
use keel::types::ErrorCode;
use keel_testkit::{Harness, Reply, Who, tokio};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

use crate::support::{data, rows};

const CREATE: &str = "hosting.database.server.create";
const READS: [&str; 3] = ["SELECT", "SET", "SHOW"];

pub(crate) struct Postgres {
    pub(crate) port: u16,
    pub(crate) login: String,
    pub(crate) password: String,
}

pub(crate) fn postgres() -> Postgres {
    let url = std::env::var("KEEL_TEST_DATABASE_URL").expect("KEEL_TEST_DATABASE_URL is set");
    let rest = url.split_once("://").expect("a scheme").1;
    let (credentials, rest) = rest.rsplit_once('@').expect("credentials");
    let (login, password) = credentials.split_once(':').expect("a password");
    let address = rest.split('/').next().expect("an address");
    Postgres {
        port: address
            .rsplit_once(':')
            .expect("a port")
            .1
            .parse()
            .expect("a number"),
        login: login.to_owned(),
        password: password.to_owned(),
    }
}

pub(crate) struct Scene {
    pub(crate) prefix: String,
    password: String,
}

impl Scene {
    pub(crate) async fn new(harness: &Harness) -> Self {
        let suffix = Id::generate().to_string().to_ascii_lowercase();
        let scene = Self {
            prefix: format!("keel7c_{suffix}"),
            password: format!("Pw7c{suffix}Zx"),
        };
        scene
            .run(
                harness,
                &format!(
                    "CREATE ROLE \"{0}\" LOGIN CREATEDB CREATEROLE PASSWORD '{1}'; CREATE ROLE \"{0}_own\" LOGIN PASSWORD '{1}'",
                    scene.prefix, scene.password
                ),
            )
            .await;
        scene
    }

    pub(crate) fn name(&self, tail: &str) -> String {
        format!("{}_{tail}", self.prefix)
    }

    pub(crate) async fn database(&self, harness: &Harness, tail: &str, extra: &str) -> String {
        let name = self.name(tail);
        self.run(
            harness,
            &format!(
                "CREATE DATABASE \"{name}\" OWNER \"{}_own\" {extra}",
                self.prefix
            ),
        )
        .await;
        name
    }

    pub(crate) async fn run(&self, harness: &Harness, sql: &str) {
        for statement in sql.split("; ") {
            harness
                .db()
                .execute(Statement::from_string(
                    DbBackend::Postgres,
                    statement.to_owned(),
                ))
                .await
                .unwrap_or_else(|error| panic!("{statement}: {error}"));
        }
    }

    pub(crate) async fn clean(&self, harness: &Harness) {
        let databases = rows(
            harness,
            &format!(
                "SELECT datname FROM pg_database WHERE datname LIKE '{}\\_%'",
                self.prefix
            ),
        )
        .await;
        for database in databases {
            self.run(
                harness,
                &format!("DROP DATABASE \"{database}\" WITH (FORCE)"),
            )
            .await;
        }
        self.run(
            harness,
            &format!(
                "DROP ROLE IF EXISTS \"{0}_own\"; DROP ROLE IF EXISTS \"{0}\"",
                self.prefix
            ),
        )
        .await;
    }

    pub(crate) fn server(&self, name: &str, port: u16) -> Value {
        json!({
            "name": name,
            "kind": "postgresql",
            "host": "127.0.0.1",
            "port": port,
            "login": self.prefix,
            "password": self.password,
            "maintenanceDb": "postgres",
            "tls": "off",
        })
    }
}

#[derive(Clone)]
pub(crate) struct Recorder {
    pub(crate) port: u16,
    statements: Arc<Mutex<Vec<String>>>,
    pub(crate) stalled: Arc<AtomicBool>,
}

impl Recorder {
    pub(crate) async fn new(upstream: u16) -> Self {
        let socket = TcpListener::bind("127.0.0.1:0").await.expect("a listener");
        let recorder = Self {
            port: socket.local_addr().expect("its address").port(),
            statements: Arc::default(),
            stalled: Arc::default(),
        };
        let shared = recorder.clone();
        tokio::spawn(async move {
            while let Ok((client, _)) = socket.accept().await {
                let shared = shared.clone();
                tokio::spawn(async move { shared.relay(client, upstream).await });
            }
        });
        recorder
    }

    async fn relay(&self, client: TcpStream, upstream: u16) {
        if self.stalled.load(Ordering::SeqCst) {
            tokio::time::sleep(Duration::from_secs(60)).await;
            return;
        }
        let Ok(server) = TcpStream::connect(("127.0.0.1", upstream)).await else {
            return;
        };
        let (mut from_client, mut to_client) = client.into_split();
        let (mut from_server, mut to_server) = server.into_split();
        tokio::spawn(async move { tokio::io::copy(&mut from_server, &mut to_client).await });
        let mut typed = false;
        loop {
            let mut head = vec![0u8; if typed { 5 } else { 4 }];
            if from_client.read_exact(&mut head).await.is_err() {
                break;
            }
            let at = head.len() - 4;
            let length = u32::from_be_bytes(head[at..].try_into().expect("four bytes")) as usize;
            let mut body = vec![0u8; length.saturating_sub(4)];
            if from_client.read_exact(&mut body).await.is_err() {
                break;
            }
            if typed {
                self.note(head[0], &body);
            } else {
                let code = body
                    .get(..4)
                    .map(|code| u32::from_be_bytes(code.try_into().expect("four bytes")));
                typed = !matches!(code, Some(80_877_103 | 80_877_104));
            }
            if to_server.write_all(&head).await.is_err()
                || to_server.write_all(&body).await.is_err()
            {
                break;
            }
        }
        let _ = to_server.shutdown().await;
    }

    fn note(&self, kind: u8, body: &[u8]) {
        let text = match kind {
            b'Q' => body.split(|b| *b == 0).next(),
            b'P' => body.split(|b| *b == 0).nth(1),
            _ => None,
        };
        if let Some(text) = text {
            self.statements
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(String::from_utf8_lossy(text).into_owned());
        }
    }

    pub(crate) fn take(&self) -> Vec<String> {
        std::mem::take(
            &mut *self
                .statements
                .lock()
                .unwrap_or_else(PoisonError::into_inner),
        )
    }
}

pub(crate) fn writes(statements: &[String]) -> Vec<&String> {
    statements
        .iter()
        .filter(|sql| {
            let first = sql
                .split_whitespace()
                .next()
                .unwrap_or("")
                .to_ascii_uppercase();
            !READS.contains(&first.as_str()) || sql.contains("pg_terminate_backend")
        })
        .collect()
}

pub(crate) fn refused(reply: &Reply) -> (ErrorCode, String) {
    let error = reply
        .error()
        .unwrap_or_else(|| panic!("a refusal was expected, got {:?}", reply.data()));
    let key = error
        .fields
        .first()
        .and_then(|field| field.key.clone())
        .unwrap_or_else(|| error.key.clone());
    (error.code, key)
}

pub(crate) fn reasons(answer: &Value, field: &str) -> Vec<String> {
    let mut found: Vec<String> = answer[field]
        .as_array()
        .expect("the refusals")
        .iter()
        .map(|refusal| {
            format!(
                "{} {}",
                refusal["name"].as_str().expect("a name"),
                refusal["reason"]
                    .as_str()
                    .expect("a reason")
                    .rsplit('.')
                    .next()
                    .expect("a reason")
            )
        })
        .collect();
    found.sort();
    found
}

pub(crate) async fn server_of(harness: &Harness, params: Value) -> String {
    let reply = harness.call(Who::Admin, CREATE, params).await;
    data(&reply)["id"].as_str().expect("an id").to_owned()
}

pub(crate) fn by_server(server: &str, search: &str) -> Value {
    json!({ "pageSize": 200, "search": search, "filters": [{ "key": "serverId", "op": "eq", "value": server }] })
}

pub(crate) fn names_of(page: &Value) -> Vec<String> {
    page["data"]
        .as_array()
        .expect("the rows")
        .iter()
        .map(|row| {
            format!(
                "{} {} {}",
                row["name"].as_str().expect("a name"),
                row["owner"].as_str().unwrap_or("-"),
                row["takeOver"]
            )
        })
        .collect()
}
