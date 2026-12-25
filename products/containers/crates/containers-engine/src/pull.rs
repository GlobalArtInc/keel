use std::ops::ControlFlow;
use std::time::Instant;

use serde::Deserialize;

use crate::auth::RegistryAuth;
use crate::decode::{Ending, RECORD_LIMIT, Record, each_record, or_default};
use crate::engine::Engine;
use crate::error::{Error, tidy};
use crate::http::Request;
use crate::path::IMAGE;
use crate::wire::{Patience, Timeouts};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Progress {
    pub layer: Option<String>,
    pub status: String,
    pub current: Option<i64>,
    pub total: Option<i64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Said {
    id: Option<String>,
    #[serde(default, deserialize_with = "or_default")]
    status: String,
    #[serde(default, deserialize_with = "or_default")]
    progress_detail: Detail,
    error: Option<String>,
    error_detail: Option<Failure>,
}

#[derive(Default, Deserialize)]
struct Detail {
    current: Option<i64>,
    total: Option<i64>,
}

#[derive(Deserialize)]
struct Failure {
    #[serde(default, deserialize_with = "or_default")]
    message: String,
}

pub(crate) fn pull(
    engine: &Engine,
    within: Timeouts,
    until: Option<Instant>,
    reference: &str,
    auth: Option<&RegistryAuth>,
    on_progress: &mut dyn FnMut(Progress) -> ControlFlow<()>,
) -> Result<Ending, Error> {
    let (name, version) = split(reference).ok_or(Error::Invalid(IMAGE))?;
    let path = engine
        .path()
        .fixed("images")
        .fixed("create")
        .query("fromImage", name)?
        .query("tag", version)?;
    let request = Request {
        auth,
        ..Request::post(path)
    };
    let answer = engine.listen(&request, Patience::SilenceUntil(until), within)?;
    let secrets = auth.map(RegistryAuth::secrets).unwrap_or_default();
    each_record(answer.body, |said: Record<Said>| {
        let Record::Whole(said) = said else {
            return Err(Error::TooLarge {
                limit: RECORD_LIMIT,
            });
        };
        let detail = said.error_detail.map(|failure| failure.message);
        if let Some(message) = said.error.or(detail) {
            return Err(Error::Refused {
                status: 200,
                message: tidy(&message, &secrets),
            });
        }
        Ok(on_progress(Progress {
            layer: said.id.map(|id| tidy(&id, &secrets)),
            status: tidy(&said.status, &secrets),
            current: said.progress_detail.current,
            total: said.progress_detail.total,
        }))
    })
}

fn split(reference: &str) -> Option<(&str, &str)> {
    let (tagged, digest) = match reference.split_once('@') {
        Some((tagged, digest)) => (tagged, Some(digest)),
        None => (reference, None),
    };
    let last_part = tagged.rfind('/').map_or(0, |slash| slash + 1);
    let (name, tag) = match tagged[last_part..].find(':') {
        Some(colon) => (
            &tagged[..last_part + colon],
            Some(&tagged[last_part + colon + 1..]),
        ),
        None => (tagged, None),
    };
    let version = digest.or(tag)?;
    (!name.is_empty() && !version.is_empty()).then_some((name, version))
}

#[cfg(test)]
mod tests {
    use super::split;

    #[test]
    fn a_reference_names_one_image_or_is_refused() {
        assert_eq!(
            split("localhost:5000/a/b:1"),
            Some(("localhost:5000/a/b", "1"))
        );
        assert_eq!(split("r.io/a:1@sha256:00"), Some(("r.io/a", "sha256:00")));
        for every_tag in ["r.io/a", "localhost:5000/a", "r.io/a:", "r.io/a@", ":1", ""] {
            assert_eq!(split(every_tag), None, "{every_tag}");
        }
    }
}
