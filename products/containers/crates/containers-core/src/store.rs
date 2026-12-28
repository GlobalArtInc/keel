use std::collections::{BTreeMap, BTreeSet};

use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Datelike, Timelike, Utc};
use keel::sdk::sea_orm::sea_query::{Expr, OnConflict};
use keel::sdk::sea_orm::{
    ActiveModelTrait, ColumnTrait, EntityTrait, IntoActiveModel, QueryFilter, TransactionTrait,
};
use keel_containers_servers::api::{Fault, Servers, Settled};

use crate::clean::INNER;
use crate::entity::{Names, Reasons, container, image, network, volume};
use crate::read::{Load, Reading};
use crate::wire::{self, Port, Problem, Record};
use crate::words::Reason;

pub(crate) const UNKNOWN: &str = "unknown";
pub(crate) const RUNNING: &str = "running";
pub(crate) const RESTARTING: &str = "restarting";
const STOPPED: &str = "stopped";
const FAILED: &str = "failed";
const CREATED: &str = "created";
const VIOLATES: &str = "violates";
const VIOLATOR: &str = "violator";
const OWN: &str = "own";
const NO_NAME: &str = "<none>";
pub(crate) const PROJECT: &str = "com.docker.compose.project";
pub(crate) const SERVICE: &str = "com.docker.compose.service";
const USUAL_ENDINGS: [i64; 3] = [0, 137, 143];
pub(crate) const HEALTH: [&str; 3] = ["starting", "healthy", "unhealthy"];
const WANTS: [&str; 2] = [RUNNING, STOPPED];
const FIRST_YEAR: i32 = 1970;
const BATCH: usize = 500;
const NO_DATABASE: &str = "keel.error.service_missing";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "ContainersChanged")]
pub(crate) struct Changed {
    pub(crate) server: bool,
    pub(crate) container: bool,
    pub(crate) image: bool,
    pub(crate) volume: bool,
    pub(crate) network: bool,
}

impl Changed {
    pub(crate) fn any(self) -> bool {
        self != Self::default()
    }
}

type Called<'a> = BTreeMap<&'a str, &'a str>;
type Users<'a> = (&'a BTreeSet<&'a str>, &'a Called<'a>);

pub(crate) async fn begin(db: &Db) -> Result<Db> {
    let transaction = db
        .connection()
        .ok_or_else(|| KeelError::internal(NO_DATABASE).param("service", "database"))?
        .begin()
        .await?;
    Ok(Db::from_transaction(transaction))
}

pub(crate) async fn commit(tx: Db) -> Result<()> {
    let transaction = tx
        .into_transaction()
        .ok()
        .flatten()
        .ok_or_else(|| KeelError::internal(NO_DATABASE).param("service", "transaction"))?;
    Ok(transaction.commit().await?)
}

pub(crate) async fn write(
    db: &Db,
    servers: &dyn Servers,
    server: &str,
    outcome: std::result::Result<Reading, Fault>,
    now: DateTime<Utc>,
) -> Result<Changed> {
    let tx = begin(db).await?;
    let settled = servers.settle(&tx, server, now).await?;
    if !settled.open {
        let changed = closed(&tx, server, settled, now).await?;
        commit(tx).await?;
        return Ok(changed);
    }
    let changed = match outcome {
        Ok(reading) => {
            reading.losses.report(server);
            filled(&tx, servers, server, reading, now).await?
        }
        Err(fault) => {
            let failed = servers.failed(&tx, server, &fault, now).await?;
            Changed {
                server: failed.changed,
                container: failed.settled && forget(&tx, server, now).await?,
                ..Changed::default()
            }
        }
    };
    commit(tx).await?;
    Ok(Changed {
        server: changed.server || settled.changed,
        ..changed
    })
}

pub(crate) async fn settle(
    db: &Db,
    servers: &dyn Servers,
    server: &str,
    now: DateTime<Utc>,
) -> Result<(bool, Changed)> {
    let tx = begin(db).await?;
    let settled = servers.settle(&tx, server, now).await?;
    let changed = if settled.open {
        Changed {
            server: settled.changed,
            ..Changed::default()
        }
    } else {
        closed(&tx, server, settled, now).await?
    };
    commit(tx).await?;
    Ok((settled.open, changed))
}

async fn closed(tx: &Db, server: &str, settled: Settled, now: DateTime<Utc>) -> Result<Changed> {
    Ok(Changed {
        server: settled.changed,
        container: settled.changed && forget(tx, server, now).await?,
        ..Changed::default()
    })
}

