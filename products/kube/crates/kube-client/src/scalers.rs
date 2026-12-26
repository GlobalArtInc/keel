use chrono::{DateTime, Utc};
use serde::Deserialize;

use crate::address::{Namespace, ObjectKind, ObjectName, Path, Scope};
use crate::client::Client;
use crate::error::Error;
use crate::pages::{Objects, Placed};
use crate::source::without_logins;
use crate::table::{Head, RawHead};

const KEDA: &str = "keda.sh";
const SCALED_OBJECT: &str = "ScaledObject";
const DEPLOYMENT: &str = "Deployment";
const JOB: &str = "Job";
const MOST_BY_DEFAULT: i64 = 100;
const WORD_CAP: usize = 64;
const NAME_CAP: usize = 253;
const TEXT_CAP: usize = 512;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Scalers {
    pub scalers: Vec<Scaler>,
    pub cut: bool,
    pub closed: Vec<Namespace>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Scaler {
    pub uid: String,
    pub name: String,
    pub object: Option<ObjectName>,
    pub namespace: Option<Namespace>,
    pub created_at: Option<DateTime<Utc>>,
    pub made_by: Option<ObjectName>,
    pub target: String,
    pub state: Option<ScalerState>,
    pub text: Option<String>,
    pub current: Option<i64>,
    pub max: Option<i64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ScalerState {
    Broken,
    Limited,
    Paused,
}

impl ScalerState {
    pub const ALL: [Self; 3] = [Self::Broken, Self::Limited, Self::Paused];

    pub fn key(self) -> &'static str {
        match self {
            Self::Broken => "broken",
            Self::Limited => "limited",
            Self::Paused => "paused",
        }
    }
}

#[derive(Deserialize)]
pub(crate) struct RawCondition {
    r#type: Option<String>,
    status: Option<String>,
    pub reason: Option<String>,
    pub message: Option<String>,
}

#[derive(Deserialize)]
struct RawScaler {
    metadata: Option<RawMeta>,
    spec: Option<RawSpec>,
    status: Option<RawStatus>,
}

#[derive(Default, Deserialize)]
struct RawMeta {
    #[serde(flatten)]
    head: RawHead,
    annotations: Option<RawMarks>,
}

#[derive(Deserialize)]
struct RawMarks {
    #[serde(rename = "autoscaling.keda.sh/paused")]
    paused: Option<String>,
    #[serde(rename = "autoscaling.keda.sh/paused-replicas")]
    paused_replicas: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawSpec {
    scale_target_ref: Option<RawTarget>,
    max_replicas: Option<i64>,
    max_replica_count: Option<i64>,
}

#[derive(Deserialize)]
struct RawTarget {
    kind: Option<String>,
    name: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawStatus {
    current_replicas: Option<i64>,
    conditions: Option<Vec<RawCondition>>,
}

type Judged<'c> = Option<(ScalerState, Option<&'c RawCondition>)>;

impl Placed for RawScaler {
    fn home(&self) -> Option<&str> {
        self.metadata.as_ref()?.head.home()
    }
}

impl Client {
    pub async fn scalers(
        &self,
        kind: &ObjectKind,
        scope: &Scope,
        most: usize,
    ) -> Result<Scalers, Error> {
        let read: fn(RawScaler) -> Scaler = match kind.kind() {
            "HorizontalPodAutoscaler" => RawScaler::horizontal,
            SCALED_OBJECT => RawScaler::scaled_object,
            "ScaledJob" => RawScaler::scaled_job,
            _ => return Err(Error::invalid("kind", "the object scales nothing")),
        };
        let found = self
            .wire
            .capped(
                scope,
                |namespace| Path::of(kind, namespace),
                &mut Objects(read),
                most,
            )
            .await?;
        Ok(Scalers {
            scalers: found.items,
            cut: found.cut,
            closed: found.closed,
        })
    }
}

impl RawCondition {
    pub(crate) fn holds(&self) -> bool {
        self.status.as_deref() == Some("True")
    }

    fn fails(&self) -> bool {
        self.status.as_deref() == Some("False")
    }

    fn is_for(&self, reason: &str) -> bool {
        self.reason.as_deref() == Some(reason)
    }
}

pub(crate) fn found<'c>(conditions: &'c [RawCondition], kind: &str) -> Option<&'c RawCondition> {
    conditions
        .iter()
        .find(|condition| condition.r#type.as_deref() == Some(kind))
}

impl RawMarks {
    fn is_paused(&self) -> bool {
        let is_off = |mark: &str| matches!(mark, "0" | "f" | "F" | "false" | "FALSE" | "False");
        self.paused_replicas.is_some() || self.paused.as_deref().is_some_and(|mark| !is_off(mark))
    }
}

impl RawScaler {
    fn horizontal(self) -> Scaler {
        let spec = self.spec.unwrap_or_default();
        let status = self.status.unwrap_or_default();
        let (current, max) = (status.current_replicas, spec.max_replicas);
        let conditions = status.conditions.unwrap_or_default();
        let stuck = found(&conditions, "AbleToScale").filter(|told| told.fails());
        let idle = found(&conditions, "ScalingActive").filter(|told| told.fails());
        let limit = found(&conditions, "ScalingLimited")
            .filter(|told| told.holds() && told.is_for("TooManyReplicas"));
        let is_full = current
            .zip(max)
            .is_some_and(|(current, max)| current >= max);
        let judged = match (stuck, idle, limit) {
            (Some(told), _, _) => Some((ScalerState::Broken, Some(told))),
            (None, Some(told), _) if told.is_for("ScalingDisabled") => {
                Some((ScalerState::Paused, Some(told)))
            }
            (None, Some(told), _) => Some((ScalerState::Broken, Some(told))),
            (None, None, Some(told)) if is_full => Some((ScalerState::Limited, Some(told))),
            (None, None, _) => None,
        };
        let target = spec.scale_target_ref.as_ref();
        scaler(self.metadata, target, "", judged, current, max)
    }

    fn scaled_object(self) -> Scaler {
        self.scaled(DEPLOYMENT)
    }

    fn scaled_job(self) -> Scaler {
        self.scaled(JOB)
    }

    fn scaled(self, target_kind: &str) -> Scaler {
        let spec = self.spec.unwrap_or_default();
        let status = self.status.unwrap_or_default();
        let conditions = status.conditions.unwrap_or_default();
        let marks = self
            .metadata
            .as_ref()
            .and_then(|metadata| metadata.annotations.as_ref());
        let judged = if marks.is_some_and(RawMarks::is_paused) {
            let told = found(&conditions, "Paused").filter(|told| told.holds());
            Some((ScalerState::Paused, told))
        } else {
            found(&conditions, "Ready")
                .filter(|told| told.fails())
                .map(|told| (ScalerState::Broken, Some(told)))
        };
        let max = spec.max_replica_count.or(Some(MOST_BY_DEFAULT));
        let target = spec.scale_target_ref.as_ref();
        scaler(self.metadata, target, target_kind, judged, None, max)
    }
}

fn scaler(
    metadata: Option<RawMeta>,
    target: Option<&RawTarget>,
    target_kind: &str,
    judged: Judged<'_>,
    current: Option<i64>,
    max: Option<i64>,
) -> Scaler {
    let Head {
        uid,
        name,
        object,
        namespace,
        owner,
        created_at,
        mut room,
    } = metadata.unwrap_or_default().head.read(true);
    let kind = target
        .and_then(|target| target.kind.as_deref())
        .filter(|kind| !kind.is_empty())
        .unwrap_or(target_kind);
    let kind = room.text(kind, WORD_CAP);
    let named = target.and_then(|target| target.name.as_deref());
    let named = room.text(named.unwrap_or_default(), NAME_CAP);
    let (state, told) = judged.unzip();
    let text = told
        .flatten()
        .and_then(|told| told.message.as_deref())
        .map(|text| room.text(&without_logins(text), TEXT_CAP))
        .filter(|text| !text.is_empty());
    Scaler {
        uid,
        name,
        object,
        namespace,
        created_at,
        made_by: owner
            .filter(|owner| owner.group == KEDA && owner.kind == SCALED_OBJECT)
            .map(|owner| owner.name),
        target: format!("{kind} {named}").trim().to_owned(),
        state,
        text,
        current,
        max,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    fn raw(value: Value) -> RawScaler {
        serde_json::from_value(value).unwrap()
    }

    fn horizontal(current: i64, conditions: Value) -> Scaler {
        raw(json!({
            "metadata": {
                "name": "keda-hpa-web", "namespace": "shop", "uid": "u",
                "creationTimestamp": "2026-12-25T15:20:00Z",
                "annotations": { "kubectl.kubernetes.io/last-applied-configuration": "hunter2" },
                "ownerReferences": [{
                    "apiVersion": "keda.sh/v1alpha1", "kind": "ScaledObject", "name": "web",
                    "uid": "s", "controller": true,
                }],
            },
            "spec": { "scaleTargetRef": { "apiVersion": "apps/v1", "kind": "Deployment", "name": "web" },
                      "minReplicas": 1, "maxReplicas": 5 },
            "status": { "currentReplicas": current, "conditions": conditions },
        }))
        .horizontal()
    }

    #[test]
    fn an_autoscaler_is_limited_broken_or_paused_by_its_conditions() {
        let told = |kind: &str, status: &str, reason: &str| json!({ "type": kind, "status": status, "reason": reason, "message": "why\nso" });
        let limited = |reason: &str| told("ScalingLimited", "True", reason);
        let active = |status: &str, reason: &str| told("ScalingActive", status, reason);
        for (current, conditions, state) in [
            (5, json!([]), None),
            (
                5,
                json!([limited("TooManyReplicas")]),
                Some(ScalerState::Limited),
            ),
            (4, json!([limited("TooManyReplicas")]), None),
            (5, json!([limited("TooFewReplicas")]), None),
            (
                5,
                json!([told("ScalingLimited", "False", "DesiredWithinRange")]),
                None,
            ),
            (
                5,
                json!([
                    limited("TooManyReplicas"),
                    active("False", "FailedGetResourceMetric")
                ]),
                Some(ScalerState::Broken),
            ),
            (
                0,
                json!([active("False", "ScalingDisabled")]),
                Some(ScalerState::Paused),
            ),
            (
                0,
                json!([
                    active("False", "ScalingDisabled"),
                    told("AbleToScale", "False", "FailedGetScale")
                ]),
                Some(ScalerState::Broken),
            ),
            (
                3,
                json!([told("AbleToScale", "True", "ReadyForNewScale")]),
                None,
            ),
            (3, json!([active("Unknown", "")]), None),
            (3, json!([active("True", "ValidMetricFound")]), None),
        ] {
            let found = horizontal(current, conditions.clone());
            assert_eq!(found.state, state, "{conditions}");
            let text = state.map(|_| "why so".to_owned());
            assert_eq!(found.text, text, "{conditions}");
            assert_eq!((found.current, found.max), (Some(current), Some(5)));
        }
        let found = horizontal(1, Value::Null);
        assert_eq!(found.target, "Deployment web");
        assert_eq!(found.object, ObjectName::parse("keda-hpa-web").ok());
        assert_eq!(found.made_by, ObjectName::parse("web").ok());
        assert!(found.created_at.is_some());
    }

    #[test]
    fn a_scaled_object_is_paused_by_its_mark_and_broken_when_it_is_not_ready() {
        let paused = "autoscaling.keda.sh/paused";
        let ready = |status: &str| {
            json!([
                { "type": "Ready", "status": status, "message": "no such trigger" },
                { "type": "Paused", "status": "False", "message": "former words" },
            ])
        };
        for (marks, conditions, state, text) in [
            (json!({}), ready("True"), None, None),
            (json!({}), ready("Unknown"), None, None),
            (
                Value::Null,
                ready("False"),
                Some(ScalerState::Broken),
                Some("no such trigger"),
            ),
            (
                json!({ paused: "true" }),
                ready("False"),
                Some(ScalerState::Paused),
                None,
            ),
            (
                json!({ paused: "" }),
                json!([{ "type": "Paused", "status": "True", "message": "it is paused" }]),
                Some(ScalerState::Paused),
                Some("it is paused"),
            ),
            (json!({ paused: "false" }), ready("True"), None, None),
            (
                json!({ "autoscaling.keda.sh/paused-replicas": "0" }),
                ready("True"),
                Some(ScalerState::Paused),
                None,
            ),
        ] {
            let object = json!({
                "metadata": { "name": "web", "namespace": "shop", "uid": "u", "annotations": marks },
                "spec": { "scaleTargetRef": { "name": "web" } },
                "status": { "conditions": conditions },
            });
            let found = raw(object.clone()).scaled_object();
            assert_eq!(
                (found.state, found.text.as_deref()),
                (state, text),
                "{object}"
            );
            assert_eq!(found.target, "Deployment web");
            assert_eq!((found.current, found.max), (None, Some(100)));
        }
        let job = json!({ "metadata": { "name": "mail" }, "spec": { "jobTargetRef": {}, "maxReplicaCount": 7 } });
        let job = raw(job).scaled_job();
        assert_eq!((job.target.as_str(), job.max), ("Job", Some(7)));
    }
}
