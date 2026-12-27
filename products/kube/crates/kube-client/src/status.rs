use chrono::{DateTime, TimeDelta, Utc};

use crate::model::{self, ContainerState, Ended, Kind, Pod, Spec, Workload, count};

const OUT_OF_MEMORY: &str = "OOMKilled";
const CRASH_LOOP: &str = "CrashLoopBackOff";
const IMAGE_REASONS: [&str; 3] = ["ImagePullBackOff", "ErrImagePull", "InvalidImageName"];
const CONFIG_REASONS: [&str; 2] = ["CreateContainerConfigError", "CreateContainerError"];
const HOPELESS: [&str; 6] = [
    CRASH_LOOP,
    "ImagePullBackOff",
    "ErrImagePull",
    "InvalidImageName",
    CONFIG_REASONS[0],
    CONFIG_REASONS[1],
];
const INIT: &str = "Init:";
const ROLLED_OUT: &str = "NewReplicaSetAvailable";
const PATIENCE: TimeDelta = TimeDelta::minutes(5);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Ready,
    Progress,
    Failed,
    Stopped,
}

impl Status {
    pub fn key(self) -> &'static str {
        match self {
            Self::Ready => "ready",
            Self::Progress => "progress",
            Self::Failed => "failed",
            Self::Stopped => "stopped",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Trouble {
    ImagePull,
    ContainerConfig { container: String, text: String },
    CrashLoop,
    OutOfMemory,
    NoRoom,
    Probe,
}

impl Trouble {
    pub fn key(&self) -> &'static str {
        match self {
            Self::ImagePull => "image_pull",
            Self::ContainerConfig { .. } => "container_config",
            Self::CrashLoop => "crash_loop",
            Self::OutOfMemory => "out_of_memory",
            Self::NoRoom => "no_room",
            Self::Probe => "probe",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PodStatus {
    Running,
    NotReady,
    Starting,
    Finished,
    Stopping,
    Crashing,
    OutOfMemory,
    Image,
    Failed,
    Unknown,
}

impl PodStatus {
    pub const ALL: [Self; 10] = [
        Self::Running,
        Self::NotReady,
        Self::Starting,
        Self::Finished,
        Self::Stopping,
        Self::Crashing,
        Self::OutOfMemory,
        Self::Image,
        Self::Failed,
        Self::Unknown,
    ];

    pub fn key(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::NotReady => "not_ready",
            Self::Starting => "starting",
            Self::Finished => "finished",
            Self::Stopping => "stopping",
            Self::Crashing => "crashing",
            Self::OutOfMemory => "out_of_memory",
            Self::Image => "image",
            Self::Failed => "failed",
            Self::Unknown => "unknown",
        }
    }

    pub fn is_unready(self) -> bool {
        !matches!(self, Self::Running | Self::Finished | Self::Stopping)
    }

    pub fn of(reason: &str, ready: Option<&str>) -> Self {
        let cause = match reason.strip_prefix(INIT) {
            Some(cause) if parts(cause).is_some() => return Self::Starting,
            Some(cause) => cause,
            None => reason,
        };
        match cause {
            "Running" if ready.and_then(parts).is_some_and(|(up, all)| up < all) => Self::NotReady,
            "Running" => Self::Running,
            "NotReady" => Self::NotReady,
            "Pending" | "ContainerCreating" | "PodInitializing" | "SchedulingGated" => {
                Self::Starting
            }
            "Succeeded" | "Completed" => Self::Finished,
            "Terminating" => Self::Stopping,
            "" | "Unknown" | "NodeLost" => Self::Unknown,
            CRASH_LOOP => Self::Crashing,
            OUT_OF_MEMORY => Self::OutOfMemory,
            cause if IMAGE_REASONS.contains(&cause) => Self::Image,
            _ => Self::Failed,
        }
    }
}

fn parts(text: &str) -> Option<(u32, u32)> {
    let (up, all) = text.split_once('/')?;
    Some((up.parse().ok()?, all.parse().ok()?))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Facts {
    pub wanted: i32,
    pub ready: i32,
    status: Status,
    judged_by_pods: bool,
}

pub fn of(workload: &Workload, pods: &[Pod], now: DateTime<Utc>) -> Status {
    let Facts {
        status,
        judged_by_pods,
        ..
    } = workload.facts;
    let broken = || pods.iter().any(|pod| is_hopeless(pod, now));
    if status == Status::Progress && judged_by_pods && broken() {
        Status::Failed
    } else {
        status
    }
}

fn is_hopeless(pod: &Pod, now: DateTime<Utc>) -> bool {
    let stuck = |state: &ContainerState| match state {
        ContainerState::Waiting { reason, .. } => HOPELESS.contains(&reason.as_str()),
        ContainerState::Running { .. } | ContainerState::Ended(_) => false,
    };
    pod.current
        && !pod.closing
        && (is_overdue(pod.no_room_since, now)
            || pod
                .containers
                .iter()
                .any(|container| stuck(&container.state)))
}

fn is_overdue(since: Option<DateTime<Utc>>, now: DateTime<Utc>) -> bool {
    since.is_some_and(|since| now - since > PATIENCE)
}

pub fn trouble(pod: &Pod, now: DateTime<Utc>) -> Option<Trouble> {
    if pod.no_room_since.is_some() {
        return Some(Trouble::NoRoom);
    }
    let short_of_memory = |ended: &Ended| ended.reason == OUT_OF_MEMORY;
    let mut found = None;
    for container in pod.containers.iter().filter(|container| !container.ready) {
        let trouble = match &container.state {
            ContainerState::Ended(ended) if short_of_memory(ended) => Trouble::OutOfMemory,
            ContainerState::Waiting { reason, .. } if IMAGE_REASONS.contains(&reason.as_str()) => {
                Trouble::ImagePull
            }
            ContainerState::Waiting { reason, .. } if reason == CRASH_LOOP => {
                if container.last_end.as_ref().is_some_and(short_of_memory) {
                    Trouble::OutOfMemory
                } else {
                    Trouble::CrashLoop
                }
            }
            ContainerState::Waiting { reason, text }
                if CONFIG_REASONS.contains(&reason.as_str()) =>
            {
                Trouble::ContainerConfig {
                    container: container.name.clone(),
                    text: text.clone(),
                }
            }
            ContainerState::Running { .. } if container.started && !container.init => {
                Trouble::Probe
            }
            _ => continue,
        };
        if trouble != Trouble::Probe {
            return Some(trouble);
        }
        found = Some(trouble);
    }
    found.filter(|_| !pod.closing && is_overdue(pod.unready_since, now))
}

impl Facts {
    pub(crate) fn of(
        kind: Kind,
        generation: Option<i64>,
        spec: &Spec,
        status: &model::Status,
    ) -> Self {
        match kind {
            Kind::Deployment | Kind::StatefulSet | Kind::DaemonSet => {
                Self::running(kind, generation, spec, status)
            }
            Kind::Job => Self::job(spec, status),
            Kind::CronJob => Self::cron_job(spec, status),
        }
    }

    fn running(kind: Kind, generation: Option<i64>, spec: &Spec, status: &model::Status) -> Self {
        let daemon = kind == Kind::DaemonSet;
        let (wanted, ready, updated) = if daemon {
            (
                count(status.desired_number_scheduled),
                count(status.number_ready),
                count(status.updated_number_scheduled),
            )
        } else {
            (
                count(spec.replicas.or(Some(1))),
                count(status.ready_replicas),
                count(status.updated_replicas),
            )
        };
        let present = if daemon {
            ready
        } else {
            count(status.replicas)
        };
        let seen = status.observed_generation >= generation && status.observed_generation.is_some();
        let strategy = spec.update_strategy.as_ref();
        let by_hand =
            strategy.is_some_and(|strategy| strategy.r#type.as_deref() == Some("OnDelete"));
        let held_back = strategy
            .and_then(|strategy| strategy.rolling_update.as_ref())
            .map_or(0, |rolling| count(rolling.partition));
        let rolling = match kind {
            _ if by_hand => false,
            Kind::StatefulSet if held_back == 0 => {
                status.current_revision != status.update_revision
            }
            Kind::Deployment if is_unfinished(status) => true,
            _ => updated < wanted.saturating_sub(held_back),
        };
        let state = if !seen {
            Status::Progress
        } else if wanted == 0 && present == 0 {
            Status::Stopped
        } else if kind == Kind::Deployment && has_given_up(status) {
            Status::Failed
        } else if rolling || present > wanted || ready < wanted {
            Status::Progress
        } else {
            Status::Ready
        };
        Self {
            wanted,
            ready,
            status: state,
            judged_by_pods: seen,
        }
    }

    fn job(spec: &Spec, status: &model::Status) -> Self {
        let conditions = status.conditions.as_deref();
        let wanted = count(spec.completions.or(Some(1)));
        let state = if model::holds(conditions, "Complete") {
            Status::Ready
        } else if model::holds(conditions, "Failed") {
            Status::Failed
        } else if spec.suspend == Some(true) {
            Status::Stopped
        } else {
            Status::Progress
        };
        Self {
            wanted,
            ready: count(status.succeeded).min(wanted),
            status: state,
            judged_by_pods: false,
        }
    }

    fn cron_job(spec: &Spec, status: &model::Status) -> Self {
        let active = match &status.active {
            Some(model::Active::Jobs(jobs)) => i32::try_from(jobs.len()).unwrap_or(i32::MAX),
            Some(model::Active::Count(jobs)) => count(Some(*jobs)),
            None => 0,
        };
        let last_run_failed = active == 0
            && status.last_schedule_time.is_some()
            && status.last_successful_time < status.last_schedule_time;
        let state = if spec.suspend == Some(true) {
            Status::Stopped
        } else if last_run_failed {
            Status::Failed
        } else {
            Status::Ready
        };
        Self {
            wanted: active,
            ready: active,
            status: state,
            judged_by_pods: false,
        }
    }
}

fn has_given_up(status: &model::Status) -> bool {
    progressing(status).is_some_and(|condition| condition.status == "False")
}

fn is_unfinished(status: &model::Status) -> bool {
    progressing(status).is_some_and(|condition| {
        condition.status == "True" && condition.reason.as_deref() != Some(ROLLED_OUT)
    })
}

fn progressing(status: &model::Status) -> Option<&model::Condition> {
    let mut conditions = status.conditions.iter().flatten();
    conditions.find(|condition| condition.r#type == "Progressing")
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;
    use crate::error::clip;
    use crate::model::{RawPod, RawWorkload};

    const NOW: &str = "2026-12-25T17:00:00Z";

    fn now() -> DateTime<Utc> {
        NOW.parse().unwrap()
    }

    fn read(kind: Kind, spec: &Value, status: &Value) -> Workload {
        let raw: RawWorkload = serde_json::from_value(json!({
            "metadata": { "name": "checkout", "namespace": "shop", "generation": 3 },
            "spec": spec,
            "status": status,
        }))
        .unwrap();
        raw.read(kind)
    }

    fn pod(status: &Value) -> RawPod {
        let metadata = json!({ "name": "checkout-1" });
        serde_json::from_value(json!({ "metadata": metadata, "status": status })).unwrap()
    }

    fn unplaced(since: &str) -> Value {
        json!({ "conditions": [{
            "type": "PodScheduled", "status": "False", "reason": "Unschedulable", "lastTransitionTime": since,
        }] })
    }

    #[test]
    fn a_workload_is_ready_rolling_failed_or_stopped() {
        let rolled = json!([{ "type": "Progressing", "status": "True", "reason": "NewReplicaSetAvailable" }]);
        let rolling =
            json!([{ "type": "Progressing", "status": "True", "reason": "ReplicaSetUpdated" }]);
        let late = json!([{ "type": "Progressing", "status": "False", "reason": "ProgressDeadlineExceeded" }]);
        let held = |partition: i32| json!({ "replicas": 2, "updateStrategy": { "rollingUpdate": { "partition": partition } } });
        let revisions = |ready: i32, updated: i32| {
            json!({
                "observedGeneration": 3, "replicas": 2, "readyReplicas": ready, "updatedReplicas": updated,
                "currentRevision": "checkout-1", "updateRevision": "checkout-2",
            })
        };
        for (kind, spec, status, expected) in [
            (
                Kind::Deployment,
                json!({ "replicas": 3 }),
                json!({ "observedGeneration": 3, "replicas": 3, "readyReplicas": 3, "updatedReplicas": 3, "conditions": rolled }),
                (Status::Ready, 3, 3),
            ),
            (
                Kind::Deployment,
                json!({ "replicas": 3 }),
                json!({ "observedGeneration": 3, "replicas": 3, "readyReplicas": 2, "updatedReplicas": 3, "conditions": rolled }),
                (Status::Progress, 2, 3),
            ),
            (
                Kind::Deployment,
                json!({ "replicas": 3 }),
                json!({ "observedGeneration": 3, "replicas": 3, "readyReplicas": 3, "updatedReplicas": 3, "conditions": rolling }),
                (Status::Progress, 3, 3),
            ),
            (
                Kind::Deployment,
                json!({ "replicas": 3 }),
                json!({ "observedGeneration": 3, "replicas": 3, "readyReplicas": 3, "updatedReplicas": 3 }),
                (Status::Ready, 3, 3),
            ),
            (
                Kind::Deployment,
                json!({ "replicas": 3 }),
                json!({ "observedGeneration": 3, "replicas": 3, "readyReplicas": 2, "updatedReplicas": 3, "conditions": rolling }),
                (Status::Progress, 2, 3),
            ),
            (
                Kind::Deployment,
                json!({ "replicas": 3 }),
                json!({ "observedGeneration": 3, "replicas": 4, "readyReplicas": 3, "updatedReplicas": 3, "conditions": rolling }),
                (Status::Progress, 3, 3),
            ),
            (
                Kind::Deployment,
                json!({ "replicas": 3 }),
                json!({ "observedGeneration": 3, "replicas": 4, "readyReplicas": 3, "updatedReplicas": 1, "conditions": late }),
                (Status::Failed, 3, 3),
            ),
            (
                Kind::Deployment,
                json!({ "replicas": 3 }),
                json!({ "observedGeneration": 2, "replicas": 3, "readyReplicas": 3, "updatedReplicas": 3, "conditions": rolled }),
                (Status::Progress, 3, 3),
            ),
            (
                Kind::Deployment,
                json!({ "replicas": 0 }),
                json!({ "observedGeneration": 3 }),
                (Status::Stopped, 0, 0),
            ),
            (
                Kind::Deployment,
                json!({}),
                json!(null),
                (Status::Progress, 0, 1),
            ),
            (
                Kind::StatefulSet,
                held(1),
                revisions(2, 1),
                (Status::Ready, 2, 2),
            ),
            (
                Kind::StatefulSet,
                held(1),
                revisions(2, 0),
                (Status::Progress, 2, 2),
            ),
            (
                Kind::StatefulSet,
                held(0),
                revisions(2, 2),
                (Status::Progress, 2, 2),
            ),
            (
                Kind::StatefulSet,
                json!({ "replicas": 2, "updateStrategy": { "type": "OnDelete" } }),
                revisions(2, 0),
                (Status::Ready, 2, 2),
            ),
            (
                Kind::StatefulSet,
                json!({ "replicas": 2 }),
                json!({ "observedGeneration": 3, "replicas": 2, "readyReplicas": 1, "updatedReplicas": 2 }),
                (Status::Progress, 1, 2),
            ),
            (
                Kind::DaemonSet,
                json!({}),
                json!({ "observedGeneration": 3, "desiredNumberScheduled": 4, "numberReady": 4, "updatedNumberScheduled": 2 }),
                (Status::Progress, 4, 4),
            ),
            (
                Kind::DaemonSet,
                json!({}),
                json!({ "observedGeneration": 3, "desiredNumberScheduled": 0, "numberReady": 0 }),
                (Status::Stopped, 0, 0),
            ),
            (
                Kind::Job,
                json!({ "completions": 2 }),
                json!({ "succeeded": 1, "active": 1 }),
                (Status::Progress, 1, 2),
            ),
            (
                Kind::Job,
                json!({}),
                json!({ "failed": 7, "conditions": [{ "type": "Failed", "status": "True" }] }),
                (Status::Failed, 0, 1),
            ),
            (
                Kind::Job,
                json!({}),
                json!({ "succeeded": 1, "conditions": [{ "type": "Complete", "status": "True" }] }),
                (Status::Ready, 1, 1),
            ),
            (
                Kind::CronJob,
                json!({ "suspend": true }),
                json!({}),
                (Status::Stopped, 0, 0),
            ),
            (
                Kind::CronJob,
                json!({}),
                json!({ "active": [{ "name": "backup-1" }], "lastScheduleTime": "2026-12-25T03:00:00Z" }),
                (Status::Ready, 1, 1),
            ),
            (
                Kind::CronJob,
                json!({}),
                json!({ "lastScheduleTime": "2026-12-25T03:00:00Z", "lastSuccessfulTime": "2026-12-24T03:01:00Z" }),
                (Status::Failed, 0, 0),
            ),
        ] {
            let found = read(kind, &spec, &status);
            let shown = (of(&found, &[], now()), found.ready, found.wanted);
            assert_eq!(shown, expected, "{kind:?} {spec} {status}");
        }
    }

    #[test]
    fn a_rollout_fails_only_on_the_evidence_of_a_pod_of_the_newest_version() {
        let rolling = |generation: i32| {
            json!({
                "observedGeneration": generation, "replicas": 3, "readyReplicas": 2, "updatedReplicas": 1,
                "currentRevision": "checkout-1", "updateRevision": "checkout-2",
            })
        };
        let waiting = |reason: &str| {
            let state = json!({ "waiting": { "reason": reason } });
            pod(&json!({ "containerStatuses": [{ "name": "checkout", "state": state }] }))
        };
        let status = |kind: Kind, generation: i32, pod: Pod| {
            let found = read(kind, &json!({ "replicas": 3 }), &rolling(generation));
            of(&found, &[pod], now())
        };
        for reason in HOPELESS {
            let broken = waiting(reason).read(true, clip);
            assert_eq!(status(Kind::StatefulSet, 3, broken), Status::Failed);
        }
        let mut closing = waiting(CRASH_LOOP).read(true, clip);
        closing.closing = true;
        for (pod, expected) in [
            (waiting(CRASH_LOOP).read(false, clip), Status::Progress),
            (closing, Status::Progress),
            (
                waiting("ContainerCreating").read(true, clip),
                Status::Progress,
            ),
            (
                pod(&unplaced("2026-12-25T16:56:00Z")).read(true, clip),
                Status::Progress,
            ),
            (
                pod(&unplaced("2026-12-25T16:54:00Z")).read(true, clip),
                Status::Failed,
            ),
        ] {
            assert_eq!(
                status(Kind::Deployment, 3, pod.clone()),
                expected,
                "{pod:?}"
            );
        }
        let broken = || waiting(CRASH_LOOP).read(true, clip);
        assert_eq!(status(Kind::Deployment, 2, broken()), Status::Progress);
        assert_eq!(status(Kind::Job, 3, broken()), Status::Progress);
    }

    #[test]
    fn the_word_the_cluster_prints_for_a_pod_is_one_of_ours() {
        for (reason, ready, expected) in [
            ("Running", Some("2/2"), PodStatus::Running),
            ("Running", Some("1/2"), PodStatus::NotReady),
            ("Running", None, PodStatus::Running),
            ("NotReady", Some("0/1"), PodStatus::NotReady),
            ("Pending", Some("0/1"), PodStatus::Starting),
            ("ContainerCreating", Some("0/1"), PodStatus::Starting),
            ("Init:0/2", Some("0/1"), PodStatus::Starting),
            ("Init:CrashLoopBackOff", Some("0/1"), PodStatus::Crashing),
            ("Init:ExitCode:1", Some("0/1"), PodStatus::Failed),
            ("Completed", Some("0/1"), PodStatus::Finished),
            ("Terminating", Some("1/1"), PodStatus::Stopping),
            (CRASH_LOOP, Some("0/1"), PodStatus::Crashing),
            (OUT_OF_MEMORY, Some("0/1"), PodStatus::OutOfMemory),
            (IMAGE_REASONS[0], Some("0/1"), PodStatus::Image),
            (IMAGE_REASONS[1], Some("0/1"), PodStatus::Image),
            (IMAGE_REASONS[2], Some("0/1"), PodStatus::Image),
            (CONFIG_REASONS[0], Some("0/1"), PodStatus::Failed),
            ("Evicted", Some("0/1"), PodStatus::Failed),
            ("Unknown", Some("1/1"), PodStatus::Unknown),
            ("", None, PodStatus::Unknown),
        ] {
            assert_eq!(PodStatus::of(reason, ready), expected, "{reason} {ready:?}");
        }
    }

    #[test]
    fn a_container_that_runs_beside_the_others_is_judged_and_placed_as_a_usual_one() {
        let status = json!({
            "conditions": [{
                "type": "Ready", "status": "False", "lastTransitionTime": "2026-12-25T16:54:00Z",
            }],
            "initContainerStatuses": [
                { "name": "migrate", "ready": true, "state": { "terminated": { "exitCode": 0 } } },
                { "name": "proxy", "ready": false, "started": true, "state": { "running": {} } },
            ],
            "containerStatuses": [
                { "name": "app", "ready": true, "started": true, "state": { "running": {} } },
            ],
        });
        for (policy, order, expected) in [
            (
                json!("Always"),
                [("migrate", true), ("app", false), ("proxy", false)],
                Some(Trouble::Probe),
            ),
            (
                json!(null),
                [("migrate", true), ("proxy", true), ("app", false)],
                None,
            ),
        ] {
            let own = json!([{ "name": "migrate" }, { "name": "proxy", "restartPolicy": policy }]);
            let raw: RawPod = serde_json::from_value(json!({
                "metadata": { "name": "checkout-1" },
                "spec": { "initContainers": own },
                "status": status,
            }))
            .unwrap();
            let pod = raw.read(true, clip);
            let placed: Vec<_> = pod
                .containers
                .iter()
                .map(|container| (container.name.as_str(), container.init))
                .collect();
            assert_eq!(placed, order, "{policy}");
            assert_eq!(trouble(&pod, now()), expected, "{policy}");
        }
    }

    #[test]
    fn a_broken_pod_names_its_trouble_and_a_starting_one_does_not() {
        let waiting = |reason: &str| json!({ "waiting": { "reason": reason } });
        let memory =
            json!({ "terminated": { "reason": "OOMKilled", "exitCode": 137, "finishedAt": null } });
        let failed = json!({ "terminated": { "reason": "Error", "exitCode": 1 } });
        let running = json!({ "running": { "startedAt": "2026-12-25T03:00:00Z" } });
        let none = json!({});
        for (ready, started, state, last, expected) in [
            (
                false,
                false,
                waiting("ImagePullBackOff"),
                &none,
                Some("image_pull"),
            ),
            (
                false,
                false,
                waiting("ErrImagePull"),
                &none,
                Some("image_pull"),
            ),
            (
                false,
                false,
                waiting("CrashLoopBackOff"),
                &failed,
                Some("crash_loop"),
            ),
            (
                false,
                false,
                waiting("CrashLoopBackOff"),
                &memory,
                Some("out_of_memory"),
            ),
            (
                false,
                false,
                waiting("CreateContainerConfigError"),
                &none,
                Some("container_config"),
            ),
            (
                false,
                false,
                waiting("CreateContainerError"),
                &none,
                Some("container_config"),
            ),
            (false, false, memory.clone(), &none, Some("out_of_memory")),
            (false, true, running.clone(), &none, Some("probe")),
            (false, false, running.clone(), &none, None),
            (false, false, waiting("ContainerCreating"), &none, None),
            (true, true, running.clone(), &memory, None),
        ] {
            let since = |since: &str| {
                pod(&json!({
                    "conditions": [{ "type": "Ready", "status": "False", "lastTransitionTime": since }],
                    "containerStatuses": [{
                        "name": "checkout", "ready": ready, "started": started, "state": state, "lastState": last,
                    }],
                }))
                .read(true, clip)
            };
            let late = since("2026-12-25T16:54:00Z");
            assert_eq!(
                trouble(&late, now()).as_ref().map(Trouble::key),
                expected,
                "{state} {last}"
            );
            let early = since("2026-12-25T16:56:00Z");
            assert_eq!(
                trouble(&early, now()).as_ref().map(Trouble::key),
                expected.filter(|key| *key != "probe"),
                "{state} {last}"
            );
        }
        let unplaced = pod(&unplaced("2026-12-25T16:59:00Z")).read(true, clip);
        assert_eq!(trouble(&unplaced, now()), Some(Trouble::NoRoom));
    }
}
