use std::collections::BTreeMap;
use std::time::Duration;

use keel::prelude::*;
use keel::sdk::system::Texts;
use keel::sdk::tokio;
use keel::sdk::tokio::time::{Instant, timeout};
use keel_kube_client::status::PodStatus;
use keel_kube_client::{Cell, Error, NodeEntry, NodeStatus, NodeUsage, Scope, Shape};

use crate::kinds::{OwnColumn, SECTIONS, told};
use crate::object_list::{Around, Asked, Cells, Lines, Own, Picked, Reads, Tally, plain, table};
use crate::pod_list;
use crate::snapshots::{Line, Sheet};
use crate::workload_page::within;

const STATUS: &str = "status";
const CPU: &str = "cpu";
const CPU_TOTAL: &str = "cpuTotal";
const MEMORY: &str = "memory";
const MEMORY_TOTAL: &str = "memoryTotal";
const NOT_READY: &str = "kube.node.not_ready";
const DECIMAL: &str = "kube.node.decimal";
const GIB_WORD: &str = "keel.unit.gib";
const GIB: f64 = 1_073_741_824.0;
const PODS_PLACE: usize = 8;
const WAIT: Duration = Duration::from_secs(5);

pub(crate) const COLUMNS: &[OwnColumn] = &[
    told(STATUS, Shape::Text),
    told("roles", Shape::Text),
    told("version", Shape::Text),
    told("address", Shape::Text),
    told(CPU, Shape::Number),
    told(CPU_TOTAL, Shape::Number),
    told(MEMORY, Shape::Number),
    told(MEMORY_TOTAL, Shape::Number),
    told("pods", Shape::Number),
];

const CROWD: Reads = Reads {
    section: "kube.node.pods",
    kinds: &["pod"],
    columns: &[],
    own: Some(&Crowd),
};

pub(crate) struct Nodes;

struct Crowd;

#[async_trait]
impl Own for Nodes {
    async fn lines(&self, asked: Asked<'_>) -> Result<Lines, Error> {
        let (found, usage) = tokio::try_join!(asked.client.node_list(asked.rows), async {
            Ok::<_, Error>(usage(asked).await)
        })?;
        let used: BTreeMap<&str, &NodeUsage> = usage
            .iter()
            .map(|used| (used.name.as_str(), used))
            .collect();
        let lines = found
            .nodes
            .into_iter()
            .map(|node| Line {
                pause_unread: false,
                kind: asked.entry,
                cells: cells(&node, used.get(node.name.as_str()).copied()),
                uid: node.uid,
                name: node.name,
                object: node.object,
                namespace: None,
                created_at: node.created_at,
            })
            .collect();
        Ok(Lines {
            lines,
            cut: found.cut,
            closed: Vec::new(),
        })
    }

    fn column(&self, own: &OwnColumn) -> Option<Column> {
        match own.key {
            STATUS => Some(
                Column::new(STATUS, ColumnType::Status)
                    .sortable()
                    .filter_options(NodeStatus::ALL.map(NodeStatus::key))
                    .map(NodeStatus::ALL.map(|status| (status.key(), tone(status))))
                    .beside(),
            ),
            CPU_TOTAL | MEMORY_TOTAL => None,
            CPU | MEMORY => Some(Column::new(own.key, ColumnType::Text).sortable()),
            _ => Some(plain(own)),
        }
    }

