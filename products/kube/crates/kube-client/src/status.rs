use crate::model::{self, ContainerState, Ended, Kind, Pod, Spec, Workload, count};

const OUT_OF_MEMORY: &str = "OOMKilled";
const CRASH_LOOP: &str = "CrashLoopBackOff";
const IMAGE_REASONS: [&str; 3] = ["ImagePullBackOff", "ErrImagePull", "InvalidImageName"];
const ROLLED_OUT: &str = "NewReplicaSetAvailable";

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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trouble {
    ImagePull,
    CrashLoop,
    OutOfMemory,
    NoRoom,
    Probe,
}

impl Trouble {
    pub fn key(self) -> &'static str {
        match self {
            Self::ImagePull => "image_pull",
            Self::CrashLoop => "crash_loop",
            Self::OutOfMemory => "out_of_memory",
            Self::NoRoom => "no_room",
            Self::Probe => "probe",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Facts {
    pub wanted: i32,
    pub ready: i32,
    status: Status,
}

pub fn of(workload: &Workload) -> Status {
    workload.facts.status
}

pub fn trouble(pod: &Pod) -> Option<Trouble> {
    if pod.no_room {
        return Some(Trouble::NoRoom);
    }
    let short_of_memory = |ended: &Ended| ended.reason == OUT_OF_MEMORY;
    let mut found = None;
    for container in pod.containers.iter().filter(|container| !container.ready) {
        let trouble = match &container.state {
            ContainerState::Ended(ended) if short_of_memory(ended) => Trouble::OutOfMemory,
            ContainerState::Waiting { reason } if IMAGE_REASONS.contains(&reason.as_str()) => {
                Trouble::ImagePull
            }
            ContainerState::Waiting { reason } if reason == CRASH_LOOP => {
                if container.last_end.as_ref().is_some_and(short_of_memory) {
                    Trouble::OutOfMemory
                } else {
                    Trouble::CrashLoop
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
    found.filter(|_| !pod.closing)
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
        let by_hand = spec.update_strategy.as_ref().is_some_and(|strategy| {
            strategy.r#type.as_deref() == Some("OnDelete")
                || strategy
                    .rolling_update
                    .as_ref()
                    .and_then(|rolling| rolling.partition)
                    .is_some_and(|partition| partition > 0)
        });
        let state = if !seen {
            Status::Progress
        } else if wanted == 0 && present == 0 {
            Status::Stopped
        } else if stuck(status) {
            Status::Failed
        } else if (updated < wanted && !by_hand)
            || present > wanted
            || (kind == Kind::Deployment && ready < wanted && !rolled_out(status))
        {
            Status::Progress
        } else if ready < wanted {
            Status::Failed
        } else {
            Status::Ready
        };
        Self {
            wanted,
            ready,
            status: state,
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
        }
    }
}

fn stuck(status: &model::Status) -> bool {
    status.conditions.iter().flatten().any(|condition| {
        (condition.r#type == "Progressing" && condition.status == "False")
            || (condition.r#type == "ReplicaFailure" && condition.status == "True")
    })
}

fn rolled_out(status: &model::Status) -> bool {
    status.conditions.iter().flatten().any(|condition| {
        condition.r#type == "Progressing" && condition.reason.as_deref() == Some(ROLLED_OUT)
    })
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;
    use crate::model::{RawPod, RawWorkload};

    fn workload(kind: Kind, spec: Value, status: Value) -> (Status, i32, i32) {
        let raw: RawWorkload = serde_json::from_value(json!({
            "metadata": { "name": "checkout", "namespace": "shop", "generation": 3 },
            "spec": spec,
            "status": status,
        }))
        .unwrap();
        let workload = raw.read(kind);
        (of(&workload), workload.ready, workload.wanted)
    }

    #[test]
    fn a_workload_is_ready_rolling_failed_or_stopped() {
        let rolled = json!([{ "type": "Progressing", "status": "True", "reason": "NewReplicaSetAvailable" }]);
        let rolling =
            json!([{ "type": "Progressing", "status": "True", "reason": "ReplicaSetUpdated" }]);
        let late = json!([{ "type": "Progressing", "status": "False", "reason": "ProgressDeadlineExceeded" }]);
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
                (Status::Failed, 2, 3),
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
                json!({ "replicas": 2, "updateStrategy": { "type": "RollingUpdate", "rollingUpdate": { "partition": 1 } } }),
                json!({ "observedGeneration": 3, "replicas": 2, "readyReplicas": 2, "updatedReplicas": 1 }),
                (Status::Ready, 2, 2),
            ),
            (
                Kind::StatefulSet,
                json!({ "replicas": 2 }),
                json!({ "observedGeneration": 3, "replicas": 2, "readyReplicas": 1, "updatedReplicas": 2 }),
                (Status::Failed, 1, 2),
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
            assert_eq!(
                workload(kind, spec.clone(), status.clone()),
                expected,
                "{kind:?} {spec} {status}"
            );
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
            (false, false, memory.clone(), &none, Some("out_of_memory")),
            (false, true, running.clone(), &none, Some("probe")),
            (false, false, running.clone(), &none, None),
            (false, false, waiting("ContainerCreating"), &none, None),
            (true, true, running.clone(), &memory, None),
        ] {
            let raw: RawPod = serde_json::from_value(json!({
                "metadata": { "name": "checkout-1" },
                "status": { "containerStatuses": [{
                    "name": "checkout", "ready": ready, "started": started, "state": state, "lastState": last,
                }] },
            }))
            .unwrap();
            assert_eq!(
                trouble(&raw.into()).map(Trouble::key),
                expected,
                "{state} {last}"
            );
        }
        let raw: RawPod = serde_json::from_value(json!({
            "metadata": { "name": "checkout-1" },
            "status": { "conditions": [{ "type": "PodScheduled", "status": "False", "reason": "Unschedulable" }] },
        }))
        .unwrap();
        assert_eq!(trouble(&raw.into()), Some(Trouble::NoRoom));
    }
}
