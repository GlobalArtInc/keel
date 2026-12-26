use std::collections::BTreeMap;
use std::time::Duration;

use keel::prelude::*;
use keel::sdk::system::Texts;
use keel::sdk::tokio;
use keel::sdk::tokio::time::Instant;
use keel_kube_client::ownership::{Parent, PodOwners};
use keel_kube_client::status::PodStatus;
use keel_kube_client::{Cell, Column as Printed, Error, Namespace, PodUsage, Row, Shape, Table};

use crate::kinds::{OwnColumn, told};
use crate::object_list::{Asked, Cells, Lines, Own, fitting, plain, table};
use crate::snapshots::Line;
use crate::workload_page::within;

pub(crate) const LIST: &str = "kube.pod.list";
pub(crate) const STATUS_PLACE: usize = 0;
pub(crate) const NODE_PLACE: usize = 3;
const STATUS: &str = "status";
const STATUS_TEXT: &str = "statusText";
const STATUS_WORDS: &str = "kube.pod.status";
const CODE: &str = "code";
pub(crate) const CODE_PLACE: usize = 7;
const CPU: &str = "cpu";
const MEMORY: &str = "memory";
const NOT_READY: &str = "kube.pod.not_ready";
const FAILED: &str = "Failed";
const NODE_LOST: &str = "NodeLost";
const USAGE: Duration = Duration::from_secs(5);

pub(crate) const COLUMNS: &[OwnColumn] = &[
    told(STATUS, Shape::Text),
    told(STATUS_TEXT, Shape::Text),
    told("owner", Shape::Text),
    told("node", Shape::Text),
    told("restarts", Shape::Number),
    told(CPU, Shape::Number),
    told(MEMORY, Shape::Number),
    told(CODE, Shape::Text),
];

pub(crate) struct Pods;

struct Places {
    status: Option<usize>,
    ready: Option<usize>,
    restarts: Option<usize>,
    node: Option<usize>,
}

impl Places {
    fn of(columns: &[Printed]) -> Self {
        let place = |name: &str| columns.iter().position(|sent| sent.name == name);
        Self {
            status: place("Status"),
            ready: place("Ready"),
            restarts: place("Restarts"),
            node: place("Node"),
        }
    }
}

pub(crate) struct Told<'t> {
    pub status: PodStatus,
    pub reason: Option<&'t str>,
    pub code: Option<&'t str>,
    pub restarts: Option<i32>,
}

pub(crate) fn printed(table: &Table) -> Option<Told<'_>> {
    let (pod, places) = (table.rows.first()?, Places::of(&table.columns));
    let cell = |place: Option<usize>| pod.cells.get(place?)?.as_ref();
    let (status, reason) = state(pod, &places)?;
    Some(Told {
        status,
        reason,
        code: match cell(places.status) {
            Some(Cell::Text(code)) => Some(code.as_str()).filter(|code| !code.is_empty()),
            _ => None,
        },
        restarts: match cell(places.restarts).and_then(restarts) {
            Some(Cell::Number(count)) => Some(count as i32),
            _ => None,
        },
    })
}

pub(crate) fn states(table: &Table) -> Vec<Option<PodStatus>> {
    let places = Places::of(&table.columns);
    let status = |pod: &Row| state(pod, &places).map(|(status, _)| status);
    table.rows.iter().map(status).collect()
}

pub(crate) fn nodes(table: &Table) -> Vec<(Option<String>, Option<PodStatus>)> {
    let places = Places::of(&table.columns);
    let node = |pod: &Row| {
        let cell = pod.cells.get(places.node?)?.as_ref()?;
        match fitting(Shape::Text, cell)? {
            Cell::Text(node) => Some(node),
            Cell::Number(_) | Cell::Flag(_) => None,
        }
    };
    let status = |pod: &Row| state(pod, &places).map(|(status, _)| status);
    table
        .rows
        .iter()
        .map(|pod| (node(pod), status(pod)))
        .collect()
}

fn state<'r>(pod: &'r Row, places: &Places) -> Option<(PodStatus, Option<&'r str>)> {
    let text = |place: usize| match pod.cells.get(place)?.as_ref() {
        Some(Cell::Text(text)) => Some(text.as_str()),
        _ => None,
    };
    let place = places.status.filter(|place| *place < pod.cells.len())?;
    let reason = text(place).unwrap_or_default();
    let status = PodStatus::of(reason, places.ready.and_then(text));
    let is_told = match status {
        PodStatus::Failed => reason != FAILED,
        PodStatus::Unknown => reason == NODE_LOST,
        _ => false,
    };
    Some((status, is_told.then_some(reason)))
}

#[async_trait]
impl Own for Pods {
    async fn lines(&self, asked: Asked<'_>) -> Result<Lines, Error> {
        let (table, usage) =
            tokio::try_join!(table(asked), async { Ok::<_, Error>(usage(asked).await) })?;
        let used: BTreeMap<(&str, &str), &PodUsage> = usage
            .iter()
            .map(|used| ((used.namespace.as_str(), used.name.as_str()), used))
            .collect();
        let places = Places::of(&table.columns);
        let (runs, others): (Vec<Row>, Vec<Row>) = table
            .rows
            .into_iter()
            .partition(|pod| pod.owner.as_ref().is_some_and(Parent::is_run));
        let direct = asked.client.pod_owners(asked.scope, &others).await.owners;
        let above = run_owners(asked, &runs).await;
        let lines = others
            .into_iter()
            .zip(direct)
            .chain(runs.into_iter().zip(above))
            .map(|(pod, owner)| {
                let namespace = pod.namespace.as_ref().map_or("", Namespace::as_str);
                let used = used.get(&(namespace, pod.name.as_str())).copied();
                let cells = cells(&pod, owner.as_ref(), &places, used);
                Line {
                    pause_unread: false,
                    kind: asked.entry,
                    uid: pod.uid,
                    name: pod.name,
                    object: pod.object,
                    namespace: pod.namespace,
                    created_at: pod.created_at,
                    cells,
                }
            })
            .collect();
        Ok(Lines {
            lines,
            cut: table.cut,
            closed: table.closed,
        })
    }