async fn filled(
    tx: &Db,
    servers: &dyn Servers,
    server: &str,
    reading: Reading,
    now: DateTime<Utc>,
) -> Result<Changed> {
    let sizes = reading.usage.as_ref().map(|usage| &usage.volumes);
    let previous: BTreeSet<&str> = reading
        .listing
        .containers
        .iter()
        .filter(|one| one.is_previous)
        .map(|one| one.name.as_str())
        .collect();
    let called = called(&reading.listing.containers);
    let nobody = BTreeSet::new();
    Ok(Changed {
        container: containers(tx, server, &reading, &called, now).await?,
        image: match &reading.images {
            Some(found) => images(tx, server, found, &(&previous, &called), now).await?,
            None => false,
        },
        volume: match &reading.volumes {
            Some(found) => volumes(tx, server, found, sizes, &(&nobody, &called), now).await?,
            None => false,
        },
        network: match &reading.networks {
            Some(found) => networks(tx, server, found, &(&nobody, &called), now).await?,
            None => false,
        },
        server: servers.answered(tx, server, reading.seen, now).await?,
    })
}

async fn forget(tx: &Db, server: &str, now: DateTime<Utc>) -> Result<bool> {
    let updated = container::Entity::update_many()
        .col_expr(container::Column::Status, Expr::value(UNKNOWN))
        .col_expr(container::Column::Cpu, Expr::value(Option::<f32>::None))
        .col_expr(
            container::Column::MemoryUsed,
            Expr::value(Option::<i64>::None),
        )
        .col_expr(container::Column::UpdatedAt, Expr::value(now))
        .filter(container::Column::ServerId.eq(server))
        .filter(container::Column::Status.ne(UNKNOWN))
        .exec(tx)
        .await?;
    Ok(updated.rows_affected > 0)
}

async fn containers(
    tx: &Db,
    server: &str,
    reading: &Reading,
    called: &Called<'_>,
    now: DateTime<Utc>,
) -> Result<bool> {
    let mut stored: BTreeMap<String, container::Model> = container::Entity::find()
        .filter(container::Column::ServerId.eq(server))
        .all(tx)
        .await?
        .into_iter()
        .map(|row| (row.name.clone(), row))
        .collect();
    let refuses_shared = !reading.engine.accepts_shared_ids;
    let mut names = BTreeSet::new();
    let mut found = Vec::new();
    for one in &reading.listing.containers {
        let Some(name) = called.get(one.name.as_str()).copied() else {
            continue;
        };
        if names.insert(name) {
            let old = stored.remove(name);
            let load = reading.load.get(&one.id).copied();
            let mut row = running_row(server, one, refuses_shared, load, old.as_ref(), now);
            name.clone_into(&mut row.name);
            found.push((old, row));
        }
    }
    for record in &reading.listing.missing {
        if names.insert(record.name.as_str()) {
            let old = stored.remove(&record.name);
            let row = missing_row(server, record, old.as_ref(), now);
            found.push((old, row));
        }
    }
    let mut changed = !stored.is_empty();
    let mut problems = reading.problems.as_deref().map(problems_by_number);
    let mut rows = Vec::with_capacity(found.len());
    for (old, mut row) in found {
        row.problems = problems_of(problems.as_mut(), row.number, old.as_ref());
        let same = old.as_ref().is_some_and(|old| shown(old) == shown(&row));
        row.updated_at = old.filter(|_| same).map_or(now, |old| old.updated_at);
        changed |= !same;
        rows.push(row.into_active_model());
    }
    let gone: Vec<String> = stored.into_values().map(|row| row.id).collect();
    for ids in gone.chunks(BATCH) {
        container::Entity::delete_many()
            .filter(container::Column::Id.is_in(ids.iter().map(String::as_str)))
            .exec(tx)
            .await?;
    }
    put(
        tx,
        rows,
        container::Column::Id,
        &[
            container::Column::EngineId,
            container::Column::Project,
            container::Column::Service,
            container::Column::Image,
            container::Column::Digest,
            container::Column::Kind,
            container::Column::SharedIds,
            container::Column::Reasons,
            container::Column::Status,
            container::Column::Health,
            container::Column::ExitCode,
            container::Column::Want,
            container::Column::Cpu,
            container::Column::MemoryUsed,
            container::Column::MemoryLimit,
            container::Column::Ports,
            container::Column::Address,
            container::Column::StartedAt,
            container::Column::SeenAt,
            container::Column::UpdatedAt,
            container::Column::Running,
            container::Column::Number,
            container::Column::HasPrevious,
            container::Column::Problems,
        ],
    )
    .await?;
    Ok(changed)
}

