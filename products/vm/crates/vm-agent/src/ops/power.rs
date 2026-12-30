mod gate;
#[cfg(all(test, target_os = "linux", feature = "testing"))]
mod stand;
#[cfg(all(test, feature = "testing"))]
mod tests;

use std::fs::File;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use keel::prelude::*;

use super::machine::MachineArgs;
use super::{CLASS, disk, net, seed};
use crate::errors::{ARGS, BUSY, EPOCH, IO, POLICY, REFUSED, SET, UNAVAILABLE, UNREACHABLE};
use crate::firewall::MachineRules;
use crate::hypervisor::{Domain, DomainReason, DomainState, Hypervisor, HypervisorError};
use crate::ledger::Ledger;
use crate::names::{
    MACHINE_REBOOT, MACHINE_RESET, MACHINE_RESUME, MACHINE_SHUTDOWN, MACHINE_START, MACHINE_STOP,
};
use crate::policy::NodePolicy;
use crate::records::{MachineRecord, Machines, Ownership};
use crate::spec::Firmware;
use crate::volumes::Storage;
use crate::xml::{self, Board, OnNode};
use crate::{MachineId, Parts};

pub use gate::StartGate;

pub(super) const SETTLING: Duration = Duration::from_secs(15);

const STARTED: Duration = Duration::from_secs(55);
const STOPPED: Duration = Duration::from_secs(35);
const ASKED: Duration = Duration::from_secs(15);
const CAPABILITIES: Duration = Duration::from_secs(4);
const LOOKING_EVERY: Duration = Duration::from_millis(250);
pub(super) const TEMPLATE_LIMIT: u64 = 128 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
pub struct MachineStarted {
    pub machine_type: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Power {
    Off,
    On,
    Between,
}

struct Ready {
    rules: MachineRules,
    disks: Vec<String>,
    seed: Option<String>,
    variables: String,
}

struct Call<'a> {
    parts: &'a Parts,
    policy: &'a NodePolicy,
    hypervisor: Box<dyn Hypervisor>,
    record: MachineRecord,
    id: MachineId,
}