    fn column(&self, own: &OwnColumn) -> Option<Column> {
        match own.key {
            STATUS => Some(
                Column::new(STATUS, ColumnType::Status)
                    .sortable()
                    .filter_options(PodStatus::ALL.map(PodStatus::key))
                    .map(PodStatus::ALL.map(|status| (status.key(), tone(status))))
                    .text_from(STATUS_TEXT)
                    .beside(),
            ),
            STATUS_TEXT | CODE => None,
            CPU => Some(Column::new(CPU, ColumnType::Text).sortable()),
            MEMORY => Some(Column::new(MEMORY, ColumnType::Bytes).sortable()),
            _ => Some(plain(own)),
        }
    }

    fn search(&self) -> &'static [&'static str] {
        &["owner", "node", STATUS]
    }

    fn code<'l>(&self, line: &'l Line) -> Option<&'l str> {
        match line.cell(CODE_PLACE)? {
            Cell::Text(code) => Some(code),
            Cell::Number(_) | Cell::Flag(_) => None,
        }
    }

    fn dress(&self, cells: &mut Cells, _: &dyn Texts, _: &str) {
        cells.remove(CODE);
        let cores = cells.get(CPU).and_then(Value::as_f64);
        cells.insert(
            CPU,
            json!(cores.map(|cores| format!("{:.0} m", cores * 1000.0))),
        );
    }

    fn footer(&self, found: &[(usize, &Line)], texts: &dyn Texts, lang: &str) -> Option<String> {
        let unready: Vec<&str> = PodStatus::ALL
            .into_iter()
            .filter(|status| status.is_unready())
            .map(PodStatus::key)
            .collect();
        let count = found
            .iter()
            .filter(|(_, pod)| {
                matches!(pod.cell(0), Some(Cell::Text(status)) if unready.contains(&status.as_str()))
            })
            .count();
        (count > 0).then(|| {
            texts
                .text(lang, NOT_READY, &json!({ "count": count }))
                .unwrap_or_else(|| NOT_READY.to_owned())
        })
    }
}

async fn usage(asked: Asked<'_>) -> Vec<PodUsage> {
    let until = asked.until.min(Instant::now() + USAGE);
    match within(until, asked.client.pod_usage(asked.scope)).await {
        Ok(used) => {
            let load = used.unwrap_or_default();
            if !load.closed.is_empty() {
                let namespaces = load.closed.len();
                tracing::warn!(
                    cluster = asked.cluster,
                    namespaces,
                    "the load of the pods of some namespaces was not read"
                );
            }
            load.pods
        }
        Err(error) => {
            tracing::warn!(cluster = asked.cluster, error = %error, "the load of the pods was not read");
            Vec::new()
        }
    }
}

pub(crate) async fn run_owners(asked: Asked<'_>, runs: &[Row]) -> Vec<Option<Parent>> {
    let read = async { Ok(asked.client.pod_owners(asked.scope, runs).await) };
    let PodOwners { owners, unread } =
        within(asked.until, read)
            .await
            .unwrap_or_else(|error| PodOwners {
                owners: runs.iter().map(|pod| pod.owner.clone()).collect(),
                unread: Some(error),
            });
    if let Some(error) = unread {
        tracing::warn!(cluster = asked.cluster, error = %error, "the owners of the jobs were not read");
    }
    owners
}

fn cells(
    pod: &Row,
    owner: Option<&Parent>,
    places: &Places,
    used: Option<&PodUsage>,
) -> Vec<Option<Cell>> {
    let cell = |place: Option<usize>| pod.cells.get(place?)?.as_ref();
    let (status, told) = state(pod, places).unzip();
    vec![
        status.map(|status| Cell::Text(status.key().to_owned())),
        told.flatten().map(|reason| Cell::Text(reason.to_owned())),
        owner.map(|owner| Cell::Text(format!("{} {}", owner.kind, owner.name))),
        cell(places.node).and_then(|node| fitting(Shape::Text, node)),
        cell(places.restarts).and_then(restarts),
        used.map(|used| used.cpu)
            .filter(|cpu| cpu.is_finite())
            .map(Cell::Number),
        used.map(|used| Cell::Number(used.memory as f64)),
        cell(places.status).and_then(|code| fitting(Shape::Text, code)),
    ]
}

fn restarts(cell: &Cell) -> Option<Cell> {
    match cell {
        Cell::Number(_) => Some(cell.clone()),
        Cell::Text(text) => {
            let count: u32 = text.split_whitespace().next()?.parse().ok()?;
            Some(Cell::Number(f64::from(count)))
        }
        Cell::Flag(_) => None,
    }
}

pub(crate) fn word(status: PodStatus) -> String {
    format!("{STATUS_WORDS}.{}", status.key())
}

pub(crate) fn tone(status: PodStatus) -> Tone {
    match status {
        PodStatus::Running => Tone::Success,
        PodStatus::NotReady | PodStatus::Starting => Tone::Warning,
        PodStatus::Finished | PodStatus::Stopping | PodStatus::Unknown => Tone::Neutral,
        PodStatus::Crashing | PodStatus::OutOfMemory | PodStatus::Image | PodStatus::Failed => {
            Tone::Danger
        }
    }
}
