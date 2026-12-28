use std::time::Duration;

use keel::prelude::*;
use keel::sdk::futures::{StreamExt, stream};
use keel::sdk::tokio::time::{Instant, timeout_at};
use keel_dbclient::api::{Closed, DbClient, Lack, Readable, Remedy};
use keel_hosting_db::api::{RemoteDatabase, RemotePostgres};

use super::making::known;
use super::rules::OfServer;
use crate::READ;
use crate::seat::Voice;

const CHECK: &str = "hosting.backup.database.check";
const OUT_OF_TIME: &str = "hosting.backup.database.error.unchecked";
const LIMIT: Duration = Duration::from_secs(20);
const AT_ONCE: usize = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "HostingBackupDatabaseState",
    rename_all = "camelCase"
)]
pub(super) enum State {
    Readable,
    Closed,
    Unchecked,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "HostingBackupDatabaseLack",
    rename_all = "camelCase"
)]
enum What {
    Connect,
    Objects,
    RowSecurity,
    LargeObjects,
}

impl What {
    const fn of(lack: Lack) -> Self {
        match lack {
            Lack::Connect => Self::Connect,
            Lack::Objects => Self::Objects,
            Lack::RowSecurity => Self::RowSecurity,
            Lack::LargeObjects => Self::LargeObjects,
        }
    }

    const fn is_beyond_reading(self) -> bool {
        match self {
            Self::Connect | Self::Objects => false,
            Self::RowSecurity | Self::LargeObjects => true,
        }
    }
}

#[derive(Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "HostingBackupDatabaseLacking",
    rename_all = "camelCase"
)]
pub(super) struct Lacking {
    what: What,
    count: u64,
    names: Vec<String>,
    by_hand: bool,
}

impl Lacking {
    pub(super) fn is_large_objects_by_hand(&self) -> bool {
        self.by_hand && self.what == What::LargeObjects
    }
}

#[derive(Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "HostingBackupDatabaseCommand",
    rename_all = "camelCase"
)]
pub(super) struct Command {
    pub(super) sql: String,
    what: What,
    pub(super) beyond_reading: bool,
    pub(super) databases: Vec<String>,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "HostingBackupDatabaseChecked",
    rename_all = "camelCase"
)]
struct Checked {
    name: String,
    size_bytes: Option<u64>,
    owner: Option<String>,
    state: State,
    lacks: Vec<Lacking>,
    reason: Option<String>,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "HostingBackupDatabaseCheck",
    rename_all = "camelCase"
)]
struct Check {
    server: String,
    server_name: String,
    login: String,
    databases: Vec<Checked>,
    commands: Vec<Command>,
}

pub(crate) fn check() -> FunctionDef {
    function::<OfServer, Check>(CHECK)
        .kind(Kind::Get)
        .access(Level::Admin, READ)
        .unowned()
        .handler(|call: Call<OfServer>| async move {
            let deadline = Instant::now() + LIMIT;
            let db = call.db();
            let server = known(&call, &call.params().server.to_string()).await?;
            let remote = call.require::<dyn RemotePostgres>()?;
            let mut found = remote.databases(db, &server.id).await?;
            found.sort_by(|one, other| one.name.cmp(&other.name));
            let target = Arc::new(remote.target(db, &server.id).await?);
            let client = call.require::<dyn DbClient>()?;
            let names = found.iter().map(|database| database.name.clone()).collect();
            let looked = in_time(names, deadline, |name| {
                let (client, target) = (Arc::clone(&client), Arc::clone(&target));
                async move { client.readable(&target, &name).await }
            })
            .await;
            let voice = Voice::of(&call).await?;
            let mut commands = Vec::new();
            let databases = found
                .into_iter()
                .zip(looked)
                .map(|(database, looked)| checked(&voice, database, looked, &mut commands))
                .collect();
            Ok(Check {
                server: server.id,
                server_name: server.name,
                login: server.login,
                databases,
                commands,
            })
        })
}

