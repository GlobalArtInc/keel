use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::sea_orm::{ActiveModelTrait, ColumnTrait, EntityTrait, QueryFilter, Set};
use keel::sdk::{TaskHandle, serde_json, tokio};
use keel_dbclient::api::{Closed, DbClient, DbDumps, Dumped, Readable, Server, Watch};
use keel_hosting_db::api::{RemoteDatabase, RemotePostgres, RemoteServer};

use super::NOT_THERE;
use super::row::{ActiveModel, Column, Entity, Model, RUNNING};
use super::send::send;
use super::shelf::OfADatabase;
use super::vault::{Vault, file_of};
use crate::away::Sent;
use crate::count::{Files, Moment, count};
use crate::plan::Plan;
use crate::run::{DROPPED, SETTLE_PAUSE, Taking, note};
use crate::{STATE_ACTIVE, STATE_ERROR, told};

pub(super) const SERVER_GONE: &str = "hosting.backup.database.error.server";
const NO_CONNECT: &str = "hosting.backup.database.error.connect";
const UNREADABLE: &str = "hosting.backup.database.error.unreadable";
const GUARDED: &str = "hosting.backup.database.error.guarded";
const UNREADABLE_AND_GUARDED: &str = "hosting.backup.database.error.unreadable_and_guarded";
const NAMES_SHOWN: usize = 10;
const STAYS: &str = "the copy stays on this server and did not go to the storage";

struct Made {
    dumped: Dumped,
    major: u32,
    shape: Option<Value>,
}

pub(crate) async fn known<P>(call: &Call<P>, server: &str) -> Result<RemoteServer> {
    call.require::<dyn RemotePostgres>()?
        .servers(call.db())
        .await?
        .into_iter()
        .find(|known| known.id == server)
        .ok_or_else(|| KeelError::not_found(SERVER_GONE).param("server", server))
}

pub(crate) async fn take<P>(
    call: &Call<P>,
    server: &Id,
    database: &str,
    scheduled: bool,
) -> Result<Model> {
    let db = call.db();
    let server = known(call, &server.to_string()).await?;
    let clock = call.require::<dyn Clock>()?;
    let vault = call.require::<Vault>()?;
    let id = Id::generate().to_string();
    let _turn = call.require::<Taking>()?.begin(&id);
    let plan = Plan::of_server(db, &server.id).await?;
    let keep_remote = plan
        .remote
        .as_ref()
        .and_then(|remote| i32::try_from(remote.keep).ok());
    let row = ActiveModel {
        id: Set(id.clone()),
        server_id: Set(server.id.clone()),
        server_name: Set(server.name.clone()),
        database: Set(database.to_owned()),
        database_id: Set(None),
        account_id: Set(None),
        owner: Set(None),
        major: Set(None),
        file: Set(file_of(&id)),
        bytes: Set(None),
        digest: Set(None),
        state: Set(RUNNING.to_owned()),
        error: Set(None),
        scheduled: Set(scheduled),
        local: Set(true),
        storage_id: Set(plan.storage()),
        keep_remote: Set(keep_remote),
        unsent: Set(None),
        created_at: Set(clock.now()),
        finished_at: Set(None),
        shape: Set(None),
    }
    .insert(db)
    .await?;
    let made = make(call, &vault, &row).await;
    let Some(settled) = settle_twice(db, &row.id, clock.as_ref(), &made).await? else {
        vault.remove(&row.file).await?;
        return Err(made
            .err()
            .unwrap_or_else(|| KeelError::conflict(DROPPED).param("id", row.id.as_str())));
    };
    let made = made?;
    note(call, &format!("the copy holds {} bytes", made.dumped.bytes)).await?;
    sent(call, &settled).await?;
    let shelf = OfADatabase::of(&settled);
    let removed = count(call, &shelf, &*vault, Moment::NewBackup)
        .await?
        .removed;
    if removed > 0 {
        note(
            call,
            &format!("removed {removed} older copy file(s) of the database"),
        )
        .await?;
    }
    Ok(settled)
}

