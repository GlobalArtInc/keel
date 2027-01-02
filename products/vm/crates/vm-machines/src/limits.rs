use std::collections::BTreeMap;

use keel::prelude::*;
use keel::sdk::chrono::{DateTime, SecondsFormat, Utc};
use keel::sdk::limit::Unit;
use keel::sdk::sea_orm::{
    ColumnTrait, ConnectionTrait, DbBackend, EntityTrait, QueryFilter, QueryOrder, Statement,
};
use keel::sdk::system::LimitSource;

use crate::trash;
use crate::view::within_transaction;

pub const MACHINES: &str = "vm.machine.max";
pub const VCPU: &str = "vm.vcpu";
pub const MEMORY: &str = "vm.memory";
pub const DISK: &str = "vm.disk";
pub const IPV4: &str = "vm.ipv4";
pub(crate) const IPV4_WORD: &str = "ipv4";
const EXCEEDED: &str = "vm.machine.error.limit";
const TRASH: &str = "vm.disk.error.trash";
const TRASH_SIZE: &str = "vm.disk.error.trash_size";
const MIB: u64 = 1024 * 1024;
const HOLD: &str = "SELECT pg_advisory_xact_lock(hashtextextended('vm:account:' || $1, 0))";
const USED: &str = r#"
WITH own AS (
    SELECT id, vcpu, memory_mib FROM vm_machine WHERE account_id = $1 AND deleted_at IS NULL
)
SELECT
    (SELECT COUNT(*) FROM own) AS machines,
    (SELECT CAST(COALESCE(SUM(vcpu), 0) AS BIGINT) FROM own) AS vcpu,
    (SELECT CAST(COALESCE(SUM(memory_mib), 0) AS BIGINT) FROM own) AS memory_mib,
    (SELECT CAST(COALESCE(SUM(size_mib), 0) AS BIGINT)
     FROM vm_disk WHERE machine_id IN (SELECT id FROM own)) AS disk_mib,
    (SELECT COUNT(*)
     FROM vm_interface_address held JOIN vm_interface card ON card.id = held.interface_id
     WHERE card.machine_id IN (SELECT id FROM own) AND STRPOS(held.ip, ':') = 0) AS ipv4
"#;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Amounts {
    pub machines: u64,
    pub vcpu: u64,
    pub memory_mib: u64,
    pub disk_mib: u64,
    pub ipv4: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "VmLimitLeft")]
pub struct Left {
    pub max: u64,
    pub free: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub until: Option<DateTime<Utc>>,
}

struct Overfull {
    max: u64,
    until: Option<DateTime<Utc>>,
}

#[derive(Clone, Copy)]
struct Measure {
    limit: &'static str,
    word: &'static str,
    of: fn(&Amounts) -> u64,
    bytes: bool,
}

const MEASURES: [Measure; 5] = [
    Measure {
        limit: MACHINES,
        word: "machines",
        of: |amounts| amounts.machines,
        bytes: false,
    },
    Measure {
        limit: VCPU,
        word: "vcpu",
        of: |amounts| amounts.vcpu,
        bytes: false,
    },
    Measure {
        limit: MEMORY,
        word: "memory",
        of: |amounts| amounts.memory_mib,
        bytes: true,
    },
    Measure {
        limit: DISK,
        word: "disk",
        of: |amounts| amounts.disk_mib,
        bytes: true,
    },
    Measure {
        limit: IPV4,
        word: IPV4_WORD,
        of: |amounts| amounts.ipv4,
        bytes: false,
    },
];

impl Measure {
    fn step(self) -> u64 {
        if self.bytes { MIB } else { 1 }
    }

    fn left(self, used: u64, max: u64) -> Left {
        let max = max / self.step();
        Left {
            max,
            free: max.saturating_sub(used),
            until: None,
        }
    }

    fn refusal(self, used: u64, asked: u64, max: u64) -> Option<KeelError> {
        let Left { max, free, .. } = self.left(used, max);
        (used.saturating_add(asked) > max).then(|| {
            KeelError::limit_exceeded(format!("{EXCEEDED}.{}", self.word))
                .param("limit", self.limit)
                .param("max", max)
                .param("free", free)
        })
    }
}

#[derive(Clone)]
pub struct Quota {
    limits: Arc<dyn LimitSource>,
    clock: Arc<dyn Clock>,
}

impl Quota {
    pub fn new(limits: Arc<dyn LimitSource>, clock: Arc<dyn Clock>) -> Self {
        Self { limits, clock }
    }

    pub async fn reserve(&self, tx: &Db, account: &Id, request: &Amounts) -> Result<()> {
        hold(tx, account).await?;
        for (measure, used, max) in self.limited(tx, account).await? {
            let asked = (measure.of)(request);
            if asked == 0 {
                continue;
            }
            if let Some(refusal) = measure.refusal(used, asked, max) {
                return Err(refusal);
            }
        }
        Ok(())
    }

