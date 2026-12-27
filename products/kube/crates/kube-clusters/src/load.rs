use keel::prelude::*;
use keel::sdk::chrono::{DateTime, TimeDelta, Utc};
use keel::sdk::sea_orm::sea_query::OnConflict;
use keel::sdk::sea_orm::{
    ColumnTrait, ConnectionTrait, EntityTrait, IntoActiveModel, QueryFilter, QueryOrder,
};

use crate::cluster;

const LOAD: &str = "kube.cluster.load";
const READ: &str = "kube.cluster.read";
const EVERY: i64 = 5 * MINUTE;
const MINUTE: i64 = 60;
const HOUR: i64 = 60 * MINUTE;
const KEPT: TimeDelta = TimeDelta::days(31);

mod kept {
    use keel::sdk::sea_orm;
    use keel::sdk::sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
    #[sea_orm(table_name = "kube_cluster_load")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub cluster_id: String,
        #[sea_orm(primary_key, auto_increment = false)]
        pub at: DateTimeUtc,
        pub cpu: Option<f64>,
        pub cpu_samples: i32,
        pub memory: Option<f64>,
        pub memory_samples: i32,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Shares {
    pub cpu: Option<f64>,
    pub memory: Option<f64>,
}

impl Shares {
    pub(crate) fn of(row: &cluster::Model) -> Self {
        Self {
            cpu: share(row.cpu_used.map(f64::from), row.cpu_total.map(f64::from)),
            memory: share(
                row.memory_used.map(|bytes| bytes as f64),
                row.memory_total.map(|bytes| bytes as f64),
            ),
        }
    }
}

pub(crate) fn share(used: Option<f64>, total: Option<f64>) -> Option<f64> {
    let (used, total) = (used?, total?);
    (used.is_finite() && total.is_finite() && total > 0.0).then_some((used / total).clamp(0.0, 1.0))
}

pub(crate) async fn record<C: ConnectionTrait>(
    tx: &C,
    cluster: &str,
    shares: Shares,
    now: DateTime<Utc>,
) -> Result<()> {
    if shares == Shares::default() {
        return Ok(());
    }
    let at = start(now, EVERY);
    let stored = kept::Entity::find()
        .filter(kept::Column::ClusterId.eq(cluster))
        .filter(kept::Column::At.eq(at))
        .one(tx)
        .await?;
    let row = stored.unwrap_or_else(|| kept::Model {
        cluster_id: cluster.to_owned(),
        at,
        cpu: None,
        cpu_samples: 0,
        memory: None,
        memory_samples: 0,
    });
    let (cpu, cpu_samples) = mean(row.cpu, row.cpu_samples, shares.cpu);
    let (memory, memory_samples) = mean(row.memory, row.memory_samples, shares.memory);
    let row = kept::Model {
        cpu,
        cpu_samples,
        memory,
        memory_samples,
        ..row
    };
    kept::Entity::insert(row.into_active_model())
        .on_conflict(
            OnConflict::columns([kept::Column::ClusterId, kept::Column::At])
                .update_columns([
                    kept::Column::Cpu,
                    kept::Column::CpuSamples,
                    kept::Column::Memory,
                    kept::Column::MemorySamples,
                ])
                .to_owned(),
        )
        .exec_without_returning(tx)
        .await?;
    Ok(())
}

pub(crate) async fn forget_old<C: ConnectionTrait>(
    tx: &C,
    cluster: &str,
    now: DateTime<Utc>,
) -> Result<()> {
    kept::Entity::delete_many()
        .filter(kept::Column::ClusterId.eq(cluster))
        .filter(kept::Column::At.lt(now - KEPT))
        .exec(tx)
        .await?;
    Ok(())
}

fn mean(kept: Option<f64>, samples: i32, fresh: Option<f64>) -> (Option<f64>, i32) {
    match (kept, fresh) {
        (kept, None) => (kept, samples),
        (None, Some(fresh)) => (Some(fresh), 1),
        (Some(kept), Some(fresh)) => {
            let samples = samples.saturating_add(1);
            (Some(kept + (fresh - kept) / f64::from(samples)), samples)
        }
    }
}

fn start(at: DateTime<Utc>, step: i64) -> DateTime<Utc> {
    let seconds = at.timestamp();
    DateTime::from_timestamp(seconds - seconds.rem_euclid(step), 0).unwrap_or(at)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "lowercase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "ClusterLoadPeriod",
    rename_all = "lowercase"
)]
enum Period {
    Hour,
    Day,
    Week,
    Month,
}

impl Period {
    fn parts(self) -> (i64, i32) {
        match self {
            Self::Hour => (EVERY, 12),
            Self::Day => (15 * MINUTE, 96),
            Self::Week => (90 * MINUTE, 112),
            Self::Month => (6 * HOUR, 120),
        }
    }
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "ClusterLoadPick")]
struct Pick {
    cluster: Id,
    period: Period,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "ClusterLoad")]
struct Load {
    from: DateTime<Utc>,
    to: DateTime<Utc>,
    points: Vec<Point>,
}

#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "ClusterLoadPoint")]
struct Point {
    at: DateTime<Utc>,
    cpu: Option<f64>,
    memory: Option<f64>,
}

