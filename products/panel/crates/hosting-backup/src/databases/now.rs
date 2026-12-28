use std::collections::{BTreeSet, HashMap};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use keel::prelude::*;
use keel::sdk::sea_orm::QuerySelect;
use keel::sdk::serde_json;
use keel::sdk::tokio::time::timeout;
use keel_hosting_db::api::{RemotePostgres, RemoteServer};

use super::due::{chosen, names_of};
use super::making::known;
use super::rules::OfServer;
use super::start::{Begun, enqueued, wake_after_commit};
use crate::rule_run::NONE_STARTED;
use crate::{MANAGE, rule};

pub(crate) const RUN: &str = "hosting.backup.database.rule.run";
const SLOW: &str = "hosting.backup.database.rule.error.slow";
const UNASKED: &str = "hosting.backup.database.rule.error.unasked";
pub(super) const WAIT: Duration = Duration::from_secs(4);
const KEPT: Duration = Duration::from_secs(300);

type Key = (String, Id, String);

struct Answer {
    at: Instant,
    databases: BTreeSet<String>,
}

#[derive(Default)]
pub(crate) struct Asked(Mutex<HashMap<Key, Answer>>);

impl Asked {
    fn note<P>(&self, call: &Call<P>, server: &str, databases: BTreeSet<String>) {
        let at = Instant::now();
        let mut answers = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        answers.retain(|_, answer| at.duration_since(answer.at) < KEPT);
        answers.insert(key(call, server), Answer { at, databases });
    }

    fn take<P>(&self, call: &Call<P>, server: &str) -> Option<BTreeSet<String>> {
        let mut answers = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let answer = answers.remove(&key(call, server))?;
        (answer.at.elapsed() < KEPT).then_some(answer.databases)
    }
}

fn key<P>(call: &Call<P>, server: &str) -> Key {
    (
        call.request_id().to_owned(),
        call.principal().id,
        server.to_owned(),
    )
}

pub(super) fn slow(server: &RemoteServer) -> KeelError {
    KeelError::unavailable(SLOW)
        .param("server", server.name.as_str())
        .param("seconds", WAIT.as_secs())
}

pub(crate) async fn ask(call: Call<Value>) -> Result<Before> {
    let given: OfServer = serde_json::from_value(call.params().clone())?;
    let server = known(&call, &given.server.to_string()).await?;
    let remote = call.require::<dyn RemotePostgres>()?;
    let found = timeout(WAIT, remote.databases(call.db(), &server.id))
        .await
        .map_err(|_| slow(&server))??;
    call.require::<Asked>()?
        .note(&call, &server.id, names_of(found));
    Ok(Before::Proceed)
}

pub(crate) fn run() -> FunctionDef {
    function::<OfServer, Begun>(RUN)
        .kind(Kind::Action)
        .access(Level::Admin, MANAGE)
        .unowned()
        .handler(|call: Call<OfServer>| async move {
            let tx = call.tx()?;
            let server = known(&call, &call.params().server.to_string()).await?;
            let found = call
                .require::<Asked>()?
                .take(&call, &server.id)
                .ok_or_else(|| {
                    KeelError::conflict(UNASKED).param("server", server.name.as_str())
                })?;
            let saved = rule::of_server(&server.id).lock_exclusive().one(tx).await?;
            let databases = chosen(saved.as_ref(), found);
            let tasks = enqueued(&call, tx, &server.id, databases, true).await?;
            let begun = Begun::of(&call, &tasks, NONE_STARTED)?;
            wake_after_commit(&call, tasks)?;
            Ok(begun)
        })
}
