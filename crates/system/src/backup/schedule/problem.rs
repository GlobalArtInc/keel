use keel_sdk::prelude::*;

use super::archive::{Model, all, ids_of};
use super::entity::found;
use super::{SOURCE, Working};
use crate::backup::keep::Away;
use crate::backup::storage::copy::{CopyView, copies_of};
use crate::backup::storage::parted;
use crate::backup::storage::uses::health;
use crate::notify::api::{ProblemSource, Raise, Severity};

pub(super) const STATE: &str = "backup.schedule.state";
pub(super) const STOPPED: &str = "backup.schedule.error.stopped";
const UNANSWERED: &str = "backup.schedule.error.unanswered";
const PROBLEM_FAILED: &str = "backup.schedule.problem.failed";
const PROBLEM_UNSENT: &str = "backup.schedule.problem.unsent";
const SUBJECT: &str = "panel";

pub(super) fn source(working: Arc<Working>) -> ProblemSource {
    ProblemSource::new(STATE, move |db| {
        let working = working.clone();
        async move { raised(&db, &working).await }
    })
}

async fn raised(db: &Db, working: &Working) -> Result<Vec<Raise>> {
    let Some(schedule) = found(db).await?.filter(|row| row.enabled) else {
        return Ok(Vec::new());
    };
    let mut raised = Vec::new();
    if let Some(error) = schedule.error
        && (error != STOPPED || !working.is_taking())
    {
        let params = told(&error, schedule.error_params.unwrap_or_default());
        raised.push(Raise::new(PROBLEM_FAILED, SUBJECT, Severity::Warning).params(params)?);
    }
    let rows = all(db).await?;
    let copies = copies_of(db, SOURCE, &ids_of(&rows)).await?;
    raised.extend(unsent(db, &rows, &copies).await?);
    Ok(raised)
}

async fn unsent(db: &Db, rows: &[Model], copies: &[CopyView]) -> Result<Option<Raise>> {
    let Some(newest) = rows.first() else {
        return Ok(None);
    };
    let Some(storage) = &newest.storage_id else {
        return Ok(None);
    };
    if newest.away(copies) == Away::Stored {
        return Ok(None);
    }
    let Some(health) = health(db, storage).await? else {
        return Ok(None);
    };
    let of_copy = newest.own(copies).find_map(|copy| copy.error.clone());
    let (key, params) = if let Some(unsent) = &newest.unsent {
        let (key, params) = parted(unsent);
        (key.to_owned(), params)
    } else if let Some(error) = of_copy {
        (error.key, error.params)
    } else if health.is_working {
        return Ok(None);
    } else {
        let (key, params) = parted(health.error.as_deref().unwrap_or(UNANSWERED));
        (key.to_owned(), params)
    };
    let waiting = rows
        .iter()
        .filter(|row| row.storage_id.is_some() && row.away(copies) != Away::Stored)
        .count();
    let mut params = told(&key, params);
    params["storage"] = json!(health.name);
    params["waiting"] = json!(waiting);
    let raise = Raise::new(PROBLEM_UNSENT, SUBJECT, Severity::Warning).params(params)?;
    Ok(Some(raise))
}

fn told(key: &str, params: Value) -> Value {
    let mut params = match params {
        Value::Object(_) => params,
        _ => json!({}),
    };
    params["error"] = json!(key);
    params
}
