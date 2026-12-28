use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::system::Texts;

use crate::api::{Cause, Reader, STATE_CONNECTED};
use crate::server::{
    Model, STATE_COPIED, STATE_ERROR, STATE_NO_ENGINE, STATE_NO_POLICY, STATE_PENDING,
    STATE_RESTORED, STATE_REVOKED, STATE_SILENT,
};

pub(crate) const SETUP: &str = "keel containers setup";

pub(crate) fn say(texts: &dyn Texts, lang: &str, key: &str, params: Value) -> String {
    texts
        .text(lang, key, &params)
        .unwrap_or_else(|| key.to_owned())
}

pub(crate) fn shown_name(texts: &dyn Texts, lang: &str, row: &Model) -> String {
    if row.node.is_none() {
        say(texts, lang, "containers.server.local_name", json!({}))
    } else {
        row.name.clone()
    }
}

pub(crate) fn moment(seen: DateTime<Utc>, reader: Reader<'_>) -> String {
    let (seen, now) = (
        seen.with_timezone(&reader.tz),
        reader.now.with_timezone(&reader.tz),
    );
    let shape = if seen.date_naive() == now.date_naive() {
        "%H:%M"
    } else {
        "%Y-%m-%d %H:%M"
    };
    seen.format(shape).to_string()
}

pub(crate) fn note(row: &Model, reader: Reader<'_>) -> Result<Option<String>> {
    if row.state == STATE_CONNECTED {
        return Ok(None);
    }
    let name = shown_name(reader.texts, reader.lang, row);
    let tell = |key: &str, params: Value| Some(say(reader.texts, reader.lang, key, params));
    Ok(match row.state.as_str() {
        STATE_SILENT => match row.seen_at {
            Some(seen) => tell(
                "containers.server.note.silent",
                json!({ "name": name, "at": moment(seen, reader) }),
            ),
            None => tell("containers.server.note.never", json!({ "name": name })),
        },
        STATE_NO_POLICY => tell(
            "containers.server.note.no_policy",
            json!({ "name": name, "command": SETUP }),
        ),
        STATE_NO_ENGINE => tell(
            "containers.server.note.no_engine",
            json!({ "name": name, "command": SETUP }),
        ),
        STATE_ERROR => tell(
            "containers.server.note.error",
            json!({ "name": name, "reason": reason(row, reader)? }),
        ),
        STATE_PENDING => tell("containers.server.note.pending", json!({ "name": name })),
        STATE_COPIED => tell("containers.server.note.copied", json!({ "name": name })),
        STATE_RESTORED => tell("containers.server.note.restored", json!({ "name": name })),
        STATE_REVOKED => tell("containers.server.note.revoked", json!({ "name": name })),
        _ => None,
    })
}

pub(crate) fn whole_note(row: &Model, reader: Reader<'_>) -> Result<Option<String>> {
    if let Some(reason) = problem(row, reader) {
        let name = shown_name(reader.texts, reader.lang, row);
        return Ok(Some(say(
            reader.texts,
            reader.lang,
            "containers.server.note.error",
            json!({ "name": name, "reason": reason }),
        )));
    }
    note(row, reader)
}

pub(crate) fn problem(row: &Model, reader: Reader<'_>) -> Option<String> {
    if row.state != STATE_CONNECTED || row.problems.0.is_empty() {
        return None;
    }
    let told: Vec<String> = row
        .problems
        .0
        .iter()
        .map(|cause| spoken(Some(cause), reader))
        .collect();
    Some(told.join("; "))
}

fn reason(row: &Model, reader: Reader<'_>) -> Result<String> {
    Ok(spoken(Cause::of(row)?.as_ref(), reader))
}

fn spoken(cause: Option<&Cause>, reader: Reader<'_>) -> String {
    let told = cause.and_then(|cause| {
        let params = Value::Object(cause.params.clone());
        reader.texts.text(reader.lang, &cause.key, &params)
    });
    told.unwrap_or_else(|| {
        say(
            reader.texts,
            reader.lang,
            "containers.server.error.other",
            json!({}),
        )
    })
}