pub(super) async fn in_time<T, F, Fut>(
    names: Vec<String>,
    deadline: Instant,
    look: F,
) -> Vec<Option<T>>
where
    F: Fn(String) -> Fut,
    Fut: Future<Output = T>,
{
    let look = &look;
    let mut looked: Vec<(usize, Option<T>)> = stream::iter(names.into_iter().enumerate())
        .map(|(place, name)| async move {
            if Instant::now() >= deadline {
                return (place, None);
            }
            (place, timeout_at(deadline, look(name)).await.ok())
        })
        .buffer_unordered(AT_ONCE)
        .collect()
        .await;
    looked.sort_by_key(|(place, _)| *place);
    looked.into_iter().map(|(_, looked)| looked).collect()
}

fn checked(
    voice: &Voice,
    database: RemoteDatabase,
    looked: Option<Result<Readable>>,
    commands: &mut Vec<Command>,
) -> Checked {
    let state = state_of(looked.as_ref());
    let (readable, reason) = match looked {
        Some(Ok(readable)) => (Some(readable), None),
        Some(Err(error)) => {
            let params = Value::Object(error.params().clone());
            (None, Some(voice.say(error.key(), params)))
        }
        None => (None, Some(voice.say(OUT_OF_TIME, Value::Null))),
    };
    let size = readable.as_ref().and_then(|readable| readable.size_bytes);
    let lacks = readable
        .as_ref()
        .map(|readable| lacks(readable, commands))
        .unwrap_or_default();
    Checked {
        name: database.name,
        size_bytes: size.or(database.size_bytes),
        owner: database.owner,
        state,
        lacks,
        reason,
    }
}

pub(super) fn state_of(looked: Option<&Result<Readable>>) -> State {
    match looked {
        Some(Ok(readable)) if readable.is_complete() => State::Readable,
        Some(Ok(_)) => State::Closed,
        Some(Err(_)) | None => State::Unchecked,
    }
}

pub(super) fn lacks(readable: &Readable, commands: &mut Vec<Command>) -> Vec<Lacking> {
    let mut owners = readable.large_objects.iter();
    readable
        .remedies()
        .into_iter()
        .map(|remedy| {
            let (lack, sql) = match remedy {
                Remedy::Command { lack, sql } => (lack, Some(sql)),
                Remedy::ByHand { lack, .. } => (lack, None),
            };
            let (count, names) = match lack {
                Lack::Connect => (0, Vec::new()),
                Lack::Objects => told(&[&readable.tables, &readable.sequences, &readable.schemas]),
                Lack::RowSecurity => told(&[&readable.guarded]),
                Lack::LargeObjects => owners
                    .next()
                    .map(|held| (held.count, vec![held.owner.clone()]))
                    .unwrap_or_default(),
            };
            let what = What::of(lack);
            let by_hand = sql.is_none();
            if let Some(sql) = sql {
                advise(commands, what, sql, &readable.database);
            }
            Lacking {
                what,
                count,
                names,
                by_hand,
            }
        })
        .collect()
}

fn told(closed: &[&Closed]) -> (u64, Vec<String>) {
    let count = closed.iter().map(|closed| closed.count).sum();
    let names = closed.iter().flat_map(|closed| closed.names.clone());
    (count, names.collect())
}

fn advise(commands: &mut Vec<Command>, what: What, sql: String, database: &str) {
    if let Some(known) = commands.iter_mut().find(|known| known.sql == sql) {
        known.databases.push(database.to_owned());
        return;
    }
    commands.push(Command {
        beyond_reading: what.is_beyond_reading(),
        databases: vec![database.to_owned()],
        what,
        sql,
    });
}

#[cfg(test)]
mod tests {
    use std::future::pending;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use keel::sdk::tokio;
    use keel_dbclient::api::LargeObjects;

    use super::*;

    fn closed(names: &[&str]) -> Closed {
        Closed {
            count: names.len() as u64,
            names: names.iter().map(|name| (*name).to_owned()).collect(),
        }
    }