    pub async fn left(&self, db: &Db, account: &Id) -> Result<BTreeMap<&'static str, Left>> {
        let limited = self.limited(db, account).await?;
        let overfull = self.overfull(db, account, 0).await?;
        Ok(limited
            .into_iter()
            .map(|(measure, used, max)| {
                let left = measure.left(used, max);
                let held = overfull.as_ref().filter(|_| measure.limit == DISK);
                let left = held.map_or(left, |held| Left {
                    free: 0,
                    until: held.until.filter(|_| left.free > 0),
                    ..left
                });
                (measure.word, left)
            })
            .collect())
    }

    async fn limited(&self, db: &Db, account: &Id) -> Result<Vec<(Measure, u64, u64)>> {
        if *account == Id::ROOT_ACCOUNT {
            return Ok(Vec::new());
        }
        let used = used(db, account).await?;
        let mut limited = Vec::new();
        for measure in MEASURES {
            if let Some(max) = self.limits.effective(measure.limit, *account, db).await? {
                limited.push((measure, (measure.of)(&used), max));
            }
        }
        Ok(limited)
    }

    pub async fn trash_allows(&self, tx: &Db, account: &Id, extra_mib: u64) -> Result<()> {
        hold(tx, account).await?;
        let Some(Overfull { max, until }) = self.overfull(tx, account, extra_mib).await? else {
            return Ok(());
        };
        Err(match until {
            Some(until) => KeelError::conflict(TRASH)
                .param("until", until.to_rfc3339_opts(SecondsFormat::Secs, true)),
            None => KeelError::conflict(TRASH_SIZE),
        }
        .param("limit", DISK)
        .param("max", max))
    }

    async fn overfull(&self, db: &Db, account: &Id, extra_mib: u64) -> Result<Option<Overfull>> {
        if *account == Id::ROOT_ACCOUNT {
            return Ok(None);
        }
        let Some(max) = self.limits.effective(DISK, *account, db).await? else {
            return Ok(None);
        };
        let resting = trash::Entity::find()
            .filter(trash::Column::AccountId.eq(account.to_string()))
            .filter(trash::Column::Until.gt(self.clock.now()))
            .order_by_asc(trash::Column::Until)
            .all(db)
            .await?;
        let mut total = extra_mib;
        for row in &resting {
            total = total.saturating_add(counted(row.written_mib)?);
        }
        let max = max / MIB;
        Ok((total > max).then(|| Overfull {
            max,
            until: resting.first().map(|next| next.until),
        }))
    }
}

pub(crate) async fn hold(tx: &Db, account: &Id) -> Result<()> {
    within_transaction(tx)?;
    tx.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        HOLD,
        [account.to_string().into()],
    ))
    .await?;
    Ok(())
}

async fn used(db: &Db, account: &Id) -> Result<Amounts> {
    let row = db
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            USED,
            [account.to_string().into()],
        ))
        .await?
        .ok_or_else(|| KeelError::internal("keel.error.internal"))?;
    let told = |column: &str| counted(row.try_get::<i64>("", column)?);
    Ok(Amounts {
        machines: told("machines")?,
        vcpu: told("vcpu")?,
        memory_mib: told("memory_mib")?,
        disk_mib: told("disk_mib")?,
        ipv4: told("ipv4")?,
    })
}

fn counted(number: i64) -> Result<u64> {
    u64::try_from(number).map_err(|error| KeelError::internal("keel.error.internal").source(error))
}

fn usage(measure: Measure) -> LimitUsage {
    LimitUsage::counting(measure.limit, move |account, db| async move {
        let used = used(&db, &account).await?;
        Ok((measure.of)(&used).saturating_mul(measure.step()))
    })
}

pub(crate) fn register(r: &mut Registrar) {
    for measure in MEASURES {
        let unit = if measure.bytes {
            Unit::Bytes
        } else {
            Unit::Count
        };
        let limit = LimitDef::new(measure.limit, unit).unlimited(true);
        r.contribute(if measure.limit == MACHINES {
            limit.default(0)
        } else {
            limit
        })
        .contribute(usage(measure));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn measure(limit: &str) -> Measure {
        MEASURES
            .into_iter()
            .find(|measure| measure.limit == limit)
            .unwrap()
    }

    #[test]
    fn a_request_fits_up_to_the_limit_and_is_refused_one_step_above_it() {
        let memory = measure(MEMORY);
        assert!(memory.refusal(1024, 1024, 2048 * MIB).is_none());
        let refusal = memory.refusal(1024, 1025, 2048 * MIB).unwrap();
        assert_eq!(refusal.key(), "vm.machine.error.limit.memory");
        assert_eq!(
            Value::Object(refusal.params().clone()),
            json!({ "limit": "vm.memory", "max": 2048, "free": 1024 })
        );
        let over = measure(VCPU).refusal(6, 1, 4).unwrap();
        assert_eq!(over.params()["free"], json!(0));
        assert!(measure(DISK).refusal(u64::MAX, 1, u64::MAX).is_some());
        assert!(memory.refusal(0, 1, MIB - 1).is_some());
    }
}