fn called(containers: &[wire::Container]) -> Called<'_> {
    let current = || containers.iter().filter(|one| !one.is_previous);
    let own_name = |one: &wire::Container| match &one.record {
        Some(record) => record.name.clone(),
        None => one.name.clone(),
    };
    let mut wanted: BTreeMap<String, usize> = BTreeMap::new();
    for one in current() {
        *wanted.entry(own_name(one)).or_default() += 1;
    }
    let mut called = Called::new();
    for one in current() {
        let name = match &one.record {
            Some(record) if wanted.get(&record.name) == Some(&1) => &record.name,
            _ => &one.name,
        };
        called.entry(&one.name).or_insert(name);
    }
    called
}

fn problems_by_number(found: &[Problem]) -> BTreeMap<i64, Vec<Reason>> {
    let mut problems: BTreeMap<i64, Vec<Reason>> = BTreeMap::new();
    for problem in found {
        let Some(number) = problem.container else {
            continue;
        };
        let own = problems.entry(number).or_default();
        if own.len() < INNER {
            own.push(Reason {
                key: problem.failure.key.clone(),
                params: problem.failure.params.clone(),
            });
        }
    }
    problems
}

fn problems_of(
    found: Option<&mut BTreeMap<i64, Vec<Reason>>>,
    number: Option<i64>,
    old: Option<&container::Model>,
) -> Reasons {
    let Some(found) = found else {
        return old.map_or_else(|| Reasons(Vec::new()), |old| old.problems.clone());
    };
    let own = number.and_then(|number| found.remove(&number));
    Reasons(own.unwrap_or_default())
}

fn shown(row: &container::Model) -> container::Model {
    container::Model {
        cpu: None,
        memory_used: None,
        seen_at: None,
        updated_at: row.created_at,
        ..row.clone()
    }
}

fn running_row(
    server: &str,
    one: &wire::Container,
    refuses_shared: bool,
    load: Option<Load>,
    old: Option<&container::Model>,
    now: DateTime<Utc>,
) -> container::Model {
    let record = one.record.as_ref();
    let want = record.map(|record| record.want.as_str());
    let former = old.filter(|_| one.running);
    let label = |name: &str| {
        one.labels
            .get(name)
            .filter(|text| !text.is_empty())
            .cloned()
    };
    container::Model {
        id: id_of(old.map(|old| &old.id)),
        server_id: server.to_owned(),
        engine_id: Some(one.id.clone()),
        name: one.name.clone(),
        project: match record {
            Some(record) => record.stack.clone(),
            None => label(PROJECT),
        },
        service: match record {
            Some(record) => record.service.clone(),
            None => label(SERVICE),
        },
        image: short(record.map_or(one.image.as_str(), |record| record.reference.as_str()))
            .to_owned(),
        digest: record.map(|record| record.image.clone()),
        kind: one.kind.clone(),
        shared_ids: one.shares_ids && refuses_shared,
        reasons: Reasons(one.reasons.clone()),
        status: status_of(one, want).to_owned(),
        health: one
            .health
            .clone()
            .filter(|health| HEALTH.contains(&health.as_str())),
        exit_code: (!one.running)
            .then(|| i32::try_from(one.exit_code).ok())
            .flatten(),
        want: want.filter(|want| WANTS.contains(want)).map(str::to_owned),
        spec: old.and_then(|old| old.spec.clone()),
        cpu: load.map_or_else(|| former.and_then(|old| old.cpu), |load| load.cpu),
        memory_used: load.map_or_else(
            || former.and_then(|old| old.memory_used),
            |load| load.memory,
        ),
        memory_limit: load.map_or_else(
            || former.and_then(|old| old.memory_limit),
            |load| load.limit,
        ),
        ports: json!(one.ports.iter().collect::<BTreeSet<_>>()),
        address: address_of(&one.ports),
        update_tag: old.and_then(|old| old.update_tag.clone()),
        started_at: moment(&one.started_at),
        seen_at: Some(now),
        created_at: old.map_or(now, |old| old.created_at),
        updated_at: now,
        running: one.running,
        number: record.map(|record| record.number),
        has_previous: record.is_some_and(|record| record.has_previous),
        problems: Reasons(Vec::new()),
    }
}

