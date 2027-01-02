use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

use keel_sdk::chrono::{DateTime, Duration, SecondsFormat, Utc};
use keel_sdk::prelude::*;
use keel_sdk::system::{Backups, RestoreFault, UnfinishedRestore};

use crate::notify::api::{ProblemSource, Raise, Severity};

pub const SOURCE: &str = "backup.restore.state";
pub const PROBLEM_UNCHANGED: &str = "backup.restore.problem.unchanged";
pub const PROBLEM_HALF: &str = "backup.restore.problem.half";
const FAULT_ARCHIVE: &str = "backup.restore.fault.archive";
const FAULT_CONNECTION: &str = "backup.restore.fault.connection";
const FAULT_DATABASE: &str = "backup.restore.fault.database";
const FAULT_FILE: &str = "backup.restore.fault.file";
const FAULT_SOURCE: &str = "backup.restore.fault.source";
const FAULT_OTHER: &str = "backup.restore.fault.other";
const FAULT_STOPPED: &str = "backup.restore.fault.stopped";
const KEPT: Duration = Duration::days(7);

#[derive(Default)]
pub(super) struct Watch {
    parts: OnceLock<(Arc<dyn Backups>, Arc<dyn Clock>)>,
    is_outdated: AtomicBool,
}

pub(super) fn register(r: &mut Registrar) {
    let watch = Arc::new(Watch::default());
    r.provide::<Watch>(watch.clone()).contribute(source(watch));
}

pub(super) fn attached(ctx: &Context) -> Result<()> {
    let parts = (ctx.require::<dyn Backups>()?, ctx.require::<dyn Clock>()?);
    ctx.require::<Watch>()?
        .parts
        .set(parts)
        .map_err(|_| KeelError::internal("keel.error.internal"))
}

fn source(watch: Arc<Watch>) -> ProblemSource {
    let told = watch.clone();
    ProblemSource::new(SOURCE, move |_| {
        let watch = watch.clone();
        async move {
            let (backups, clock) = watch
                .parts
                .get()
                .ok_or_else(|| KeelError::unavailable("keel.error.unavailable"))?;
            let unfinished = backups.unfinished_restore().await?;
            let raise = unfinished
                .as_ref()
                .map(|restore| raised(restore, clock.now()))
                .transpose()?
                .flatten();
            watch
                .is_outdated
                .store(unfinished.is_some() && raise.is_none(), Ordering::Relaxed);
            Ok(raise.into_iter().collect())
        }
    })
    .silent_when(move |_| told.is_outdated.load(Ordering::Relaxed))
}

fn raised(restore: &UnfinishedRestore, now: DateTime<Utc>) -> Result<Option<Raise>> {
    let (key, severity) = if restore.is_database_new {
        (PROBLEM_HALF, Severity::Critical)
    } else if now - restore.at < KEPT {
        (PROBLEM_UNCHANGED, Severity::Warning)
    } else {
        return Ok(None);
    };
    let (error, mut params) = told(restore.fault.as_ref());
    params["error"] = json!(error);
    params["archive"] = json!(
        restore
            .archive
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
    );
    let subject = restore.at.to_rfc3339_opts(SecondsFormat::Secs, true);
    Raise::new(key, &subject, severity).params(params).map(Some)
}

fn told(fault: Option<&RestoreFault>) -> (&'static str, Value) {
    match fault {
        None => (FAULT_STOPPED, json!({})),
        Some(RestoreFault::Archive) => (FAULT_ARCHIVE, json!({})),
        Some(RestoreFault::Database {
            step,
            code: Some(code),
        }) => (FAULT_DATABASE, json!({ "step": step, "code": code })),
        Some(RestoreFault::Database { step, code: None }) => {
            (FAULT_CONNECTION, json!({ "step": step }))
        }
        Some(RestoreFault::File { path, failure }) => {
            (FAULT_FILE, json!({ "path": path, "failure": failure }))
        }
        Some(RestoreFault::Source { name }) => (FAULT_SOURCE, json!({ "name": name })),
        Some(RestoreFault::Other) => (FAULT_OTHER, json!({})),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_restore_that_changed_nothing_is_told_for_a_week_and_a_half_done_one_until_it_is_redone() {
        let at: DateTime<Utc> = "2026-09-21T12:10:00.5Z".parse().expect("an instant");
        let mut restore = UnfinishedRestore {
            archive: "/var/lib/keel/backups/keel-0.8.0.tar.zst".into(),
            at,
            is_database_new: false,
            fault: Some(RestoreFault::Database {
                step: "copy note_item in".into(),
                code: Some("23503".into()),
            }),
        };
        let week = at + KEPT;
        let raise = |restore: &UnfinishedRestore, now| raised(restore, now).expect("serialises");
        let told = raise(&restore, week - Duration::seconds(1)).expect("a problem");
        assert_eq!(
            (told.key.as_str(), told.subject.as_str(), told.severity),
            (PROBLEM_UNCHANGED, "2026-09-21T12:10:00Z", Severity::Warning)
        );
        assert_eq!(
            told.params,
            json!({
                "step": "copy note_item in", "code": "23503", "error": FAULT_DATABASE,
                "archive": "keel-0.8.0.tar.zst",
            })
        );
        assert_eq!(raise(&restore, week), None);

        restore.is_database_new = true;
        restore.fault = None;
        let told = raise(&restore, week).expect("a problem");
        assert_eq!(
            (told.key.as_str(), told.severity),
            (PROBLEM_HALF, Severity::Critical)
        );
        assert_eq!(told.params["error"], json!(FAULT_STOPPED));
    }
}
