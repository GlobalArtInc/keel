use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use keel::prelude::*;

use crate::MachineId;
use crate::errors::IO;
use crate::firewall::{MachineRules, Others, Standing, TABLE, change, withdrawal};
use crate::ops::net::Firewall;
use crate::programs::run;

const NFT: &str = "/usr/sbin/nft";
pub(crate) const READING: Duration = Duration::from_secs(5);
pub(crate) const LOADING: Duration = Duration::from_secs(30);
const ABSENT: &str = "No such file or directory";

#[derive(Default)]
pub(crate) struct Nft {
    changing: Mutex<()>,
}

impl Nft {
    fn alone(&self) -> MutexGuard<'_, ()> {
        self.changing.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Firewall for Nft {
    fn apply(&self, rules: &MachineRules, others: &Others<'_>) -> Result<(), AgentOpError> {
        let _alone = self.alone();
        load(&change(&standing()?, rules, others)?)
    }

    fn remove(&self, machine: MachineId) -> Result<(), AgentOpError> {
        let _alone = self.alone();
        withdrawal(&standing()?, machine).map_or(Ok(()), |script| load(&script))
    }

    fn applied(&self, rules: &MachineRules) -> Result<bool, AgentOpError> {
        Ok(standing()?.holds(rules))
    }
}

fn standing() -> Result<Standing, AgentOpError> {
    let mut args = vec!["--json", "list", "table"];
    args.extend(TABLE.split(' '));
    let listed = run(NFT, &args, "", READING)?;
    if listed.success {
        Standing::read(&listed.stdout)
    } else if listed.stderr.contains(ABSENT) {
        Ok(Standing::default())
    } else {
        Err(refused("list", &listed.complaint()))
    }
}

fn load(script: &str) -> Result<(), AgentOpError> {
    let loaded = run(NFT, &["--file", "-"], script, LOADING)?;
    if loaded.success {
        return Ok(());
    }
    tracing::error!(
        stderr = loaded.stderr,
        "nft did not take the rules of a machine"
    );
    Err(refused("load", &loaded.complaint()))
}

fn refused(what: &str, complaint: &str) -> AgentOpError {
    AgentOpError::new(
        IO,
        format!("nft did not {what} the rules of the machines: {complaint}"),
    )
}
