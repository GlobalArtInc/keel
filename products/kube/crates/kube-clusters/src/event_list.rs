use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::system::Texts;
use keel_kube_client::{Cell, Error, ListedEvent, Scope, Shape};

use crate::api::CLUSTER_PARAM;
use crate::kinds::{OwnColumn, Section, told};
use crate::namespaces;
use crate::object_list::{Asked, Cells, Lines, Listed, Objects, Own, READ, Reader};
use crate::object_page::GET;
use crate::snapshots::Line;
use crate::workload_page::covers;

const STATUS: &str = "status";
const REASON: &str = "reason";
const OBJECT: &str = "object";
const NAMESPACE: &str = "namespace";
const MESSAGE: &str = "message";
const COUNT: &str = "count";
const LAST_AT: &str = "lastAt";
const NORMAL: &str = "normal";
const WARNING: &str = "warning";
const OPEN: &str = "open";

pub(crate) const COLUMNS: &[OwnColumn] = &[
    told(STATUS, Shape::Text),
    told(REASON, Shape::Text),
    told(OBJECT, Shape::Text),
    told(MESSAGE, Shape::Text),
    told(COUNT, Shape::Number),
    told(LAST_AT, Shape::Number),
];

pub(crate) struct Events;

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "KubeEventRow",
    rename_all = "camelCase"
)]
struct EventRow {
    id: String,
    status: Option<String>,
    reason: Option<String>,
    object: Option<String>,
    namespace: Option<String>,
    message: Option<String>,
    count: Option<i64>,
    last_at: Option<DateTime<Utc>>,
    target: Option<String>,
}

struct Rows(Objects);

#[async_trait]
impl Own for Events {
    async fn lines(&self, asked: Asked<'_>) -> Result<Lines, Error> {
        let found = asked.client.event_list(asked.scope, asked.rows).await?;
        let lines = found
            .events
            .into_iter()
            .filter(|event| is_open(event, asked.secrets))
            .map(|event| line(asked, event))
            .collect();
        Ok((lines, found.cut))
    }

    fn column(&self, own: &OwnColumn) -> Option<Column> {
        let kind = match own.key {
            STATUS => {
                return Some(
                    Column::new(STATUS, ColumnType::Status)
                        .sortable()
                        .filter_options([NORMAL, WARNING])
                        .map([(NORMAL, Tone::Neutral), (WARNING, Tone::Warning)]),
                );
            }
            COUNT => ColumnType::Number,
            LAST_AT => ColumnType::Datetime,
            _ => ColumnType::Text,
        };
        let column = Column::new(own.key, kind).sortable();
        Some(if own.key == OBJECT {
            column.primary()
        } else {
            column
        })
    }

    fn search(&self) -> &'static [&'static str] {
        &[REASON, OBJECT, NAMESPACE, MESSAGE]
    }

    fn dress(&self, _: &mut Cells, _: &dyn Texts, _: &str) {}

    fn function(&self, section: &'static Section, reader: Reader) -> FunctionDef {
        let mut screen = List::new("kube.event.list.title")
            .scope([CLUSTER_PARAM])
            .search(self.search().iter().copied());
        for own in section.columns {
            if own.key == MESSAGE {
                screen = screen.column(
                    Column::new(NAMESPACE, ColumnType::Text)
                        .sortable()
                        .filter_remote(namespaces::OPTIONS),
                );
            }
            if let Some(column) = self.column(own) {
                screen = screen.column(column);
            }
        }
        function::<ListQuery, Page<EventRow>>(section.function)
            .kind(Kind::List)
            .access(Level::Admin, READ)
            .unowned()
            .ui(screen
                .action(
                    Action::new(OPEN, ActionRole::Child)
                        .screen(GET)
                        .params([("id", "$target"), (CLUSTER_PARAM, "$screen.params.cluster")])
                        .icon("folder-open")
                        .hidden_if("target == null")
                        .default()
                        .row_only(),
                )
                .row_actions([OPEN])
                .empty("kube.event.empty", None)
                .invalidate_on(["kube.object.*", "kube.workload.*", "kube.cluster.*"]))
            .default_sort(LAST_AT, SortDir::Desc)
            .source(Rows(Objects { section, reader }))
    }
}

