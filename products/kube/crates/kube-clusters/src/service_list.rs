use keel::prelude::*;
use keel::sdk::system::Texts;
use keel::sdk::tokio;
use keel_kube_client::{Cell, Error, Service, ServicePods, ServicePort, Shape, clean};

use crate::kinds::{OwnColumn, told};
use crate::object_list::{Asked, Cells, Lines, Own, plain};
use crate::snapshots::Line;
use crate::workload_page::within;

const PODS: &str = "pods";
const PODS_TOTAL: &str = "podsTotal";
const PODS_TEXT: &str = "podsText";
const BY_ADDRESS: &str = "byAddress";
const COUNT: &str = "kube.service.count";
const ADDRESSES: &str = "kube.service.addresses";
const TOTAL_PLACE: usize = 4;
const NO_ADDRESS: &str = "None";
const TCP: &str = "TCP";
const MORE: &str = "…";
const CELL_CAP: usize = 512;

pub(crate) const COLUMNS: &[OwnColumn] = &[
    told("type", Shape::Text),
    told("address", Shape::Text),
    told("ports", Shape::Text),
    told(PODS, Shape::Number),
    told(PODS_TOTAL, Shape::Number),
    told(BY_ADDRESS, Shape::Flag),
];

pub(crate) struct Services;

#[async_trait]
impl Own for Services {
    async fn lines(&self, asked: Asked<'_>) -> Result<Lines, Error> {
        let Asked { client, scope, .. } = asked;
        let (found, endpoints) = tokio::try_join!(client.services(scope, asked.rows), async {
            Ok::<_, Error>(within(asked.until, client.endpoints(scope)).await)
        })?;
        let endpoints = endpoints
            .inspect_err(|error| {
                tracing::warn!(cluster = asked.cluster, error = %error, "the pods behind the services were not read");
            })
            .ok();
        let lines = found
            .services
            .into_iter()
            .map(|service| {
                let endpoints = endpoints.as_ref();
                let pods = endpoints.and_then(|found| found.pods(&service));
                let addresses = endpoints.and_then(|found| found.addresses(&service));
                Line {
                    pause_unread: false,
                    kind: asked.entry,
                    cells: cells(&service, pods, addresses),
                    uid: service.uid,
                    name: service.name,
                    object: service.object,
                    namespace: service.namespace,
                    created_at: service.created_at,
                }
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
            PODS => Some(
                Column::new(PODS, ColumnType::Status)
                    .sortable()
                    .map([
                        ("ready", Tone::Success),
                        ("partial", Tone::Warning),
                        ("none", Tone::Warning),
                    ])
                    .text_from(PODS_TEXT),
            ),
            PODS_TOTAL | BY_ADDRESS => None,
            _ => Some(plain(own)),
        }
    }

    fn search(&self) -> &'static [&'static str] {
        &["type", "address", "ports", PODS]
    }

    fn state<'l>(&self, own: &OwnColumn, place: usize, line: &'l Line) -> Option<&'l str> {
        let count = |place: usize| match line.cell(place)? {
            Cell::Number(count) => Some(*count as u64),
            Cell::Text(_) | Cell::Flag(_) => None,
        };
        if own.key != PODS {
            return None;
        }
        Some(state(count(place)?, count(TOTAL_PLACE)?))
    }

    fn dress(&self, cells: &mut Cells, texts: &dyn Texts, lang: &str) {
        let total = cells.remove(PODS_TOTAL).and_then(|total| total.as_u64());
        let is_by_address = cells.remove(BY_ADDRESS) == Some(json!(true));
        let ready = cells.get(PODS).and_then(Value::as_u64);
        let counted = ready.zip(total);
        let said = counted.and_then(|counted| match counted {
            (_, 0) => None,
            (1, 1) => Some("one"),
            (ready, total) if ready == total => Some("many"),
            _ => Some("partial"),
        });
        let words = if is_by_address { ADDRESSES } else { COUNT };
        let said = said.map(|form| {
            let key = format!("{words}.{form}");
            texts
                .text(lang, &key, &json!({ "ready": ready, "total": total }))
                .unwrap_or(key)
        });
        let state = counted.map(|(ready, total)| state(ready, total));
        cells.insert(PODS, json!(state));
        cells.insert(PODS_TEXT, json!(said));
    }
}

fn state(ready: u64, total: u64) -> &'static str {
    match total {
        0 => "none",
        total if ready == total => "ready",
        _ => "partial",
    }
}

fn cells(
    service: &Service,
    pods: Option<ServicePods>,
    addresses: Option<ServicePods>,
) -> Vec<Option<Cell>> {
    let behind = pods.or(addresses);
    let mut ports: Vec<String> = service.ports.iter().map(port).collect();
    if service.cut {
        ports.push(MORE.to_owned());
    }
    let count = |count: usize| Cell::Number(count as f64);
    vec![
        bounded(service.kind.clone()),
        bounded(address(service)),
        bounded(ports.join(", ")),
        behind.map(|behind| count(behind.ready)),
        behind.map(|behind| count(behind.total)),
        Some(Cell::Flag(pods.is_none() && addresses.is_some())),
    ]
}

fn address(service: &Service) -> String {
    if let Some(name) = &service.external_name {
        return name.clone();
    }
    let shown = if service.outside.is_empty() {
        &service.inside
    } else {
        &service.outside
    };
    if shown.is_empty() && service.headless {
        return NO_ADDRESS.to_owned();
    }
    shown.join(", ")
}

fn port(port: &ServicePort) -> String {
    let own = port.port.to_string();
    let target = port.target.as_ref().filter(|target| **target != own);
    let number = match port.node_port {
        Some(node) => format!("{own}:{node}"),
        None => own,
    };
    let protocol = if port.protocol == TCP {
        String::new()
    } else {
        format!("/{}", port.protocol)
    };
    match target {
        Some(target) => format!("{number}{protocol} → {target}"),
        None => format!("{number}{protocol}"),
    }
}

fn bounded(text: String) -> Option<Cell> {
    if text.chars().count() > CELL_CAP {
        return Some(Cell::Text(clean(&text, CELL_CAP - 1) + MORE));
    }
    (!text.is_empty()).then_some(Cell::Text(text))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_total_stands_where_the_search_looks_for_it() {
        assert_eq!(COLUMNS[TOTAL_PLACE].key, PODS_TOTAL);
    }
}
