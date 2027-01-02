use keel::prelude::*;
use keel::sdk::serde::de::DeserializeOwned;
use keel::sdk::tokio::time::{Instant, sleep};
use keel_vm_agent::names::{DISK_GROW, MACHINE_PUT};
use keel_vm_agent::ops::disk::DiskGrowArgs;
use keel_vm_agent::ops::machine::{MachineKept, MachinePutArgs};
use keel_vm_agent::spec::DiskSpec;

use super::{Drive, Halt, Heed, Links, SECOND, Step, Tries, detail_of, named};
use crate::close::ORDER;
use crate::numbers::{Size, SizeNumbers};
use crate::operation::{self, Stage, row};
use crate::record::{Change, Power};
use crate::resize::CUT_SHORT;
use crate::{disk, machine};

pub(super) struct Sizing {
    put: MachinePutArgs,
    growth: Option<Growth>,
    back: MachinePutArgs,
}

struct Growth {
    grow: DiskGrowArgs,
    probe: DiskGrowArgs,
}

impl Links {
    pub(super) async fn sizing(
        &self,
        open: &row::Model,
        machine: &machine::Model,
    ) -> Result<Sizing> {
        let numbers = open.size_numbers()?;
        let SizeNumbers { before, target, .. } = numbers;
        let disk = disk::first_of(&self.db, &machine.id).await?;
        let disk = disk.ok_or_else(|| machine.unreadable("disk"))?;
        let disk: Id = disk.id.parse().map_err(|_| machine.unreadable("disk"))?;
        let id = machine.number()?;
        let grown = |operation: Id, size: Size| -> Result<DiskGrowArgs> {
            Ok(DiskGrowArgs {
                operation,
                machine: id,
                epoch: machine.epoch,
                disk,
                size_mib: size_of(machine, size)?,
            })
        };
        let growth = if open.is_growth() {
            Some(Growth {
                grow: grown(numbers.grow, target)?,
                probe: grown(numbers.probe, before)?,
            })
        } else {
            None
        };
        let described = |size: Size| -> Result<(machine::Model, DiskSpec)> {
            let machine = machine::Model {
                vcpu: size.vcpu,
                memory_mib: size.memory_mib,
                ..machine.clone()
            };
            let disk = DiskSpec {
                id: disk,
                storage: numbers.storage.clone(),
                size_mib: size_of(&machine, size)?,
            };
            Ok((machine, disk))
        };
        let (wanted, its_disk) = described(target)?;
        let put = MachinePutArgs {
            operation: numbers.put,
            machine: id,
            epoch: machine.epoch,
            spec_rev: numbers.spec_rev,
            spec: self.spec(&wanted, &its_disk).await?,
        };
        let (known, its_disk) = described(before)?;
        let back = MachinePutArgs {
            operation: numbers.back,
            machine: id,
            epoch: machine.epoch,
            spec_rev: numbers.rev_back(),
            spec: self.spec(&known, &its_disk).await?,
        };
        Ok(Sizing { put, growth, back })
    }
}

fn size_of(machine: &machine::Model, size: Size) -> Result<u64> {
    u64::try_from(size.disk_mib).map_err(|_| machine.unreadable("disk"))
}

impl Drive<'_> {
    pub(super) async fn resized(&self, first: Stage, sizing: &Sizing) -> Step<()> {
        let mut stage = first;
        loop {
            self.heed().await?;
            self.change(Change::Step { step: stage }).await?;
            stage = match self.sized(stage, sizing).await {
                Ok(()) if stage == Stage::Size && sizing.growth.is_some() => Stage::Grow,
                Ok(()) => return self.done(None).await,
                Err(Halt::Refused(error)) => {
                    self.refuse_the_size(stage, &error).await?;
                    Stage::Restore
                }
                Err(halt) => return Err(halt),
            };
        }
    }

    async fn sized(&self, stage: Stage, sizing: &Sizing) -> Step<()> {
        match (stage, &sizing.growth) {
            (Stage::Size, _) => {
                self.sent::<_, MachineKept>(MACHINE_PUT, &sizing.put)
                    .await?;
            }
            (Stage::Grow, Some(growth)) => {
                self.sent::<_, ()>(DISK_GROW, &growth.grow).await?;
            }
            (Stage::Restore, growth) => {
                if let Some(growth) = growth {
                    self.sent::<_, ()>(DISK_GROW, &growth.probe).await?;
                }
                self.sent::<_, MachineKept>(MACHINE_PUT, &sizing.back)
                    .await?;
            }
            _ => {
                let operation = self.watch.operation.to_string();
                let error = KeelError::internal(ORDER).param("id", operation);
                return Err(Halt::Broken(error));
            }
        }
        Ok(())
    }

    async fn refuse_the_size(&self, stage: Stage, error: &KeelError) -> Step<()> {
        let (error, detail) = (named(error.key()), detail_of(error));
        let operation = self.watch.operation;
        tracing::warn!(%operation, node = %self.node, step = stage.as_str(), key = error, detail, "a node refuses another size of a machine");
        let power = Power::Unsure;
        self.change(Change::Refuse {
            error,
            detail,
            power,
        })
        .await
    }

    async fn sent<A, R>(&self, op: &str, args: &A) -> Step<R>
    where
        A: Serialize + Sync,
        R: DeserializeOwned,
    {
        let mut tries = Tries::default();
        loop {
            let error = match self.attended(self.remote.op(op, args)).await? {
                Ok(told) => return Ok(told),
                Err(error) => error,
            };
            let why = named(error.key());
            tries.bear(error)?;
            let until = Instant::now() + tries.rung(&self.links.config);
            loop {
                self.heed().await?;
                if self.is_to_go_off().await? {
                    let error = KeelError::conflict(CUT_SHORT).param("detail", why);
                    return Err(Halt::Refused(error));
                }
                let left = until.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    break;
                }
                sleep(left.min(SECOND)).await;
            }
        }
    }

    async fn is_to_go_off(&self) -> Step<bool> {
        let open = operation::going(&self.links.db, &self.watch.operation).await?;
        Ok(open.ok_or(Halt::Ended)?.power_off)
    }
}
