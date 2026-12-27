use std::error::Error as StdError;

use keel_age::{Identity, Sealer, description_key};
use keel_sdk::chrono::{DateTime, Utc};
use keel_sdk::prelude::*;
use keel_sdk::serde_json;

use super::archive::hex;
use super::entity::Model;
use crate::backup::storage::seal::written;

pub(super) const FORMAT: u32 = 1;

#[derive(Serialize)]
#[serde(crate = "keel_sdk::serde")]
struct Envelope {
    format: u32,
    body: String,
    mac: Option<String>,
}

#[derive(Serialize)]
#[serde(crate = "keel_sdk::serde", rename_all = "camelCase")]
struct Body<'a> {
    id: &'a str,
    kind: &'a str,
    at: DateTime<Utc>,
    bytes: i64,
    keel: &'a str,
    key_id: Option<&'a str>,
    instance: String,
    #[serde(flatten)]
    open: Option<Contents<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    sealed: Option<String>,
}

#[derive(Serialize)]
#[serde(crate = "keel_sdk::serde")]
struct Contents<'a> {
    server: &'a str,
    label: &'a str,
    digest: &'a str,
    size: i64,
    details: &'a Value,
}

pub(super) struct Origin {
    pub instance: Id,
    pub keel: String,
    pub server: String,
}

pub(super) fn name_of(object: &str) -> String {
    let stem = object.split_once('.').map_or(object, |(stem, _)| stem);
    format!("{stem}.json")
}

pub(super) fn described(
    row: &Model,
    origin: &Origin,
    identity: Option<&Identity>,
) -> Result<Vec<u8>> {
    let contents = Contents {
        server: &origin.server,
        label: &row.label,
        digest: &row.digest,
        size: row.size,
        details: &row.details,
    };
    let (open, sealed) = match identity {
        Some(identity) => (None, Some(sealed(identity, &contents)?)),
        None => (Some(contents), None),
    };
    let body = serde_json::to_string(&Body {
        id: &row.id,
        kind: &row.kind,
        at: row.created_at,
        bytes: row.bytes,
        keel: &origin.keel,
        key_id: row.key_id.as_deref(),
        instance: origin.instance.to_string(),
        open,
        sealed,
    })?;
    let mac = identity.map(|identity| hex(&description_key(identity).sign(body.as_bytes())));
    Ok(serde_json::to_vec(&Envelope {
        format: FORMAT,
        body,
        mac,
    })?)
}

fn sealed(identity: &Identity, contents: &Contents<'_>) -> Result<String> {
    let text = serde_json::to_vec(contents)?;
    let (mut sealed, mut sealer) = Sealer::to(&identity.recipient()).map_err(internal)?;
    sealer.update(&text, &mut sealed).map_err(internal)?;
    sealer.finish(&mut sealed).map_err(internal)?;
    Ok(written(&sealed))
}

fn internal(error: impl StdError + Send + Sync + 'static) -> KeelError {
    KeelError::internal("keel.error.internal").source(error)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_description_of_a_copy_lies_beside_it() {
        for (object, name) in [
            ("v1/01A/site/01B.age", "v1/01A/site/01B.json"),
            ("v1/01A/site/01B.tar.zst", "v1/01A/site/01B.json"),
            ("v1/01A/database/01B.dump", "v1/01A/database/01B.json"),
        ] {
            assert_eq!(name_of(object), name);
        }
    }
}