pub(crate) fn get() -> FunctionDef {
    function::<Pick, Load>(LOAD)
        .kind(Kind::Get)
        .access(Level::Admin, READ)
        .key("cluster")
        .unowned()
        .handler(|call: Call<Pick>| async move {
            let period = call.params().period;
            let id = call.params().cluster.to_string();
            cluster::Entity::find_by_id(id.as_str())
                .one(call.db())
                .await?
                .ok_or_else(|| KeelError::not_found("keel.error.not_found"))?;
            let to = call.require::<dyn Clock>()?.now();
            let starts = starts(period, to);
            let from = starts.first().copied().unwrap_or(to);
            let rows = kept::Entity::find()
                .filter(kept::Column::ClusterId.eq(id.as_str()))
                .filter(kept::Column::At.gte(from))
                .filter(kept::Column::At.lte(to))
                .order_by_asc(kept::Column::At)
                .all(call.db())
                .await?;
            Ok(Load {
                from,
                to,
                points: averaged(&rows, &starts),
            })
        })
}

fn starts(period: Period, now: DateTime<Utc>) -> Vec<DateTime<Utc>> {
    let (step, count) = period.parts();
    let last = start(now, step);
    (0..count)
        .rev()
        .map(|back| last - TimeDelta::seconds(step) * back)
        .collect()
}

#[derive(Clone, Copy, Default)]
struct Sum {
    total: f64,
    samples: f64,
}

impl Sum {
    fn add(&mut self, mean: Option<f64>, samples: i32) {
        if let Some(mean) = mean {
            self.total += mean * f64::from(samples);
            self.samples += f64::from(samples);
        }
    }

    fn mean(self) -> Option<f64> {
        (self.samples > 0.0).then_some(self.total / self.samples)
    }
}

fn averaged(rows: &[kept::Model], starts: &[DateTime<Utc>]) -> Vec<Point> {
    let mut sums = vec![(Sum::default(), Sum::default()); starts.len()];
    for row in rows {
        let started = starts.partition_point(|start| *start <= row.at);
        let Some((cpu, memory)) = started.checked_sub(1).and_then(|index| sums.get_mut(index))
        else {
            continue;
        };
        cpu.add(row.cpu, row.cpu_samples);
        memory.add(row.memory, row.memory_samples);
    }
    starts
        .iter()
        .zip(sums)
        .map(|(at, (cpu, memory))| Point {
            at: *at,
            cpu: cpu.mean(),
            memory: memory.mean(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str) -> DateTime<Utc> {
        text.parse().expect("a time")
    }

    fn row(time: &str, cpu: Option<f64>, samples: i32) -> kept::Model {
        kept::Model {
            cluster_id: "1".to_owned(),
            at: at(time),
            cpu,
            cpu_samples: samples,
            memory: Some(0.5),
            memory_samples: 1,
        }
    }

    #[test]
    fn a_share_needs_both_numbers_and_never_leaves_its_bounds() {
        for (used, total, expected) in [
            (Some(1.0), Some(4.0), Some(0.25)),
            (Some(5.0), Some(4.0), Some(1.0)),
            (Some(1.0), Some(0.0), None),
            (Some(f64::NAN), Some(4.0), None),
            (Some(1.0), Some(f64::INFINITY), None),
            (None, Some(4.0), None),
            (Some(1.0), None, None),
        ] {
            assert_eq!(share(used, total), expected, "{used:?} {total:?}");
        }
    }

    #[test]
    fn a_mean_counts_every_sample_and_a_missing_one_changes_nothing() {
        assert_eq!(mean(None, 0, None), (None, 0));
        assert_eq!(mean(None, 0, Some(0.5)), (Some(0.5), 1));
        assert_eq!(mean(Some(0.5), 1, Some(0.25)), (Some(0.375), 2));
        assert_eq!(mean(Some(0.25), 3, Some(0.75)), (Some(0.375), 4));
        assert_eq!(mean(Some(0.375), 2, None), (Some(0.375), 2));
    }

    #[test]
    fn every_period_starts_on_its_step_and_holds_at_most_120_points() {
        let now = at("2026-12-25T17:43:21Z");
        for (period, count, first, last) in [
            (
                Period::Hour,
                12,
                "2026-12-25T16:45:00Z",
                "2026-12-25T17:40:00Z",
            ),
            (
                Period::Day,
                96,
                "2026-12-24T17:45:00Z",
                "2026-12-25T17:30:00Z",
            ),
            (
                Period::Week,
                112,
                "2026-12-18T18:00:00Z",
                "2026-12-25T16:30:00Z",
            ),
            (
                Period::Month,
                120,
                "2026-11-25T18:00:00Z",
                "2026-12-25T12:00:00Z",
            ),
        ] {
            let found = starts(period, now);
            assert_eq!(found.len(), count, "{period:?}");
            assert!(found.len() <= 120, "{period:?}");
            assert_eq!(found.first(), Some(&at(first)), "{period:?}");
            assert_eq!(found.last(), Some(&at(last)), "{period:?}");
        }
    }

    #[test]
    fn a_point_is_the_mean_of_its_samples_and_a_gap_stays_a_gap() {
        let starts = [
            at("2026-12-25T17:00:00Z"),
            at("2026-12-25T17:15:00Z"),
            at("2026-12-25T17:30:00Z"),
        ];
        let rows = [
            row("2026-12-25T16:55:00Z", Some(1.0), 5),
            row("2026-12-25T17:00:00Z", Some(0.25), 1),
            row("2026-12-25T17:10:00Z", Some(0.75), 3),
            row("2026-12-25T17:30:00Z", None, 0),
        ];
        let found = averaged(&rows, &starts);
        let shown: Vec<_> = found
            .iter()
            .map(|point| (point.at, point.cpu, point.memory))
            .collect();
        assert_eq!(
            shown,
            [
                (starts[0], Some(0.625), Some(0.5)),
                (starts[1], None, None),
                (starts[2], None, Some(0.5)),
            ]
        );
    }
}
