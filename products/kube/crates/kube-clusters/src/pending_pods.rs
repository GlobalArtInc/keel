use keel::prelude::*;
use keel::sdk::system::Texts;
use keel_kube_client::ownership::Parent;
use keel_kube_client::{Cell, Error, PendingPod, Row, Shape, Wait, WaitState};

use crate::kinds::{OwnColumn, told};
use crate::object_list::{Asked, Cells, Lines, Own, Reads, plain};
use crate::pod_list::{self, Pods};
use crate::snapshots::Line;

pub(crate) const LIST: &str = "kube.pending_pod.list";
pub(crate) const KINDS: &[&str] = &["pod"];
const STATUS: &str = "status";
const REASON: &str = "reason";
const MESSAGE: &str = "message";
const CPU: &str = "cpu";
const MEMORY: &str = "memory";
const OWNER: &str = "owner";
const CREATED_AT: &str = "createdAt";

pub(crate) const COLUMNS: &[OwnColumn] = &[
    told(STATUS, Shape::Text),
    told(REASON, Shape::Text),
    told(MESSAGE, Shape::Text),
    told(CPU, Shape::Number),
    told(MEMORY, Shape::Number),
    told(OWNER, Shape::Text),
];

pub(crate) const READS: Reads = Reads {
    section: LIST,
    kinds: KINDS,
    columns: COLUMNS,
    own: Some(&PendingPods),
};

pub(crate) struct PendingPods;

pub(crate) struct Shown<'l> {
    pub is_unscheduled: bool,
    pub reason: &'l str,
    pub message: Option<&'l str>,
    pub cpu: Option<f64>,
    pub memory: Option<f64>,
}

impl<'l> Shown<'l> {
    pub(crate) fn of(line: &'l Line) -> Self {
        let cell = |key: &str| line.cell(COLUMNS.iter().position(|own| own.key == key)?);
        let text = |key: &str| match cell(key)? {
            Cell::Text(text) => Some(text.as_str()),
            _ => None,
        };
        let number = |key: &str| match cell(key)? {
            Cell::Number(number) => Some(*number),
            _ => None,
        };
        Self {
            is_unscheduled: text(STATUS) == Some(WaitState::Unscheduled.key()),
            reason: text(REASON).unwrap_or_default(),
            message: text(MESSAGE),
            cpu: number(CPU),
            memory: number(MEMORY),
        }
    }
}

#[async_trait]
impl Own for PendingPods {
    async fn lines(&self, asked: Asked<'_>) -> Result<Lines, Error> {
        let found = asked.client.pending_pods(asked.scope, asked.rows).await?;
        let (pods, waits): (Vec<Row>, Vec<Wait>) = found
            .pods
            .into_iter()
            .map(|PendingPod { pod, wait }| (pod, wait))
            .unzip();
        let owners = pod_list::run_owners(asked, &pods).await;
        let lines = pods
            .into_iter()
            .zip(waits)
            .zip(owners)
            .map(|((pod, wait), owner)| Line {
                pause_unread: false,
                kind: asked.entry,
                uid: pod.uid,
                name: pod.name,
                object: pod.object,
                namespace: pod.namespace,
                created_at: pod.created_at,
                cells: cells(wait, owner.as_ref()),
            })
            .collect();
        Ok(Lines {
            lines,
            cut: found.cut,
            closed: found.closed,
        })
    }

    fn column(&self, own: &OwnColumn) -> Option<Column> {
        match own.key {
            STATUS => Some(
                Column::new(STATUS, ColumnType::Status)
                    .sortable()
                    .filter_options(WaitState::ALL.map(WaitState::key))
                    .map(WaitState::ALL.map(|state| (state.key(), tone(state)))),
            ),
            CPU => Some(Column::new(CPU, ColumnType::Text).sortable()),
            MEMORY => Some(Column::new(MEMORY, ColumnType::Bytes).sortable()),
            _ => Some(plain(own)),
        }
    }

    fn search(&self) -> &'static [&'static str] {
        &[STATUS, REASON, MESSAGE, OWNER]
    }

    fn sort(&self) -> (&'static str, SortDir) {
        (CREATED_AT, SortDir::Asc)
    }

    fn dress(&self, cells: &mut Cells, texts: &dyn Texts, lang: &str) {
        Pods.dress(cells, texts, lang);
    }
}

pub(crate) fn cells(wait: Wait, owner: Option<&Parent>) -> Vec<Option<Cell>> {
    vec![
        Some(Cell::Text(wait.state.key().to_owned())),
        Some(Cell::Text(wait.reason)),
        wait.text.map(Cell::Text),
        wait.cpu.map(Cell::Number),
        wait.memory.map(Cell::Number),
        owner.map(|owner| Cell::Text(format!("{} {}", owner.kind, owner.name))),
    ]
}

fn tone(state: WaitState) -> Tone {
    match state {
        WaitState::Unscheduled => Tone::Warning,
        WaitState::Waiting => Tone::Neutral,
        WaitState::Image | WaitState::Failed => Tone::Danger,
    }
}