fn missing_row(
    server: &str,
    record: &Record,
    old: Option<&container::Model>,
    now: DateTime<Utc>,
) -> container::Model {
    container::Model {
        id: id_of(old.map(|old| &old.id)),
        server_id: server.to_owned(),
        engine_id: None,
        name: record.name.clone(),
        project: record.stack.clone(),
        service: record.service.clone(),
        image: short(&record.reference).to_owned(),
        digest: Some(record.image.clone()),
        kind: OWN.to_owned(),
        shared_ids: false,
        reasons: Reasons(Vec::new()),
        status: FAILED.to_owned(),
        health: None,
        exit_code: None,
        want: Some(record.want.clone()).filter(|want| WANTS.contains(&want.as_str())),
        spec: old.and_then(|old| old.spec.clone()),
        cpu: None,
        memory_used: None,
        memory_limit: None,
        ports: json!([]),
        address: None,
        update_tag: old.and_then(|old| old.update_tag.clone()),
        started_at: None,
        seen_at: Some(now),
        created_at: old.map_or(now, |old| old.created_at),
        updated_at: now,
        running: false,
        number: Some(record.number),
        has_previous: record.has_previous,
        problems: Reasons(Vec::new()),
    }
}

fn status_of(one: &wire::Container, want: Option<&str>) -> &'static str {
    if one.kind == VIOLATOR {
        return VIOLATES;
    }
    match one.status.as_str() {
        "running" => RUNNING,
        RESTARTING => RESTARTING,
        "paused" => "paused",
        "created" | "configured" | "initialized" => CREATED,
        "exited" | "stopped" | "removing" | "stopping" => {
            if want == Some(STOPPED) || USUAL_ENDINGS.contains(&one.exit_code) {
                STOPPED
            } else {
                FAILED
            }
        }
        "dead" => FAILED,
        _ => UNKNOWN,
    }
}

fn address_of(ports: &[Port]) -> Option<String> {
    let places: BTreeSet<String> = ports
        .iter()
        .map(|port| {
            let address = if port.address.is_empty() {
                "0.0.0.0"
            } else {
                port.address.as_str()
            };
            if address.contains(':') {
                format!("[{address}]:{}", port.server_port)
            } else {
                format!("{address}:{}", port.server_port)
            }
        })
        .collect();
    (!places.is_empty()).then(|| places.into_iter().collect::<Vec<_>>().join(", "))
}

fn moment(text: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(text)
        .ok()
        .and_then(|moment| moment.with_timezone(&Utc).with_nanosecond(0))
        .filter(|moment| moment.year() > FIRST_YEAR)
}

fn short(image: &str) -> &str {
    let rest = image.strip_prefix("docker.io/").unwrap_or(image);
    rest.strip_prefix("library/")
        .filter(|_| rest.len() < image.len())
        .unwrap_or(rest)
}

fn id_of(old: Option<&String>) -> String {
    old.map_or_else(|| Id::generate().to_string(), Clone::clone)
}

fn users(used_by: &[String], (left_out, called): &Users<'_>) -> Names {
    let named: BTreeSet<&str> = used_by
        .iter()
        .map(String::as_str)
        .filter(|name| !left_out.contains(name))
        .map(|name| called.get(name).copied().unwrap_or(name))
        .collect();
    Names(named.into_iter().map(str::to_owned).collect())
}

