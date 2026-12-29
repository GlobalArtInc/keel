use std::collections::BTreeSet;
use std::time::Duration;

use keel::prelude::*;
use keel::sdk::serde_json;
use keel::sdk::tokio;
use keel::sdk::tokio::time::timeout;
use keel_containers_core::api::takes_actions;
use keel_containers_servers::api::{Server, Servers};
use keel_host::api::{HostExecutor, Origin};

use crate::manifest::Memory;

const PRODUCT: &str = "containers";
const ENGINE_INFO: &str = "containers.engine.info";
const VOLUME_LIST: &str = "containers.volume.list";
const PATIENCE: Duration = Duration::from_secs(4);
const MEBIBYTE: u64 = 1024 * 1024;
const NO_ANSWER: &str = "containers.app.error.no_answer";
pub(crate) const NOT_READY: &str = "containers.app.error.server";
const SHARED_NUMBERS: &str = "containers.app.error.shared_numbers";
const MEMORY_UNKNOWN: &str = "containers.app.error.memory_unknown";
const MEMORY_SMALL: &str = "containers.app.error.memory";
const MEMORY_TIGHT: &str = "containers.app.warning.memory";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(crate = "keel::sdk::serde")]
pub(crate) struct Machine {
    shares_ids: bool,
    memory_total: Option<u64>,
    memory_used: Option<u64>,
    pub(crate) volumes: BTreeSet<String>,
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde")]
struct Engine {
    shares_ids: bool,
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde")]
struct Volume {
    name: String,
}

impl Machine {
    pub(crate) async fn of<P>(call: &Call<P>) -> Result<Self> {
        ready(call).await?;
        let executor = call.require::<dyn HostExecutor>()?;
        let host = executor.on(Origin::new(PRODUCT, call.principal(), call.request_id()));
        let nothing = json!({});
        let asked = async {
            tokio::try_join!(
                host.op::<Value, Engine>(ENGINE_INFO, &nothing),
                host.op::<Value, Vec<Volume>>(VOLUME_LIST, &nothing),
                host.system_info(),
            )
        };
        let (engine, volumes, system) = timeout(PATIENCE, asked)
            .await
            .map_err(|_| KeelError::unavailable(NO_ANSWER))??;
        let memory = system.memory;
        Ok(Self {
            shares_ids: engine.shares_ids,
            memory_total: memory.as_ref().map(|memory| memory.total / MEBIBYTE),
            memory_used: memory.as_ref().map(|memory| memory.used / MEBIBYTE),
            volumes: volumes.into_iter().map(|volume| volume.name).collect(),
        })
    }

    pub(crate) fn fits(&self, needs: Memory) -> Result<()> {
        if self.shares_ids {
            return Err(KeelError::conflict(SHARED_NUMBERS));
        }
        match self.memory_total {
            None => Err(KeelError::conflict(MEMORY_UNKNOWN)),
            Some(total) if total < needs.least => Err(KeelError::conflict(MEMORY_SMALL)
                .param("has", gibibytes(total))
                .param("needs", gibibytes(needs.least))),
            Some(_) => Ok(()),
        }
    }

    pub(crate) fn is_tight(&self, needs: Memory) -> Option<KeelError> {
        let total = self.memory_total?;
        let free = total.saturating_sub(self.memory_used.unwrap_or(total));
        (total < needs.advised || free < needs.least).then(|| {
            KeelError::conflict(MEMORY_TIGHT)
                .param("free", gibibytes(free))
                .param("needs", gibibytes(needs.advised))
        })
    }
}

pub(crate) async fn ready<P>(call: &Call<P>) -> Result<Server> {
    let servers = call.require::<dyn Servers>()?;
    servers
        .local(call.db())
        .await?
        .filter(|server| takes_actions(&server.state))
        .ok_or_else(|| KeelError::conflict(NOT_READY))
}

pub(crate) async fn look(call: Call<Value>) -> Result<Before> {
    let machine = Machine::of(&call).await?;
    Ok(Before::Enrich(json!({
        "seen": serde_json::to_value(machine)?,
    })))
}

fn gibibytes(mebibytes: u64) -> String {
    let tenths = (mebibytes * 10 + 512) / 1024;
    format!("{}.{}", tenths / 10, tenths % 10)
}

#[cfg(test)]
mod tests {
    use super::*;

    const NEEDS: Memory = Memory {
        least: 1536,
        advised: 2048,
    };

    fn machine(total: Option<u64>, used: Option<u64>) -> Machine {
        Machine {
            shares_ids: false,
            memory_total: total,
            memory_used: used,
            volumes: BTreeSet::new(),
        }
    }

    #[test]
    fn what_is_not_known_or_not_enough_is_refused_and_what_is_tight_is_told() {
        let key = |machine: &Machine| machine.fits(NEEDS).err().map(|e| e.key().to_owned());
        assert_eq!(key(&machine(Some(1536), None)), None);
        assert_eq!(
            key(&machine(Some(1535), None)).as_deref(),
            Some(MEMORY_SMALL)
        );
        assert_eq!(key(&machine(None, None)).as_deref(), Some(MEMORY_UNKNOWN));
        let shared = Machine {
            shares_ids: true,
            ..machine(Some(8192), Some(0))
        };
        assert_eq!(key(&shared).as_deref(), Some(SHARED_NUMBERS));

        let tight = |total, used| machine(Some(total), used).is_tight(NEEDS).is_some();
        assert!(tight(2047, Some(0)));
        assert!(!tight(2048, Some(512)));
        assert!(tight(2048, Some(513)));
        assert!(tight(8192, None));
    }

    #[test]
    fn memory_is_told_in_gibibytes_with_one_digit() {
        for (mebibytes, told) in [(1536, "1.5"), (2800, "2.7"), (900, "0.9"), (2047, "2.0")] {
            assert_eq!(gibibytes(mebibytes), told);
        }
    }
}
