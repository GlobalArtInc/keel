use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroU16;

use ipnet::IpNet;
use keel_guard_rules::foreign::Conflict;
use keel_guard_rules::refusal::Refusal;
use keel_guard_rules::rules::Protocol;
use keel_guard_rules::table::VersionId;

use crate::losses::Loss;
use crate::store::{StoreError, Why};

#[derive(Debug, thiserror::Error)]
pub enum Refused {
    #[error("the firewall is proven on Debian 13 alone, and this server runs {0}")]
    System(String),
    #[error("another change of the firewall is under way")]
    Busy,
    #[error("the change {} waits for {left} more seconds", id.as_str())]
    Pending { id: VersionId, left: u32 },
    #[error("no change with this id waits for a confirmation")]
    NoTrial,
    #[error("the former rules are back: {0:?}")]
    RolledBack(Why),
    #[error("the same id came before with other rules")]
    IdTaken,
    #[error("the rules in force are not the ones the change was drawn from")]
    Changed,
    #[error("another firewall is in the way: {0:?}")]
    Conflict(BTreeSet<Conflict>),
    #[error("the rules are not valid: {0}")]
    Rules(#[from] Refusal),
    #[error("the port {port} belongs to a container")]
    Published {
        protocol: Protocol,
        port: NonZeroU16,
    },
    #[error("the way of the administrator to the panel is not known")]
    PanelUnknown,
    #[error("sshd runs, and its port is not known")]
    SshUnknown,
    #[error("a connection to the panel from this server itself proves nothing")]
    NoEntry,
    #[error("no new connection has come through the new rules")]
    NotEntered,
    #[error("the new rules close the way in: {0:?}")]
    LocksOut(Vec<Loss>),
    #[error("it is not known where this command is run from: {0}")]
    NoSeat(String),
    #[error("the console did not say yes")]
    NotAgreed,
    #[error("the state of the server is not known: {0}")]
    Unknown(String),
    #[error("the saved rules cannot be read: {0}")]
    Broken(String),
    #[error("the disk does not take the rules: {0}")]
    Disk(String),
    #[error("the kernel does not take the rules: {0}")]
    NotLoaded(String),
    #[error("the protection from guessing is off")]
    BlocksOff,
    #[error("fail2ban is not installed on this server")]
    BlocksAbsent,
    #[error("no service of this server can be protected from guessing")]
    BlocksNothing,
    #[error("the address of the administrator is not known, and no other address is never blocked")]
    BlocksNoEntry,
    #[error("fail2ban has settings of its own on this server: {}", .0.join(", "))]
    BlocksForeign(Vec<String>),
    #[error("{0} is named in the policy of the agent, which root alone changes")]
    BlocksFixed(IpNet),
    #[error("fail2ban does not work: {0}")]
    BlocksStopped(String),
}

impl Refused {
    pub fn key(&self) -> &'static str {
        match self {
            Self::System(_) => "guard.refused.system",
            Self::Busy => "guard.refused.busy",
            Self::Pending { .. } => "guard.refused.pending",
            Self::NoTrial => "guard.refused.no_trial",
            Self::RolledBack(_) => "guard.refused.rolled_back",
            Self::IdTaken => "guard.refused.id_taken",
            Self::Changed => "guard.refused.changed",
            Self::Conflict(_) => "guard.refused.conflict",
            Self::Rules(_) => "guard.refused.rules",
            Self::Published { .. } => "guard.refused.published",
            Self::PanelUnknown => "guard.refused.panel_unknown",
            Self::SshUnknown => "guard.refused.ssh_unknown",
            Self::NoEntry => "guard.refused.no_entry",
            Self::NotEntered => "guard.refused.not_entered",
            Self::LocksOut(_) => "guard.refused.locks_out",
            Self::NoSeat(_) => "guard.refused.no_seat",
            Self::NotAgreed => "guard.refused.not_agreed",
            Self::Unknown(_) => "guard.refused.unknown",
            Self::Broken(_) => "guard.refused.broken",
            Self::Disk(_) => "guard.refused.disk",
            Self::NotLoaded(_) => "guard.refused.not_loaded",
            Self::BlocksOff => "guard.refused.blocks_off",
            Self::BlocksAbsent => "guard.refused.blocks_absent",
            Self::BlocksNothing => "guard.refused.blocks_nothing",
            Self::BlocksNoEntry => "guard.refused.blocks_no_entry",
            Self::BlocksForeign(_) => "guard.refused.blocks_foreign",
            Self::BlocksFixed(_) => "guard.refused.blocks_fixed",
            Self::BlocksStopped(_) => "guard.refused.blocks_stopped",
        }
    }

    pub fn params(&self) -> BTreeMap<&'static str, String> {
        let list = match self {
            Self::Pending { id, left } => {
                vec![("id", id.as_str().to_owned()), ("left", left.to_string())]
            }
            Self::Published { protocol, port } => vec![
                ("protocol", protocol.as_str().to_owned()),
                ("port", port.to_string()),
            ],
            Self::LocksOut(losses) => losses.first().map_or_else(Vec::new, |loss| {
                let who = ("who", loss.who.as_str().to_owned());
                let address = loss.address.map(|address| ("address", address.to_string()));
                [who].into_iter().chain(address).collect()
            }),
            Self::System(reason)
            | Self::NoSeat(reason)
            | Self::Unknown(reason)
            | Self::Broken(reason)
            | Self::Disk(reason)
            | Self::NotLoaded(reason)
            | Self::BlocksStopped(reason) => vec![("reason", reason.clone())],
            Self::BlocksForeign(files) => vec![("files", files.join(", "))],
            Self::BlocksFixed(network) => vec![("network", network.to_string())],
            Self::Rules(refusal) => vec![("reason", refusal.to_string())],
            Self::RolledBack(_)
            | Self::Busy
            | Self::NoTrial
            | Self::IdTaken
            | Self::Changed
            | Self::Conflict(_)
            | Self::PanelUnknown
            | Self::SshUnknown
            | Self::NoEntry
            | Self::NotEntered
            | Self::NotAgreed
            | Self::BlocksOff
            | Self::BlocksAbsent
            | Self::BlocksNothing
            | Self::BlocksNoEntry => Vec::new(),
        };
        list.into_iter().collect()
    }
}

impl From<StoreError> for Refused {
    fn from(error: StoreError) -> Self {
        match error {
            StoreError::Busy => Self::Busy,
            StoreError::Disk { .. } => Self::Disk(error.to_string()),
            StoreError::Broken { .. } => Self::Broken(error.to_string()),
        }
    }
}