async fn images(
    tx: &Db,
    server: &str,
    found: &[wire::Image],
    known: &Users<'_>,
    now: DateTime<Utc>,
) -> Result<bool> {
    type Key = (String, String, Option<String>);
    let mut stored: BTreeMap<Key, image::Model> = image::Entity::find()
        .filter(image::Column::ServerId.eq(server))
        .all(tx)
        .await?
        .into_iter()
        .map(|row| {
            (
                (
                    row.engine_id.clone(),
                    row.repository.clone(),
                    row.tag.clone(),
                ),
                row,
            )
        })
        .collect();
    let mut named = BTreeMap::new();
    for one in found {
        for (repository, tag) in names_of(one) {
            named
                .entry((one.id.clone(), repository, tag))
                .or_insert(one);
        }
    }
    let mut changed = false;
    let mut rows = Vec::with_capacity(named.len());
    for (key, one) in named {
        let old = stored.remove(&key);
        let used_by = users(&one.used_by, known);
        let state = match (one.used_by.is_empty(), used_by.0.is_empty()) {
            (true, _) => "unused",
            (false, true) => "kept",
            (false, false) => "used",
        };
        let row = image::Model {
            id: id_of(old.as_ref().map(|old| &old.id)),
            server_id: server.to_owned(),
            engine_id: key.0,
            repository: key.1,
            tag: key.2,
            digest: one
                .digests
                .first()
                .and_then(|text| text.split_once('@'))
                .map(|(_, digest)| digest.to_owned()),
            size: one.size,
            state: state.to_owned(),
            used_by,
            update_tag: old.as_ref().and_then(|old| old.update_tag.clone()),
            seen_at: now,
        };
        changed |= old.is_none_or(|old| {
            image::Model {
                seen_at: now,
                ..old
            } != row
        });
        rows.push(row.into_active_model());
    }
    changed |= !stored.is_empty();
    let gone: Vec<String> = stored.into_values().map(|row| row.id).collect();
    for ids in gone.chunks(BATCH) {
        image::Entity::delete_many()
            .filter(image::Column::Id.is_in(ids.iter().map(String::as_str)))
            .exec(tx)
            .await?;
    }
    put(
        tx,
        rows,
        image::Column::Id,
        &[
            image::Column::Digest,
            image::Column::Size,
            image::Column::State,
            image::Column::UsedBy,
            image::Column::SeenAt,
        ],
    )
    .await?;
    Ok(changed)
}

fn names_of(one: &wire::Image) -> Vec<(String, Option<String>)> {
    let tagged: Vec<_> = one
        .tags
        .iter()
        .filter(|name| !name.contains(NO_NAME))
        .map(|name| match name.rsplit_once(':') {
            Some((repository, tag)) if !tag.contains('/') => {
                (short(repository).to_owned(), Some(tag.to_owned()))
            }
            _ => (short(name).to_owned(), None),
        })
        .collect();
    if !tagged.is_empty() {
        return tagged;
    }
    let repository = one
        .digests
        .iter()
        .filter_map(|name| name.split_once('@'))
        .map(|(repository, _)| repository)
        .find(|repository| *repository != NO_NAME);
    vec![(short(repository.unwrap_or_default()).to_owned(), None)]
}

async fn volumes(
    tx: &Db,
    server: &str,
    found: &[wire::Volume],
    sizes: Option<&BTreeMap<String, i64>>,
    known: &Users<'_>,
    now: DateTime<Utc>,
) -> Result<bool> {
    let mut stored: BTreeMap<String, volume::Model> = volume::Entity::find()
        .filter(volume::Column::ServerId.eq(server))
        .all(tx)
        .await?
        .into_iter()
        .map(|row| (row.name.clone(), row))
        .collect();
    let mut named: BTreeMap<&str, &wire::Volume> = BTreeMap::new();
    for one in found {
        named.entry(&one.name).or_insert(one);
    }
    let mut changed = false;
    let mut rows = Vec::with_capacity(named.len());
    for (name, one) in named {
        let old = stored.remove(name);
        let row = volume::Model {
            id: id_of(old.as_ref().map(|old| &old.id)),
            server_id: server.to_owned(),
            name: name.to_owned(),
            driver: one.driver.clone(),
            size: match sizes {
                Some(sizes) => sizes.get(name).copied().filter(|size| *size >= 0),
                None => old.as_ref().and_then(|old| old.size),
            },
            own: one.is_ours,
            used_by: users(&one.used_by, known),
            seen_at: now,
        };
        changed |= old.is_none_or(|old| {
            volume::Model {
                seen_at: now,
                size: row.size,
                ..old
            } != row
        });
        rows.push(row.into_active_model());
    }
    changed |= !stored.is_empty();
    let gone: Vec<String> = stored.into_values().map(|row| row.id).collect();
    for ids in gone.chunks(BATCH) {
        volume::Entity::delete_many()
            .filter(volume::Column::Id.is_in(ids.iter().map(String::as_str)))
            .exec(tx)
            .await?;
    }
    put(
        tx,
        rows,
        volume::Column::Id,
        &[
            volume::Column::Driver,
            volume::Column::Size,
            volume::Column::Own,
            volume::Column::UsedBy,
            volume::Column::SeenAt,
        ],
    )
    .await?;
    Ok(changed)
}