type Act = fn(&Call<'_>) -> Result<(), AgentOpError>;

pub(crate) fn operations(parts: &Parts) -> Vec<AgentOp> {
    let machine = |args: &MachineArgs| args.machine.to_string();
    let starting = parts.clone();
    let start = AgentOp::on_object::<MachineArgs, MachineStarted>(
        MACHINE_START,
        machine,
        move |scope, args| start(&starting, scope, &args),
    )
    .answers_within(STARTED);
    let others: [(&'static str, Duration, Act); 5] = [
        (MACHINE_SHUTDOWN, ASKED, shutdown),
        (MACHINE_STOP, STOPPED, stop),
        (MACHINE_RESET, ASKED, reset),
        (MACHINE_REBOOT, ASKED, reboot),
        (MACHINE_RESUME, ASKED, resume),
    ];
    let others = others.map(|(name, limit, act)| {
        let parts = parts.clone();
        AgentOp::on_object::<MachineArgs, ()>(name, machine, move |scope, args| {
            let policy = NodePolicy::of(scope)?;
            Ledger::of(&policy, &parts.at_work).once(args.operation, name, &args, || {
                act(&Call::about(&parts, &policy, &args)?)
            })
        })
        .answers_within(limit)
    });
    [start]
        .into_iter()
        .chain(others)
        .map(|op| op.policy(CLASS))
        .collect()
}

pub(super) fn remove_variables(
    storage: &Storage,
    record: &MachineRecord,
) -> Result<(), AgentOpError> {
    let machine = storage.machine(record.id);
    let mut sets = record.every().into_iter();
    sets.try_for_each(|set| machine.variables(set).remove())
}

fn start(
    parts: &Parts,
    scope: &dyn AgentScope,
    args: &MachineArgs,
) -> Result<MachineStarted, AgentOpError> {
    let policy = NodePolicy::of(scope)?;
    let place = parts.machine.starts.enter(policy.starts)?;
    Ledger::of(&policy, &parts.at_work).once(args.operation, MACHINE_START, args, || {
        let call = Call::about(parts, &policy, args)?;
        call.owned()?;
        let machine_type = match call.power()? {
            Power::On => call.record.machine_type.clone(),
            Power::Between => {
                return Err(AgentOpError::new(
                    BUSY,
                    "the machine is neither off nor running: it is starting or ending at this moment, or it is stuck there until vm.machine.resume or vm.machine.stop",
                ));
            }
            Power::Off => {
                call.with_one_set()?;
                let ready = Ready::of(parts, &policy, &call.record)?;
                let machine_type = call.described(&ready)?;
                net::standing(parts, &ready.rules)?;
                place.used();
                call.power_on()?;
                Some(machine_type)
            }
        };
        Ok(MachineStarted { machine_type })
    })
}

fn shutdown(call: &Call<'_>) -> Result<(), AgentOpError> {
    if call.power()? == Power::Off {
        return Ok(());
    }
    let Err(error) = call.hypervisor.shutdown(call.id) else {
        return Ok(());
    };
    match call.power() {
        Ok(Power::Off) => Ok(()),
        _ => Err(error.into()),
    }
}

fn stop(call: &Call<'_>) -> Result<(), AgentOpError> {
    if call.power()? == Power::Off {
        return Ok(());
    }
    let Err(error) = call.hypervisor.destroy(call.id) else {
        return Ok(());
    };
    let unknown = error.outcome_unknown();
    match call.settled(|power| power == Power::Off || !unknown) {
        Ok(Power::Off) => Ok(()),
        _ => Err(error.into()),
    }
}

fn reset(call: &Call<'_>) -> Result<(), AgentOpError> {
    call.owned()?;
    Ok(call.hypervisor.reset(call.id)?)
}

fn reboot(call: &Call<'_>) -> Result<(), AgentOpError> {
    call.owned()?;
    Ok(call.hypervisor.reboot(call.id)?)
}

fn resume(call: &Call<'_>) -> Result<(), AgentOpError> {
    call.owned()?;
    if call.runs()? {
        return Ok(());
    }
    let Err(error) = call.hypervisor.resume(call.id) else {
        return Ok(());
    };
    match call.runs() {
        Ok(true) => Ok(()),
        _ => Err(error.into()),
    }
}

impl Power {
    fn of(seen: &Domain) -> Self {
        match (seen.state, seen.reason) {
            (DomainState::Stopped, _) => Power::Off,
            (DomainState::Running, _) => Power::On,
            (DomainState::Paused, reason) if reason != DomainReason::Unknown => Power::On,
            _ => Power::Between,
        }
    }
}

impl<'a> Call<'a> {
    fn about(
        parts: &'a Parts,
        policy: &'a NodePolicy,
        args: &MachineArgs,
    ) -> Result<Self, AgentOpError> {
        let id = MachineId::from(args.machine);
        Ok(Self {
            parts,
            policy,
            record: Machines::of(policy).current(id, args.epoch)?,
            hypervisor: (parts.hypervisor)(policy),
            id,
        })
    }

    fn owned(&self) -> Result<(), AgentOpError> {
        match self.record.ownership {
            Ownership::Owned => Ok(()),
            Ownership::Quarantined => Err(AgentOpError::new(
                EPOCH,
                format!(
                    "the machine was given up under the epoch {}, and it is not started, reset or resumed until it is put under a newer one",
                    self.record.epoch
                ),
            )),
        }
    }

    fn with_one_set(&self) -> Result<(), AgentOpError> {
        match self.record.making {
            None => Ok(()),
            Some(_) => Err(AgentOpError::new(
                SET,
                "another set of files is being made for the machine, and it is not started before vm.set.switch or vm.set.drop",
            )),
        }
    }

    fn power(&self) -> Result<Power, HypervisorError> {
        match self.hypervisor.domain(self.id) {
            Ok(seen) => Ok(Power::of(&seen)),
            Err(HypervisorError::Missing) => Ok(Power::Off),
            Err(error) => Err(error),
        }
    }

    fn runs(&self) -> Result<bool, HypervisorError> {
        let seen = self.hypervisor.domain(self.id)?;
        Ok(seen.state == DomainState::Running)
    }

    fn settled(&self, enough: impl Fn(Power) -> bool) -> Result<Power, HypervisorError> {
        let until = Instant::now() + self.parts.machine.patience;
        loop {
            let seen = self.power();
            let done = matches!(seen, Ok(power) if enough(power));
            if done || Instant::now() >= until {
                return seen;
            }
            thread::sleep(LOOKING_EVERY.min(self.parts.machine.patience));
        }
    }

    fn described(&self, ready: &Ready) -> Result<String, AgentOpError> {
        let arch = self.parts.facts.arch();
        let board = Board::of(&arch).ok_or_else(|| {
            AgentOpError::new(
                UNAVAILABLE,
                "the agent describes machines for x86_64 and aarch64 alone",
            )
        })?;
        let spec = &self.record.spec;
        if !board.boots(spec.firmware) {
            return Err(AgentOpError::new(
                ARGS,
                "spec.firmware: a machine of this architecture has UEFI and no BIOS",
            ));
        }
        let confinement = self.hypervisor.confinement(CAPABILITIES)?;
        let confinement = confinement.ok_or_else(|| {
            AgentOpError::new(
                UNAVAILABLE,
                "libvirt runs its machines without AppArmor and SELinux, and nothing else keeps one away from the disks of the others",
            )
        })?;
        let machine_type = match &self.record.machine_type {
            Some(known) => known.clone(),
            None => {
                let exact = self.hypervisor.machine_type(&arch, board.name())?;
                Machines::of(self.policy).typed(self.record.clone(), &exact)?;
                exact
            }
        };
        self.define(&xml::describe(
            spec,
            &OnNode {
                machine: self.id,
                epoch: self.record.epoch,
                spec_rev: self.record.spec_rev,
                board,
                machine_type: &machine_type,
                confinement,
                disks: &ready.disks,
                seed: ready.seed.as_deref(),
                variables: &ready.variables,
                interfaces: ready.rules.interfaces(),
            },
        ))?;
        if spec.firmware == Firmware::Uefi {
            self.make_variables()?;
        }
        self.forbid_autostart()?;
        Ok(machine_type)
    }

    fn define(&self, description: &str) -> Result<(), AgentOpError> {
        let Err(error) = self.hypervisor.define(description) else {
            return Ok(());
        };
        if error.outcome_unknown() {
            let kept = self.hypervisor.description(self.id, false);
            let wanted = xml::version(description);
            if kept.is_ok_and(|kept| wanted.is_some() && xml::version(&kept) == wanted) {
                return Ok(());
            }
        }
        Err(error.into())
    }

    fn make_variables(&self) -> Result<(), AgentOpError> {
        let storage = Storage::open(self.policy, seed::beside(&self.record)?)?;
        let variables = storage
            .machine(self.record.id)
            .variables(self.record.files());
        if variables.holds()? {
            return Ok(());
        }
        let described = self.hypervisor.description(self.id, false)?;
        let Some(template) = xml::template(&described) else {
            tracing::warn!(machine = %self.id.id(), "libvirt names no template for the UEFI variables of a machine, so it makes them itself and root does not get them back");
            return Ok(());
        };
        let first = read(&template).map_err(|error| {
            AgentOpError::new(IO, format!("the template of the UEFI variables: {error}"))
        })?;
        variables.write(&first)
    }

    fn forbid_autostart(&self) -> Result<(), AgentOpError> {
        let Err(error) = self.hypervisor.forbid_autostart(self.id) else {
            return Ok(());
        };
        match self.hypervisor.domain(self.id) {
            Ok(seen) if !seen.autostart => Ok(()),
            _ => Err(error.into()),
        }
    }

    fn power_on(&self) -> Result<(), AgentOpError> {
        let Err(error) = self.hypervisor.start(self.id) else {
            return Ok(());
        };
        let unknown = error.outcome_unknown();
        let seen = self.settled(|power| match power {
            Power::On => true,
            Power::Off => !unknown,
            Power::Between => false,
        });
        match (seen, &error) {
            (Ok(Power::On), _) => Ok(()),
            (
                Ok(Power::Off),
                HypervisorError::Refused(_)
                | HypervisorError::WrongState
                | HypervisorError::Missing,
            ) => Err(AgentOpError::new(
                REFUSED,
                format!("the machine is off, its start came to nothing: {error}"),
            )),
            _ => Err(AgentOpError::new(
                UNREACHABLE,
                format!("whether the machine starts is not known yet: {error}"),
            )),
        }
    }
}

impl Ready {
    fn of(
        parts: &Parts,
        policy: &NodePolicy,
        record: &MachineRecord,
    ) -> Result<Self, AgentOpError> {
        let rules = MachineRules::of(record, policy)?;
        record.spec.fits(policy)?;
        let disks = disk::sound(policy, record)?.into_iter().map(written);
        let disks = disks.collect::<Result<_, _>>()?;
        let seed = seed::written(policy, record)?.map(written).transpose()?;
        let storage = Storage::open(policy, seed::beside(record)?)?;
        let variables = storage.machine(record.id).variables(record.files());
        let variables = written(variables.path())?;
        net::standing(parts, &rules)?;
        Ok(Self {
            rules,
            disks,
            seed,
            variables,
        })
    }
}

fn written(path: PathBuf) -> Result<String, AgentOpError> {
    let unfit =
        |character: char| character.is_control() || matches!(character, '\u{fffe}' | '\u{ffff}');
    path.into_os_string()
        .into_string()
        .ok()
        .filter(|path| !path.contains(unfit))
        .ok_or_else(|| {
            AgentOpError::new(
                POLICY,
                "storages: the path of a storage has a character a description of a machine cannot carry",
            )
        })
}

fn read(template: &Path) -> io::Result<Vec<u8>> {
    variables_of(File::open(template)?)
}

pub(super) fn variables_of(file: File) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    file.take(TEMPLATE_LIMIT + 1).read_to_end(&mut bytes)?;
    let length = u64::try_from(bytes.len()).map_err(io::Error::other)?;
    if !(1..=TEMPLATE_LIMIT).contains(&length) {
        return Err(io::Error::other(format!(
            "it is empty or over {TEMPLATE_LIMIT} bytes"
        )));
    }
    Ok(bytes)
}
