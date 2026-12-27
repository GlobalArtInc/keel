use keel_sdk::prelude::*;
use keel_sdk::system::Texts;

use super::entity::{Model, found};
use super::problem::STOPPED;
use super::{EDIT, Working};
use crate::backup::list::dated;
use crate::backup::storage::Words;
use crate::backup::storage::uses::health;
use crate::cron::api::Pace;

const OFF_TITLE: &str = "backup.schedule.notice.off.title";
const OFF_TEXT: &str = "backup.schedule.notice.off.text";
const OFF_OPEN: &str = "backup.schedule.notice.off.open";
const FAILED: &str = "backup.schedule.notice.failed";
const KEPT_HERE: &str = "backup.schedule.notice.here";
const KEPT_BOTH: &str = "backup.schedule.notice.both";
const NEXT: &str = "backup.schedule.notice.next";

pub(in crate::backup) async fn notice<P>(call: &Call<P>) -> Result<Notice> {
    let words = Words::of(call)?;
    let is_taking = call.require::<Working>()?.is_taking();
    let Some(row) = found(call.db()).await?.filter(|row| row.enabled) else {
        return Ok(Notice::new(words.say(OFF_TITLE, json!({})))
            .tone(NoticeTone::Warning)
            .text(words.say(OFF_TEXT, json!({})))
            .open(words.say(OFF_OPEN, json!({})), EDIT, []));
    };
    if let Some(reason) = failure(&words, &row, is_taking) {
        return Ok(Notice::new(words.say(FAILED, json!({})))
            .tone(NoticeTone::Warning)
            .text(reason));
    }
    Ok(Notice::new(planned(call, &words, &row).await?).tone(NoticeTone::Info))
}

pub(super) fn failure(words: &Words, row: &Model, is_taking: bool) -> Option<String> {
    row.error
        .as_deref()
        .filter(|error| *error != STOPPED || !is_taking)
        .map(|error| words.say(error, row.error_params.clone().unwrap_or_default()))
}

async fn planned<P>(call: &Call<P>, words: &Words, row: &Model) -> Result<String> {
    let texts = call.require::<dyn Texts>()?;
    let when = Pace::said(texts.as_ref(), &call.principal().lang, &row.schedule);
    let plan = row.plan();
    let storage = match &plan.storage {
        Some(storage) => health(call.db(), storage)
            .await?
            .map(|storage| storage.name),
        None => None,
    };
    let key = if storage.is_some() {
        KEPT_BOTH
    } else {
        KEPT_HERE
    };
    let params = json!({
        "when": when,
        "local": plan.keep.here,
        "remote": plan.keep.there,
        "storage": storage,
    });
    let kept = words.say(key, params);
    let Some(next_at) = row.next_at else {
        return Ok(kept);
    };
    let next = words.say(NEXT, json!({ "next": dated(next_at, call.tz()) }));
    Ok(format!("{kept} {next}"))
}