    fn lacking(database: &str) -> Readable {
        Readable {
            login: "panel".to_owned(),
            database: database.to_owned(),
            major: 17,
            size_bytes: None,
            connect: true,
            tables: closed(&["public.orders"]),
            sequences: closed(&["public.orders_id_seq"]),
            schemas: Closed::default(),
            guarded: Closed::default(),
            large_objects: Vec::new(),
            untrusted_extensions: Vec::new(),
            shape: None,
        }
    }

    #[test]
    fn a_command_two_databases_need_is_given_once_and_says_when_it_gives_more_than_reading() {
        let owner = |owner: &str, grantable: bool| LargeObjects {
            owner: owner.to_owned(),
            count: 2,
            grantable,
        };
        let guarded = Readable {
            guarded: closed(&["public.notes"]),
            large_objects: vec![owner("shop", true), owner("postgres", false)],
            ..lacking("wiki")
        };
        let mut commands = Vec::new();
        assert_eq!(
            lacks(&lacking("shop"), &mut commands),
            [Lacking {
                what: What::Objects,
                count: 2,
                names: vec![
                    "public.orders".to_owned(),
                    "public.orders_id_seq".to_owned()
                ],
                by_hand: false,
            }]
        );
        let by_hand: Vec<(What, bool)> = lacks(&guarded, &mut commands)
            .iter()
            .map(|lack| (lack.what, lack.by_hand))
            .collect();
        assert_eq!(
            by_hand,
            [
                (What::Objects, false),
                (What::RowSecurity, false),
                (What::LargeObjects, false),
                (What::LargeObjects, true),
            ]
        );
        let given: Vec<(&str, bool, usize)> = commands
            .iter()
            .map(|one| (one.sql.as_str(), one.beyond_reading, one.databases.len()))
            .collect();
        assert_eq!(
            given,
            [
                ("GRANT pg_read_all_data TO \"panel\";", false, 2),
                ("ALTER ROLE \"panel\" BYPASSRLS;", true, 1),
                ("GRANT \"shop\" TO \"panel\" WITH INHERIT TRUE;", true, 1),
            ]
        );
    }

    #[test]
    fn only_a_database_that_answered_and_lacks_nothing_is_readable() {
        let whole = Readable {
            tables: Closed::default(),
            sequences: Closed::default(),
            ..lacking("shop")
        };
        let failed = Err(KeelError::unavailable("dbclient.error.connect"));
        assert_eq!(state_of(None), State::Unchecked);
        assert_eq!(state_of(Some(&failed)), State::Unchecked);
        assert_eq!(state_of(Some(&Ok(lacking("shop")))), State::Closed);
        assert_eq!(state_of(Some(&Ok(whole))), State::Readable);
    }

    #[tokio::test(crate = "keel::sdk::tokio")]
    async fn what_was_not_reached_in_time_is_told_apart_from_what_was() {
        let names: Vec<String> = ["slow", "one", "two", "three", "four", "five"]
            .map(str::to_owned)
            .to_vec();
        let (now, most) = (AtomicUsize::new(0), AtomicUsize::new(0));
        let deadline = Instant::now() + Duration::from_millis(500);
        let looked = in_time(names.clone(), deadline, |name| {
            let (now, most) = (&now, &most);
            async move {
                most.fetch_max(now.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
                if name == "slow" {
                    pending::<()>().await;
                }
                tokio::task::yield_now().await;
                now.fetch_sub(1, Ordering::SeqCst);
                name
            }
        })
        .await;
        let reached: Vec<Option<String>> = names
            .iter()
            .map(|name| (name != "slow").then(|| name.clone()))
            .collect();
        assert_eq!(looked, reached);
        assert_eq!(most.into_inner(), AT_ONCE);

        let late = in_time(names, Instant::now(), |name| async move { name }).await;
        assert_eq!(late, vec![None; 6]);
    }
}
