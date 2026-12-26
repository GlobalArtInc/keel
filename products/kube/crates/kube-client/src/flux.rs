use chrono::{DateTime, Utc};
use serde::Deserialize;

use crate::address::{Namespace, ObjectKind, ObjectName, Path, Scope};
use crate::client::Client;
use crate::error::Error;
use crate::pages::{Objects, Placed};
use crate::source::without_logins;
use crate::text::clean;

const NOTIFICATION: &str = "notification.toolkit.fluxcd.io";
const KUSTOMIZE: &str = "kustomize.toolkit.fluxcd.io";
const READY: &str = "Ready";
const RECONCILING: &str = "Reconciling";
const RETRYING: &str = "ProgressingWithRetry";
const YES: &str = "True";
const NO: &str = "False";
const APPLIED: [&str; 2] = ["ReconciliationSucceeded", "deployed"];
const NAME_CAP: usize = 253;
const REASON_CAP: usize = 128;
const MESSAGE_CAP: usize = 1000;
const REVISION_CAP: usize = 512;
const DIGEST_LEAST: usize = 40;
const DIGEST_SHOWN: usize = 7;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FluxObjects {
    pub objects: Vec<FluxObject>,
    pub cut: bool,
    pub closed: Vec<Namespace>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FluxObject {
    pub name: String,
    pub object: Option<ObjectName>,
    pub namespace: Option<Namespace>,
    pub state: FluxState,
    pub reason: Option<String>,
    pub message: Option<String>,
    pub since: Option<DateTime<Utc>>,
    pub revision: Option<String>,
    pub applied: Option<FluxApplied>,
    pub applied_unknown: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FluxState {
    Ready,
    Failed,
    Progressing,
    Suspended,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FluxApplied {
    pub revision: String,
    pub at: DateTime<Utc>,
}

#[derive(Deserialize)]
struct RawFlux {
    metadata: Option<RawMeta>,
    spec: Option<RawSpec>,
    status: Option<RawStatus>,
}

#[derive(Default, Deserialize)]
struct RawMeta {
    name: Option<String>,
    namespace: Option<String>,
    generation: Option<i64>,
}

#[derive(Default, Deserialize)]
struct RawSpec {
    suspend: Option<bool>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawStatus {
    observed_generation: Option<i64>,
    conditions: Option<Vec<RawCondition>>,
    last_applied_revision: Option<String>,
    last_attempted_revision: Option<String>,
    artifact: Option<RawRevision>,
    history: Option<Vec<RawSnapshot>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawCondition {
    r#type: Option<String>,
    status: Option<String>,
    reason: Option<String>,
    message: Option<String>,
    last_transition_time: Option<DateTime<Utc>>,
}

#[derive(Deserialize)]
struct RawRevision {
    revision: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawSnapshot {
    status: Option<String>,
    last_reconciled_status: Option<String>,
    last_deployed: Option<DateTime<Utc>>,
    first_reconciled: Option<DateTime<Utc>>,
    last_reconciled: Option<DateTime<Utc>>,
    chart_version: Option<String>,
    metadata: Option<RawRevision>,
}

impl Placed for RawFlux {
    fn home(&self) -> Option<&str> {
        self.metadata.as_ref()?.namespace.as_deref()
    }
}

impl Client {
    pub async fn flux_objects(
        &self,
        kind: &ObjectKind,
        scope: &Scope,
        most: usize,
    ) -> Result<FluxObjects, Error> {
        let mut found = self
            .wire
            .capped(
                scope,
                |namespace| Path::of(kind, namespace),
                &mut Objects(RawFlux::read),
                most,
            )
            .await?;
        if kind.group() == NOTIFICATION {
            for object in &mut found.items {
                object.message = None;
            }
        }
        for object in &mut found.items {
            object.applied_unknown &= kind.group() == KUSTOMIZE;
            if object.applied_unknown {
                object.applied = None;
            }
        }
        Ok(FluxObjects {
            objects: found.items,
            cut: found.cut,
            closed: found.closed,
        })
    }
}

impl RawFlux {
    fn read(self) -> FluxObject {
        let meta = self.metadata.unwrap_or_default();
        let is_suspended = self.spec.and_then(|spec| spec.suspend) == Some(true);
        let status = self.status.unwrap_or_default();
        let raw = meta.name.unwrap_or_default();
        let name = clean(&raw, NAME_CAP);
        let namespace = meta
            .namespace
            .and_then(|namespace| Namespace::parse(&namespace).ok());
        let state = if is_suspended {
            FluxState::Suspended
        } else {
            status.state(meta.generation)
        };
        let ready = status.condition(READY);
        let failure = ready.filter(|_| state == FluxState::Failed);
        FluxObject {
            object: ObjectName::parse(&raw)
                .ok()
                .filter(|_| namespace.is_some() && name == raw),
            name,
            namespace,
            state,
            reason: failure.and_then(|ready| said(ready.reason.as_deref()?, REASON_CAP)),
            message: failure.and_then(|ready| {
                let message = without_logins(ready.message.as_deref()?);
                said(&message, MESSAGE_CAP)
            }),
            since: ready.and_then(|ready| ready.last_transition_time),
            revision: status.revision().and_then(short),
            applied: status.applied(),
            applied_unknown: status.has_no_history() && status.last_applied_revision.is_some(),
        }
    }
}

impl RawStatus {
    fn condition(&self, kind: &str) -> Option<&RawCondition> {
        self.conditions
            .iter()
            .flatten()
            .find(|condition| condition.r#type.as_deref() == Some(kind))
    }

    fn word(&self, kind: &str) -> Option<&str> {
        self.condition(kind)?.status.as_deref()
    }

    fn state(&self, generation: Option<i64>) -> FluxState {
        let ready = self.word(READY);
        let reconciling = self
            .condition(RECONCILING)
            .filter(|condition| condition.status.as_deref() == Some(YES));
        let is_reconciling = reconciling.is_some();
        let is_retrying =
            reconciling.is_some_and(|condition| condition.reason.as_deref() == Some(RETRYING));
        let is_behind = self
            .observed_generation
            .zip(generation)
            .is_some_and(|(observed, own)| observed < own);
        match ready {
            Some(NO) if !is_reconciling || is_retrying => FluxState::Failed,
            _ if is_reconciling || is_behind => FluxState::Progressing,
            None | Some(YES) => FluxState::Ready,
            Some(_) => FluxState::Progressing,
        }
    }

    fn revision(&self) -> Option<&str> {
        let artifact = || self.artifact.as_ref()?.revision.as_deref();
        self.last_attempted_revision
            .as_deref()
            .or(self.last_applied_revision.as_deref())
            .or_else(artifact)
    }

    fn has_no_history(&self) -> bool {
        self.history.as_ref().is_none_or(Vec::is_empty)
    }

    fn applied(&self) -> Option<FluxApplied> {
        self.history
            .iter()
            .flatten()
            .filter_map(|snapshot| snapshot.applied(self.last_applied_revision.as_deref()))
            .max_by_key(|(seen, _)| *seen)
            .map(|(_, applied)| applied)
            .or_else(|| {
                let ready = self.condition(READY)?;
                if ready.status.as_deref() != Some(YES) {
                    return None;
                }
                Some(FluxApplied {
                    revision: short(self.last_applied_revision.as_deref()?)?,
                    at: ready.last_transition_time?,
                })
            })
    }
}

impl RawSnapshot {
    fn applied(&self, last: Option<&str>) -> Option<(DateTime<Utc>, FluxApplied)> {
        let word = self
            .last_reconciled_status
            .as_ref()
            .or(self.status.as_ref());
        if !APPLIED.contains(&word?.as_str()) {
            return None;
        }
        let noted = || self.metadata.as_ref()?.revision.as_deref();
        let revision = self.chart_version.as_deref().or_else(noted).or(last)?;
        let applied = FluxApplied {
            revision: short(revision)?,
            at: self.last_deployed.or(self.first_reconciled)?,
        };
        Some((self.last_deployed.or(self.last_reconciled)?, applied))
    }
}

fn said(text: &str, cap: usize) -> Option<String> {
    Some(clean(text, cap)).filter(|text| !text.is_empty())
}

fn short(text: &str) -> Option<String> {
    let mut text = said(text, REVISION_CAP)?;
    let start = text.rfind(['@', ':', '/']).map_or(0, |place| place + 1);
    let digest = &text.as_bytes()[start..];
    if digest.len() >= DIGEST_LEAST && digest.iter().all(u8::is_ascii_hexdigit) {
        text.truncate(start + DIGEST_SHOWN);
    }
    Some(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_revision_keeps_seven_signs_of_its_digest() {
        let (sha1, sha256) = ("abcdef0123".repeat(4), "0123456789abcdef".repeat(4));
        for (text, expected) in [
            (format!("main@sha1:{sha1}"), Some("main@sha1:abcdef0")),
            (format!("feat/web/{sha1}"), Some("feat/web/abcdef0")),
            (format!("sha256:{sha256}"), Some("sha256:0123456")),
            (sha1, Some("abcdef0")),
            ("6.5.4+0123456789ab".to_owned(), Some("6.5.4+0123456789ab")),
            ("main@sha1:abc".to_owned(), Some("main@sha1:abc")),
            ("a\u{202e}b\n".to_owned(), Some("ab")),
            (" ".to_owned(), None),
        ] {
            assert_eq!(short(&text).as_deref(), expected, "{text}");
        }
    }
}
