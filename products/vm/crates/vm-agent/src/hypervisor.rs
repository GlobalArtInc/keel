use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use keel::prelude::*;

use crate::MachineId;
use crate::errors::{EXISTS, IO, NOT_FOUND, TIMEOUT, UNREACHABLE};
use crate::policy::NodePolicy;

const DETAIL_LIMIT: usize = 2 * 1024;

pub type Connect = Arc<dyn Fn(&NodePolicy) -> Box<dyn Hypervisor> + Send + Sync>;

pub trait Hypervisor: Send + Sync {
    fn version(&self) -> Result<HypervisorVersion, HypervisorError>;

    fn confinement(&self, limit: Duration) -> Result<Option<Confinement>, HypervisorError>;

    fn machine_type(&self, arch: &str, board: &str) -> Result<String, HypervisorError>;

    fn domains(&self) -> Result<Vec<Domain>, HypervisorError>;

    fn domain(&self, id: MachineId) -> Result<Domain, HypervisorError>;

    fn description(&self, id: MachineId, live: bool) -> Result<String, HypervisorError>;

    fn define(&self, xml: &str) -> Result<(), HypervisorError>;

    fn undefine(&self, id: MachineId) -> Result<(), HypervisorError>;

    fn forbid_autostart(&self, id: MachineId) -> Result<(), HypervisorError>;

    fn start(&self, id: MachineId) -> Result<(), HypervisorError>;

    fn shutdown(&self, id: MachineId) -> Result<(), HypervisorError>;

    fn destroy(&self, id: MachineId) -> Result<(), HypervisorError>;

    fn reset(&self, id: MachineId) -> Result<(), HypervisorError>;

    fn reboot(&self, id: MachineId) -> Result<(), HypervisorError>;

    fn resume(&self, id: MachineId) -> Result<(), HypervisorError>;

    fn resize_disk(&self, id: MachineId, target: &str, bytes: u64) -> Result<(), HypervisorError>;

    fn guest(
        &self,
        id: MachineId,
        command: &str,
        limit: Duration,
    ) -> Result<String, HypervisorError>;
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
pub struct HypervisorVersion {
    pub libvirt: String,
    pub qemu: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Confinement {
    AppArmor,
    SeLinux,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Domain {
    pub id: MachineId,
    pub name: String,
    pub state: DomainState,
    pub reason: DomainReason,
    pub autostart: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
pub enum DomainState {
    Running,
    Paused,
    ShuttingDown,
    Stopped,
    Crashed,
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
pub enum DomainReason {
    Guest,
    Host,
    Failed,
    NoSpace,
    DiskError,
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sent {
    No,
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum HypervisorError {
    #[error("the hypervisor knows no such machine")]
    Missing,
    #[error("the machine is in another state than this needs")]
    WrongState,
    #[error("the hypervisor did not answer in time, {0}")]
    Timeout(Sent),
    #[error("the hypervisor is not connected, {sent}: {detail}")]
    Disconnected { sent: Sent, detail: String },
    #[error("the hypervisor refused: {0}")]
    Refused(String),
}

impl Confinement {
    pub fn model(self) -> &'static str {
        match self {
            Confinement::AppArmor => "apparmor",
            Confinement::SeLinux => "selinux",
        }
    }
}

impl DomainState {
    pub fn of_libvirt(number: i32) -> Self {
        match number {
            1 | 2 => DomainState::Running,
            3 | 7 => DomainState::Paused,
            4 => DomainState::ShuttingDown,
            5 => DomainState::Stopped,
            6 => DomainState::Crashed,
            _ => DomainState::Unknown,
        }
    }

    pub fn active(self) -> bool {
        self != DomainState::Stopped
    }
}

impl fmt::Display for Sent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Sent::No => "the request was not sent",
            Sent::Unknown => "the request may have been carried out",
        })
    }
}

impl HypervisorError {
    pub fn outcome_unknown(&self) -> bool {
        matches!(
            self,
            HypervisorError::Timeout(Sent::Unknown)
                | HypervisorError::Disconnected {
                    sent: Sent::Unknown,
                    ..
                }
        )
    }

    pub fn key(&self) -> &'static str {
        match self {
            HypervisorError::Missing => NOT_FOUND,
            HypervisorError::WrongState => EXISTS,
            HypervisorError::Timeout(_) => TIMEOUT,
            HypervisorError::Disconnected { .. } => UNREACHABLE,
            HypervisorError::Refused(_) => IO,
        }
    }
}

impl From<HypervisorError> for AgentOpError {
    fn from(error: HypervisorError) -> Self {
        let mut detail = error.to_string();
        detail.truncate(detail.floor_char_boundary(DETAIL_LIMIT));
        AgentOpError::new(error.key(), detail)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_error_of_the_hypervisor_keeps_its_kind_and_whether_the_request_may_have_been_carried_out()
    {
        let gone = |sent| HypervisorError::Disconnected {
            sent,
            detail: "gone".to_owned(),
        };
        for (error, key, unknown) in [
            (HypervisorError::Missing, "host.error.not_found", false),
            (HypervisorError::WrongState, "host.error.exists", false),
            (
                HypervisorError::Refused("no such model".to_owned()),
                "host.error.io",
                false,
            ),
            (
                HypervisorError::Timeout(Sent::No),
                "host.error.timeout",
                false,
            ),
            (
                HypervisorError::Timeout(Sent::Unknown),
                "host.error.timeout",
                true,
            ),
            (gone(Sent::No), "host.error.unreachable", false),
            (gone(Sent::Unknown), "host.error.unreachable", true),
        ] {
            assert_eq!(error.outcome_unknown(), unknown, "{error}");
            assert_eq!(AgentOpError::from(error).key(), key);
        }
    }

    #[test]
    fn only_a_stopped_machine_is_not_active_and_a_state_nobody_knows_is() {
        let states: Vec<(DomainState, bool)> = (0..=8)
            .map(DomainState::of_libvirt)
            .map(|state| (state, state.active()))
            .collect();
        assert_eq!(
            states,
            [
                (DomainState::Unknown, true),
                (DomainState::Running, true),
                (DomainState::Running, true),
                (DomainState::Paused, true),
                (DomainState::ShuttingDown, true),
                (DomainState::Stopped, false),
                (DomainState::Crashed, true),
                (DomainState::Paused, true),
                (DomainState::Unknown, true),
            ]
        );
    }

    #[test]
    fn the_text_of_an_error_is_cut_at_a_character() {
        let long = AgentOpError::from(HypervisorError::Refused("é".repeat(4096)));
        assert!((2047..=2048).contains(&long.detail().len()));
        assert!(long.detail().starts_with("the hypervisor refused: éé"));
    }
}