async fn make<P>(call: &Call<P>, vault: &Vault, row: &Model) -> Result<Made> {
    let db = call.db();
    note(
        call,
        &format!(
            "copying the database {} of the server {}",
            row.database, row.server_name
        ),
    )
    .await?;
    let remote = call.require::<dyn RemotePostgres>()?;
    let found = remote
        .databases(db, &row.server_id)
        .await?
        .into_iter()
        .find(|found| found.name == row.database)
        .ok_or_else(|| {
            KeelError::not_found(NOT_THERE)
                .param("database", row.database.as_str())
                .param("server", row.server_name.as_str())
        })?;
    describe(db, &row.id, &found).await?;
    let target = remote.target(db, &row.server_id).await?;
    let readable = call
        .require::<dyn DbClient>()?
        .readable(&target, &row.database)
        .await?;
    whole(&readable)?;
    warn(call, &readable).await?;
    let shape = readable.shape.as_ref();
    let shape = shape.map(serde_json::to_value).transpose()?;
    vault.ready().await?;
    let dumped = dump(call, vault, row, &target).await;
    let stop = call.task().and_then(TaskHandle::stop);
    match (dumped, call.task().zip(stop)) {
        (Ok(dumped), _) => Ok(Made {
            dumped,
            major: readable.major,
            shape,
        }),
        (Err(error), Some((task, stop))) => {
            tracing::info!(
                backup = %row.id,
                error = %error,
                "the copy of a database is not made any further, since its task was stopped"
            );
            Err(task.stopped(stop))
        }
        (Err(error), None) => Err(error),
    }
}

async fn describe(db: &Db, id: &str, found: &RemoteDatabase) -> Result<()> {
    let held = found.held.as_ref();
    Entity::update_many()
        .set(ActiveModel {
            owner: Set(found.owner.clone()),
            database_id: Set(held.map(|held| held.id.clone())),
            account_id: Set(held.map(|held| held.account.clone())),
            ..Default::default()
        })
        .filter(Column::Id.eq(id))
        .filter(Column::State.eq(RUNNING))
        .exec(db)
        .await?;
    Ok(())
}

async fn dump<P>(call: &Call<P>, vault: &Vault, row: &Model, target: &Server) -> Result<Dumped> {
    let into = vault.draft(&row.file)?;
    let task = call.task().cloned();
    let watch = Watch::new(
        move || task.as_ref().is_some_and(TaskHandle::is_stopping),
        |_| {},
    );
    let dumped = call
        .require::<dyn DbDumps>()?
        .dump(target, &row.database, &into, watch)
        .await?;
    vault.finish(&row.file).await?;
    Ok(dumped)
}

fn whole(readable: &Readable) -> Result<()> {
    if readable.is_complete() {
        return Ok(());
    }
    let lacking = |key: &str| {
        KeelError::conflict(key)
            .param("database", readable.database.as_str())
            .param("login", readable.login.as_str())
    };
    if !readable.connect {
        return Err(lacking(NO_CONNECT));
    }
    let objects = named(&[&readable.tables, &readable.sequences, &readable.schemas]);
    let guarded = named(&[&readable.guarded]);
    Err(match (objects, guarded) {
        (Some(objects), Some(guarded)) => lacking(UNREADABLE_AND_GUARDED)
            .param("objects", objects)
            .param("guarded", guarded),
        (None, Some(guarded)) => lacking(GUARDED).param("guarded", guarded),
        (objects, None) => lacking(UNREADABLE).param("objects", objects.unwrap_or_default()),
    })
}

fn named(closed: &[&Closed]) -> Option<String> {
    let count: u64 = closed.iter().map(|closed| closed.count).sum();
    if count == 0 {
        return None;
    }
    let names: Vec<&str> = closed
        .iter()
        .flat_map(|closed| &closed.names)
        .map(String::as_str)
        .take(NAMES_SHOWN)
        .collect();
    let left = count.saturating_sub(names.len() as u64);
    let shown = names.join(", ");
    Some(if left > 0 {
        format!("{shown} (+{left})")
    } else {
        shown
    })
}

async fn warn<P>(call: &Call<P>, readable: &Readable) -> Result<()> {
    if !readable.large_objects.is_empty() {
        let owners: Vec<&str> = readable
            .large_objects
            .iter()
            .map(|held| held.owner.as_str())
            .take(NAMES_SHOWN)
            .collect();
        note(
            call,
            &format!(
                "the database has large objects of owners whose rights the login {} does not have: {}; pg_dump decides whether it can read them",
                readable.login,
                owners.join(", ")
            ),
        )
        .await?;
    }
    if !readable.untrusted_extensions.is_empty() {
        let extensions = readable.untrusted_extensions.join(", ");
        note(
            call,
            &format!("only a superuser can put back the extensions {extensions}"),
        )
        .await?;
    }
    Ok(())
}

