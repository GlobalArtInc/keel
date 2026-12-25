use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::system::Texts;

use crate::api::{Reader, STATE_CONNECTED};
use crate::server::{Cause, Model, STATE_ERROR, STATE_NO_ENGINE, STATE_NO_POLICY, STATE_SILENT};

const SETUP: &str = "keel containers setup";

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
        _ => None,
    })
}

fn reason(row: &Model, reader: Reader<'_>) -> Result<String> {
    let told = Cause::of(row)?.and_then(|cause| {
        reader
            .texts
            .text(reader.lang, &cause.key, &Value::Object(cause.params))
    });
    Ok(told.unwrap_or_else(|| {
        say(
            reader.texts,
            reader.lang,
            "containers.server.error.other",
            json!({}),
        )
    }))
}