    fn search(&self) -> &'static [&'static str] {
        &[STATUS, "roles", "version", "address"]
    }

    fn dress(&self, cells: &mut Cells, texts: &dyn Texts, lang: &str) {
        let mut pair = |used: &str, total: &str| {
            let total = cells.remove(total).and_then(|total| total.as_f64());
            cells.get(used).and_then(Value::as_f64).zip(total)
        };
        let cpu = pair(CPU, CPU_TOTAL)
            .map(|(used, total)| format!("{:.0} / {:.0} m", used * 1000.0, total * 1000.0));
        let memory = pair(MEMORY, MEMORY_TOTAL).map(|(used, total)| {
            let used = decimal(used / GIB, 1, texts, lang);
            format!("{used} / {}", gib(total, texts, lang))
        });
        cells.insert(CPU, json!(cpu));
        cells.insert(MEMORY, json!(memory));
    }

    fn footer(&self, found: &[(usize, &Line)], texts: &dyn Texts, lang: &str) -> Option<String> {
        let unready = NodeStatus::ALL.map(|status| status.is_unready().then(|| status.key()));
        let count = found
            .iter()
            .filter(|(_, node)| {
                matches!(node.cell(0), Some(Cell::Text(status)) if unready.contains(&Some(status.as_str())))
            })
            .count();
        (count > 0).then(|| {
            texts
                .text(lang, NOT_READY, &json!({ "count": count }))
                .unwrap_or_else(|| NOT_READY.to_owned())
        })
    }

    async fn tally(&self, around: Around<'_>) -> Result<Option<Tally>> {
        let Around { db, gate, reader } = around;
        if !matches!(gate.permitted(), Ok(Scope::All)) {
            return Ok(None);
        }
        let Some(pods) = SECTIONS
            .iter()
            .find(|section| section.function == pod_list::LIST)
        else {
            return Ok(None);
        };
        let is_whole = matches!(gate.reading(), Ok(Scope::All));
        let read = async {
            if is_whole {
                let everywhere = Picked::default();
                reader.sheet(db, gate, pods.reads(), &everywhere).await
            } else {
                reader.whole(db, gate, CROWD).await
            }
        };
        let cluster = gate.row().id.as_str();
        let found = match timeout(WAIT, read).await {
            Ok(read) => read?,
            Err(_) => {
                tracing::info!(cluster, "the pods of the nodes are still being read");
                return Ok(None);
            }
        };
        Ok(match found {
            Ok(found) => {
                let sheet = &found.sheet;
                let counts = if is_whole {
                    counted(sheet)
                } else {
                    recounted(sheet)
                };
                counts.map(|counts| Tally {
                    place: PODS_PLACE,
                    counts,
                    among: Scope::All,
                })
            }
            Err(refusal) => {
                tracing::warn!(
                    cluster,
                    reason = refusal.reason(),
                    "the pods of the nodes were not counted"
                );
                None
            }
        })
    }
}

#[async_trait]
impl Own for Crowd {
    async fn lines(&self, asked: Asked<'_>) -> Result<Lines, Error> {
        let table = table(asked).await?;
        let pods = pod_list::nodes(&table).into_iter();
        let counts = crowd(pods.map(|(node, status)| (node, status == Some(PodStatus::Finished))));
        Ok(Lines {
            cut: table.cut || counts.is_none(),
            lines: counts
                .into_iter()
                .flatten()
                .map(|(node, count)| Line {
                    pause_unread: false,
                    kind: asked.entry,
                    uid: String::new(),
                    name: node,
                    object: None,
                    namespace: None,
                    created_at: None,
                    cells: vec![Some(Cell::Number(count as f64))],
                })
                .collect(),
            closed: table.closed,
        })
    }

    fn column(&self, _: &OwnColumn) -> Option<Column> {
        None
    }

    fn search(&self) -> &'static [&'static str] {
        &[]
    }

    fn dress(&self, _: &mut Cells, _: &dyn Texts, _: &str) {}
}

fn counted(pods: &Sheet) -> Option<BTreeMap<String, usize>> {
    if !pods.is_whole() {
        return None;
    }
    crowd(pods.lines.iter().map(|pod| {
        let text = |place: usize| match pod.cell(place) {
            Some(Cell::Text(text)) => Some(text.as_str()),
            _ => None,
        };
        let is_finished = text(pod_list::STATUS_PLACE) == Some(PodStatus::Finished.key());
        (text(pod_list::NODE_PLACE).map(str::to_owned), is_finished)
    }))
}

fn recounted(crowd: &Sheet) -> Option<BTreeMap<String, usize>> {
    crowd.is_whole().then(|| {
        let count = |line: &Line| match line.cell(0) {
            Some(Cell::Number(count)) => *count as usize,
            _ => 0,
        };
        let lines = crowd.lines.iter();
        lines.map(|line| (line.name.clone(), count(line))).collect()
    })
}

fn crowd(pods: impl Iterator<Item = (Option<String>, bool)>) -> Option<BTreeMap<String, usize>> {
    let mut counts = BTreeMap::new();
    let mut is_empty = true;
    for (node, is_finished) in pods {
        is_empty = false;
        if let Some(node) = node {
            *counts.entry(node).or_default() += usize::from(!is_finished);
        }
    }
    (is_empty || !counts.is_empty()).then_some(counts)
}