#[async_trait]
impl ListSource for Rows {
    type Row = EventRow;

    async fn fetch(&self, call: &Call<ListQuery>, spec: &ListSpec) -> Result<Page<EventRow>> {
        let found = self.0.fetch(call, spec).await?;
        Ok(Page {
            data: found.data.into_iter().map(EventRow::of).collect(),
            total: found.total,
            totals: found.totals,
            heading: found.heading,
            notes: found.notes,
            footer: found.footer,
        })
    }
}

impl EventRow {
    fn of(row: Listed) -> Self {
        let text = |key: &str| {
            row.cells
                .get(key)
                .and_then(Value::as_str)
                .map(str::to_owned)
        };
        let number = |key: &str| row.cells.get(key).and_then(Value::as_i64);
        Self {
            status: text(STATUS),
            reason: text(REASON),
            object: text(OBJECT),
            message: text(MESSAGE),
            count: number(COUNT),
            last_at: number(LAST_AT).and_then(DateTime::from_timestamp_millis),
            id: row.id,
            namespace: row.namespace,
            target: row.object,
        }
    }
}

fn is_open(event: &ListedEvent, secrets: Option<&Scope>) -> bool {
    if !event.is_about_a_secret() {
        return true;
    }
    secrets
        .zip(event.namespace.as_ref())
        .is_some_and(|(scope, namespace)| covers(scope, namespace))
}

fn line(asked: Asked<'_>, event: ListedEvent) -> Line {
    let text = |text: String| (!text.is_empty()).then_some(Cell::Text(text));
    let status = if event.warning { WARNING } else { NORMAL };
    let about = format!("{} {}", event.kind, event.name);
    let leads = event.entry.filter(|_| !event.is_about_a_secret());
    Line {
        kind: leads.unwrap_or(asked.entry),
        object: event.object.filter(|_| leads.is_some()),
        cells: vec![
            text(status.to_owned()),
            text(event.reason),
            text(about.trim().to_owned()),
            text(event.text),
            Some(Cell::Number(f64::from(event.count))),
            event
                .last_at
                .map(|at| Cell::Number(at.timestamp_millis() as f64)),
        ],
        uid: event.uid,
        name: event.own_name,
        namespace: event.namespace,
        created_at: None,
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use keel_kube_client::{Namespace, catalog};

    use super::*;

    #[test]
    fn an_event_about_a_secret_is_shown_only_where_secrets_are() {
        let namespace = |name: &str| Namespace::parse(name).expect("a namespace");
        let event = |kind: &'static str, place: Option<&str>| ListedEvent {
            uid: "u".to_owned(),
            own_name: "e".to_owned(),
            warning: false,
            reason: String::new(),
            text: String::new(),
            count: 1,
            last_at: None,
            kind: kind.to_owned(),
            entry: catalog::by_kind("", kind),
            name: "key".to_owned(),
            object: None,
            namespace: place.map(namespace),
        };
        let shop = Scope::Named(BTreeSet::from([namespace("shop")]));
        for (kind, place, secrets, expected) in [
            ("Secret", Some("shop"), None, false),
            ("Secret", Some("shop"), Some(&Scope::All), true),
            ("Secret", Some("shop"), Some(&shop), true),
            ("Secret", Some("bank"), Some(&shop), false),
            ("Secret", None, Some(&shop), false),
            ("Pod", Some("bank"), None, true),
        ] {
            let shown = is_open(&event(kind, place), secrets);
            assert_eq!(shown, expected, "{kind} {place:?}");
        }
    }
}
