use std::ops::ControlFlow;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer};

use crate::error::{Error, plain};
use crate::http::Body;

pub(crate) const RECORD_LIMIT: usize = 1024 * 1024;

pub(crate) fn or_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de> + Default,
{
    Ok(Option::deserialize(deserializer)?.unwrap_or_default())
}

pub(crate) fn unix_time(what: &'static str, at: SystemTime) -> Result<String, Error> {
    let since = at
        .duration_since(UNIX_EPOCH)
        .map_err(|_| Error::Invalid(what))?;
    Ok(format!("{}.{:09}", since.as_secs(), since.subsec_nanos()))
}

pub(crate) fn whole_seconds(grace: Duration) -> String {
    grace
        .as_secs()
        .saturating_add(u64::from(grace.subsec_nanos() > 0))
        .to_string()
}

pub(crate) fn tidied<'de, D: Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
    or_default(deserializer).map(|text: String| plain(&text))
}

pub(crate) fn tidied_list<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Vec<String>, D::Error> {
    or_default(deserializer).map(|list: Vec<String>| list.iter().map(|text| plain(text)).collect())
}

pub(crate) fn image_id<'de, D: Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
    or_default(deserializer).map(|id: String| {
        if is_full_number(&id) {
            format!("sha256:{id}")
        } else {
            id
        }
    })
}

pub(crate) fn is_full_number(id: &str) -> bool {
    id.len() == 64 && id.bytes().all(|byte| byte.is_ascii_hexdigit())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[must_use]
pub enum Ending {
    Finished,
    Stopped,
}

pub(crate) enum Record<T> {
    Whole(T),
    TooLong,
}

pub(crate) fn each_record<T: DeserializeOwned>(
    mut body: Body,
    mut take: impl FnMut(Record<T>) -> Result<ControlFlow<()>, Error>,
) -> Result<Ending, Error> {
    let mut line = Vec::new();
    let mut skipping = false;
    loop {
        let ready = body.fill()?;
        let bytes = body.bytes(ready);
        let end = bytes.iter().position(|byte| *byte == b'\n');
        let taken = end.map_or(ready, |end| end + 1);
        let overflows = !skipping && line.len() + taken > RECORD_LIMIT;
        if !skipping && !overflows {
            line.extend_from_slice(&bytes[..taken]);
        }
        body.consume(taken);
        if overflows {
            skipping = true;
            line = Vec::new();
            if take(Record::TooLong)?.is_break() {
                return Ok(Ending::Stopped);
            }
        }
        if end.is_some() || ready == 0 {
            for object in serde_json::Deserializer::from_slice(&line).into_iter() {
                let object =
                    object.map_err(|_| Error::unread("the stream carries malformed JSON"))?;
                if take(Record::Whole(object))?.is_break() {
                    return Ok(Ending::Stopped);
                }
            }
            line.clear();
            skipping = false;
        }
        if ready == 0 {
            return Ok(Ending::Finished);
        }
    }
}
