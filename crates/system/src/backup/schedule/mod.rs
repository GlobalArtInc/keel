pub(super) mod archive;
mod entity;
mod form;
mod problem;
mod summary;
mod take;
mod tend;

use std::collections::BTreeMap;
use std::sync::{Mutex as Quick, MutexGuard, PoisonError};

use keel_sdk::prelude::*;
use tokio::sync::{Mutex, OwnedMutexGuard};

use crate::cron::api::CronJob;

pub(super) use entity::without;
pub(super) use summary::notice;
pub(super) use take::{Draft, LEFTOVER, blocking, swept, unstopped};

pub const GET: &str = "backup.schedule.get";
pub const EDIT: &str = "backup.schedule.edit";
pub const RUN: &str = "backup.schedule.run";
pub const STORAGES: &str = "backup.schedule.storages";
pub const DUE: &str = "backup.schedule.due";
pub const TAKE: &str = "backup.schedule.take";
pub const TEND: &str = "backup.schedule.tend";
pub const FUNCTIONS: [&str; 7] = [GET, EDIT, RUN, STORAGES, DUE, TAKE, TEND];
pub const HOURLY: &str = "backup.schedule.hourly";
pub const SOURCE: &str = "backup.archive";
pub const STATE: &str = "backup.schedule.state";
const TABLE: &str = "backup_schedule";
const EVERY_HOUR: &str = "0 * * * *";

#[derive(Default)]
pub(super) struct Working {
    taking: Mutex<()>,
    files: Arc<Mutex<()>>,
    used: Arc<Used>,
}

#[derive(Default)]
struct Used(Quick<BTreeMap<String, usize>>);

impl Used {
    fn files(&self) -> MutexGuard<'_, BTreeMap<String, usize>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

pub(super) struct InUse {
    used: Arc<Used>,
    file: String,
}

impl Drop for InUse {
    fn drop(&mut self) {
        let mut files = self.used.files();
        if let Some(times) = files.get_mut(&self.file) {
            *times -= 1;
            if *times == 0 {
                files.remove(&self.file);
            }
        }
    }
}

impl Working {
    fn is_taking(&self) -> bool {
        self.taking.try_lock().is_err()
    }

    pub(super) async fn files(&self) -> OwnedMutexGuard<()> {
        self.files.clone().lock_owned().await
    }

    pub(super) async fn using(&self, file: &str) -> InUse {
        let _files = self.files().await;
        *self.used.files().entry(file.to_owned()).or_default() += 1;
        InUse {
            used: self.used.clone(),
            file: file.to_owned(),
        }
    }

    pub(super) fn is_used(&self, file: &str) -> bool {
        self.used.files().contains_key(file)
    }
}

pub(super) fn register(r: &mut Registrar) {
    let working = Arc::new(Working::default());
    r.provide::<Working>(working.clone())
        .function(form::get())
        .function(form::edit())
        .function(form::storages())
        .function(take::run())
        .function(take::due())
        .function(take::take())
        .function(tend::tend())
        .contribute(form::uses())
        .contribute(problem::source(working))
        .contribute(
            BackupSource::new(STATE, |_| async { Ok(()) })
                .restore(|_| async { Ok(()) })
                .forget(TABLE, "error")
                .forget(TABLE, "error_params"),
        )
        .contribute(CronJob::new(HOURLY, EVERY_HOUR, |run| async move {
            let due = run.invoke(DUE, json!({})).await;
            let tended = run.invoke(TEND, json!({})).await;
            if let (Err(_), Err(error)) = (&due, &tended) {
                tracing::error!(error = %error, "the copies of the panel could not be looked after");
            }
            due.and(tended).map(drop)
        }));
}