async fn usage(asked: Asked<'_>) -> Vec<NodeUsage> {
    let until = asked.until.min(Instant::now() + WAIT);
    match within(until, asked.client.node_usage()).await {
        Ok(used) => used.unwrap_or_default(),
        Err(error) => {
            tracing::warn!(cluster = asked.cluster, error = %error, "the load of the nodes was not read");
            Vec::new()
        }
    }
}

fn cells(node: &NodeEntry, used: Option<&NodeUsage>) -> Vec<Option<Cell>> {
    let text = |text: &str| (!text.is_empty()).then(|| Cell::Text(text.to_owned()));
    let bytes = |bytes: i64| Cell::Number(bytes as f64);
    vec![
        text(node.status.key()),
        text(&node.roles.join(", ")),
        text(&node.version),
        node.address.as_deref().and_then(text),
        used.map(|used| used.cpu)
            .filter(|cpu| cpu.is_finite())
            .map(Cell::Number),
        node.cpu.map(Cell::Number),
        used.map(|used| bytes(used.memory)),
        node.memory.map(bytes),
        None,
    ]
}

fn tone(status: NodeStatus) -> Tone {
    match status {
        NodeStatus::Ready => Tone::Success,
        NodeStatus::Cordoned => Tone::Warning,
        NodeStatus::NotReady | NodeStatus::Unknown => Tone::Danger,
    }
}

pub(crate) fn decimal(value: f64, places: usize, texts: &dyn Texts, lang: &str) -> String {
    let text = format!("{value:.places$}");
    match texts.text(lang, DECIMAL, &json!({})) {
        Some(sign) => text.replace('.', &sign),
        None => text,
    }
}

pub(crate) fn gib(bytes: f64, texts: &dyn Texts, lang: &str) -> String {
    let unit = texts
        .text(lang, GIB_WORD, &json!({}))
        .unwrap_or_else(|| GIB_WORD.to_owned());
    format!("{} {unit}", decimal(bytes / GIB, 1, texts, lang))
}

#[cfg(test)]
mod tests {
    use keel_kube_client::catalog;

    use super::*;

    fn pod(status: Option<&str>, node: Option<&str>) -> Line {
        let text = |text: &str| Cell::Text(text.to_owned());
        let mut cells = vec![None; pod_list::COLUMNS.len()];
        cells[pod_list::STATUS_PLACE] = status.map(text);
        cells[pod_list::NODE_PLACE] = node.map(text);
        Line {
            pause_unread: false,
            kind: catalog::by_id("pod").expect("a kind"),
            uid: String::new(),
            name: String::new(),
            object: None,
            namespace: None,
            created_at: None,
            cells,
        }
    }

    #[test]
    fn the_places_of_the_columns_are_the_ones_the_counts_look_at() {
        assert!(SECTIONS.iter().any(|own| own.function == pod_list::LIST));
        assert_eq!(COLUMNS[PODS_PLACE].key, "pods");
        assert_eq!(pod_list::COLUMNS[pod_list::NODE_PLACE].key, "node");
        assert_eq!(pod_list::COLUMNS[pod_list::STATUS_PLACE].key, "status");
        assert_eq!(pod_list::COLUMNS[pod_list::CODE_PLACE].key, "code");
    }

    #[test]
    fn pods_are_counted_only_from_a_whole_list_that_names_the_nodes() {
        let sheet = |pods: Vec<Line>, cut: bool| Sheet::new(pods, cut, Vec::new());
        let pods = || {
            vec![
                pod(Some("running"), Some("one")),
                pod(Some("crashing"), Some("one")),
                pod(Some("finished"), Some("one")),
                pod(Some("finished"), Some("two")),
                pod(Some("starting"), None),
            ]
        };
        let expected = BTreeMap::from([("one".to_owned(), 2), ("two".to_owned(), 0)]);
        assert_eq!(counted(&sheet(pods(), false)), Some(expected));
        assert_eq!(counted(&sheet(pods(), true)), None);
        assert_eq!(counted(&sheet(vec![pod(None, None)], false)), None);
        let empty = counted(&sheet(Vec::new(), false));
        assert_eq!(empty, Some(BTreeMap::new()));
    }
}
