use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer};

use crate::error::Error;
use crate::http::Body;

const OBJECT_LIMIT: usize = 1024 * 1024;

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

pub(crate) fn each_object<T: DeserializeOwned>(
    mut body: Body,
    mut take: impl FnMut(T) -> Result<(), Error>,
) -> Result<(), Error> {
    let mut line = Vec::new();
    loop {
        let ready = body.fill()?;
        let bytes = body.bytes(ready);
        let end = bytes.iter().position(|byte| *byte == b'\n');
        let taken = end.map_or(ready, |end| end + 1);
        if line.len() + taken > OBJECT_LIMIT {
            return Err(Error::TooLarge {
                limit: OBJECT_LIMIT,
            });
        }
        line.extend_from_slice(&bytes[..taken]);
        body.consume(taken);
        if end.is_some() || ready == 0 {
            for object in serde_json::Deserializer::from_slice(&line).into_iter() {
                take(object.map_err(|_| Error::unread("the stream carries malformed JSON"))?)?;
            }
            line.clear();
        }
        if ready == 0 {
            return Ok(());
        }
    }
}