async fn networks(
    tx: &Db,
    server: &str,
    found: &[wire::Network],
    known: &Users<'_>,
    now: DateTime<Utc>,
) -> Result<bool> {
    let mut stored: BTreeMap<String, network::Model> = network::Entity::find()
        .filter(network::Column::ServerId.eq(server))
        .all(tx)
        .await?
        .into_iter()
        .map(|row| (row.engine_id.clone(), row))
        .collect();
    let mut numbered: BTreeMap<&str, &wire::Network> = BTreeMap::new();
    for one in found {
        numbered.entry(&one.id).or_insert(one);
    }
    let mut changed = false;
    let mut rows = Vec::with_capacity(numbered.len());
    for (id, one) in numbered {
        let old = stored.remove(id);
        let row = network::Model {
            id: id_of(old.as_ref().map(|old| &old.id)),
            server_id: server.to_owned(),
            engine_id: id.to_owned(),
            name: one.name.clone(),
            driver: one.driver.clone(),
            subnet: old.as_ref().and_then(|old| old.subnet.clone()),
            own: one.is_ours,
            used_by: users(&one.used_by, known),
            seen_at: now,
        };
        changed |= old.is_none_or(|old| {
            network::Model {
                seen_at: now,
                ..old
            } != row
        });
        rows.push(row.into_active_model());
    }
    changed |= !stored.is_empty();
    let gone: Vec<String> = stored.into_values().map(|row| row.id).collect();
    for ids in gone.chunks(BATCH) {
        network::Entity::delete_many()
            .filter(network::Column::Id.is_in(ids.iter().map(String::as_str)))
            .exec(tx)
            .await?;
    }
    put(
        tx,
        rows,
        network::Column::Id,
        &[
            network::Column::Name,
            network::Column::Driver,
            network::Column::Own,
            network::Column::UsedBy,
            network::Column::SeenAt,
        ],
    )
    .await?;
    Ok(changed)
}

async fn put<A>(
    tx: &Db,
    rows: Vec<A>,
    key: <A::Entity as EntityTrait>::Column,
    changing: &[<A::Entity as EntityTrait>::Column],
) -> Result<()>
where
    A: ActiveModelTrait + Send,
    <A::Entity as EntityTrait>::Model: IntoActiveModel<A>,
{
    let mut rows = rows.into_iter();
    loop {
        let batch: Vec<A> = rows.by_ref().take(BATCH).collect();
        if batch.is_empty() {
            return Ok(());
        }
        <A::Entity as EntityTrait>::insert_many(batch)
            .on_conflict(
                OnConflict::column(key)
                    .update_columns(changing.iter().copied())
                    .to_owned(),
            )
            .exec_without_returning(tx)
            .await?;
    }
}

#[cfg(test)]
mod tests {
    use keel::sdk::serde_json;

    use super::*;

    #[test]
    fn names_of_the_public_hub_are_shortened_and_the_others_are_not() {
        assert_eq!(short("docker.io/library/nginx:1.29"), "nginx:1.29");
        assert_eq!(short("docker.io/grafana/grafana:12"), "grafana/grafana:12");
        assert_eq!(short("library/nginx"), "library/nginx");
        assert_eq!(
            short("registry.example.com/shop"),
            "registry.example.com/shop"
        );
    }

    #[test]
    fn an_address_is_told_once_and_a_sixth_version_in_brackets() {
        let port = |address: &str, server_port| Port {
            address: address.to_owned(),
            server_port,
            container_port: "80/tcp".to_owned(),
        };
        assert_eq!(address_of(&[]), None);
        assert_eq!(
            address_of(&[port("::1", 81), port("", 80), port("", 80)]).as_deref(),
            Some("0.0.0.0:80, [::1]:81")
        );
    }
    #[test]
    fn an_own_container_is_called_as_in_its_record_unless_the_name_is_not_its_alone() {
        let one = |name: &str, record: Option<&str>, is_previous| {
            let record = record.map(|name| {
                json!({
                    "number": 1, "stack": null, "service": null, "name": name, "want": "running",
                    "reference": "docker.io/library/nginx:1", "image": "", "has_previous": false,
                })
            });
            serde_json::from_value::<wire::Container>(json!({
                "id": name, "name": name, "kind": "own", "reasons": [], "shares_ids": false,
                "is_previous": is_previous, "status": "running", "running": true, "health": null,
                "exit_code": 0, "started_at": "", "image": "", "labels": {}, "ports": [],
                "record": record,
            }))
            .expect("a container")
        };
        let containers = [
            one("web-01a", Some("web"), false),
            one("web-01b", Some("web"), true),
            one("db-01a", Some("db"), false),
            one("db", None, false),
        ];
        assert_eq!(
            called(&containers),
            BTreeMap::from([("web-01a", "web"), ("db-01a", "db-01a"), ("db", "db")])
        );
    }
}