async fn sent<P>(call: &Call<P>, row: &Model) -> Result<()> {
    let line = match send(call, row).await {
        Ok(Sent::Nowhere) => return Ok(()),
        Ok(Sent::Queued) => "the copy waits for its turn to the storage",
        Ok(Sent::Refused) => STAYS,
        Err(error) => {
            tracing::error!(
                backup = %row.id,
                error = %error,
                "it could not be written down why the copy of a database is not on its way to its storage; the hourly job tries again"
            );
            STAYS
        }
    };
    note(call, line).await
}

async fn settle_twice(
    db: &Db,
    id: &str,
    clock: &dyn Clock,
    made: &Result<Made>,
) -> Result<Option<Model>> {
    let refused = match settle(db, id, clock.now(), made).await {
        Ok(settled) => return Ok(settled),
        Err(refused) => refused,
    };
    tracing::warn!(
        backup = id,
        error = %refused,
        "the outcome of the copy of a database could not be written; it is written once more"
    );
    tokio::time::sleep(SETTLE_PAUSE).await;
    if let Some(settled) = settle(db, id, clock.now(), made).await? {
        return Ok(Some(settled));
    }
    let written = if made.is_ok() {
        STATE_ACTIVE
    } else {
        STATE_ERROR
    };
    Ok(Entity::find_by_id(id)
        .one(db)
        .await?
        .filter(|row| row.state == written))
}

async fn settle(
    db: &Db,
    id: &str,
    now: DateTime<Utc>,
    made: &Result<Made>,
) -> Result<Option<Model>> {
    let outcome = match made {
        Ok(made) => ActiveModel {
            state: Set(STATE_ACTIVE.to_owned()),
            bytes: Set(Some(i64::try_from(made.dumped.bytes).unwrap_or(i64::MAX))),
            digest: Set(Some(made.dumped.sha256.clone())),
            major: Set(Some(i32::try_from(made.major).unwrap_or(i32::MAX))),
            shape: Set(made.shape.clone()),
            finished_at: Set(Some(now)),
            ..Default::default()
        },
        Err(error) => ActiveModel {
            state: Set(STATE_ERROR.to_owned()),
            error: Set(Some(told::written(error))),
            finished_at: Set(Some(now)),
            ..Default::default()
        },
    };
    Ok(Entity::update_many()
        .set(outcome)
        .filter(Column::Id.eq(id))
        .filter(Column::State.eq(RUNNING))
        .exec_with_returning(db)
        .await?
        .pop())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn closed(count: u64, names: &[&str]) -> Closed {
        Closed {
            count,
            names: names.iter().map(|name| (*name).to_owned()).collect(),
        }
    }

    fn readable() -> Readable {
        Readable {
            login: "panel".to_owned(),
            database: "shop".to_owned(),
            major: 17,
            size_bytes: None,
            connect: true,
            tables: Closed::default(),
            sequences: Closed::default(),
            schemas: Closed::default(),
            guarded: Closed::default(),
            large_objects: Vec::new(),
            untrusted_extensions: Vec::new(),
            shape: None,
        }
    }

    #[test]
    fn a_database_that_is_not_read_whole_is_refused_with_the_names_of_what_is_closed() {
        assert!(whole(&readable()).is_ok());
        let no_connect = Readable {
            connect: false,
            ..readable()
        };
        let tables = Readable {
            tables: closed(12, &["public.a", "public.b"]),
            schemas: closed(1, &["hidden"]),
            ..readable()
        };
        let guarded = Readable {
            guarded: closed(1, &["public.notes"]),
            ..readable()
        };
        let both = Readable {
            guarded: closed(1, &["public.notes"]),
            ..tables.clone()
        };
        let objects = "public.a, public.b, hidden (+10)";
        for (readable, key, objects, guarded) in [
            (no_connect, NO_CONNECT, None, None),
            (tables, UNREADABLE, Some(objects), None),
            (guarded, GUARDED, None, Some("public.notes")),
            (
                both,
                UNREADABLE_AND_GUARDED,
                Some(objects),
                Some("public.notes"),
            ),
        ] {
            let refused = whole(&readable).unwrap_err();
            let told = |name: &str| refused.params().get(name).and_then(Value::as_str);
            assert_eq!(refused.key(), key);
            assert_eq!(
                (told("objects"), told("guarded")),
                (objects, guarded),
                "{key}"
            );
            assert_eq!(
                (told("database"), told("login")),
                (Some("shop"), Some("panel"))
            );
        }
    }
}
