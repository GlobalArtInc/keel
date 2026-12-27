use std::collections::BTreeSet;

use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::system::Texts;
use keel_kube_client::account::is_seen_from_namespaces;
use keel_kube_client::catalog::Entry;
use keel_kube_client::{Cell, Error, ListedEvent, Namespace, Scope, Shape};

use crate::api::{CLUSTER_PARAM, NAMESPACES_PARAM};
use crate::kinds::{OwnColumn, Section, told};
use crate::object_list::{ANYWHERE, Asked, Cells, Lines, Listed, Objects, Own, READ, Reader};
use crate::object_page::GET;
use crate::snapshots::Line;
use crate::{namespace_facts, namespaces};

const STATUS: &str = "status";
const REASON: &str = "reason";
const OBJECT: &str = "object";
const NAMESPACE: &str = "namespace";
const MESSAGE: &str = "message";
const COUNT: &str = "count";
const LAST_AT: &str = "lastAt";
const HOME: &str = "home";
const HOME_PLACE: usize = 6;
const NORMAL: &str = "normal";
const WARNING: &str = "warning";
const OPEN: &str = "open";
const OPENED: [(&str, &str); 2] = [("id", "$target"), (CLUSTER_PARAM, "$screen.params.cluster")];
const CUT: &str = "kube.event.cut";
const CUT_WIDE: &str = "kube.event.cut_wide";
const ANY_TYPE: &str = "kube.event.any_type";

pub(crate) const COLUMNS: &[OwnColumn] = &[
    told(STATUS, Shape::Text),
    told(REASON, Shape::Text),
    told(OBJECT, Shape::Text),
    told(MESSAGE, Shape::Text),
    told(COUNT, Shape::Number),
    told(LAST_AT, Shape::Number),
    told(HOME, Shape::Text),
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
            .filter(|event| asked.wanted.keeps(event.home.as_ref()))
            .filter(|event| is_named(event, asked.reading))
            .filter(|event| {
                let is_secret = event.is_about_a_secret();
                is_open(is_secret, event.namespace.as_ref(), asked.secrets)
            })
            .map(|event| line(asked, event))
            .collect();
        Ok(Lines {
            lines,
            cut: found.cut,
            closed: found.closed,
        })
    }

    fn keeps(&self, asked: Asked<'_>, line: &Line) -> bool {
        let namespace = line.namespace.as_ref();
        namespace.is_none_or(|namespace| asked.wanted.covers(namespace))
    }

    fn is_shown(&self, line: &Line, names: &BTreeSet<Namespace>) -> bool {
        let is_named = |name: &str| names.iter().any(|named| named.as_str() == name);
        let is_home = match line.cell(HOME_PLACE) {
            Some(Cell::Text(home)) => is_named(home),
            _ => line.namespace.is_some(),
        };
        is_home
            && line
                .namespace
                .as_ref()
                .is_none_or(|namespace| names.contains(namespace))
    }

    fn column(&self, own: &OwnColumn) -> Option<Column> {
        let kind = match own.key {
            HOME => return None,
            STATUS => {
                return Some(
                    Column::new(STATUS, ColumnType::Status)
                        .sortable()
                        .filter_options([NORMAL, WARNING])
                        .pinned(ANY_TYPE)
                        .map([(NORMAL, Tone::Neutral), (WARNING, Tone::Warning)])
                        .beside(),
                );
            }
            OBJECT => ColumnType::Link,
            COUNT => ColumnType::Number,
            LAST_AT => ColumnType::Datetime,
            _ => ColumnType::Text,
        };
        let column = Column::new(own.key, kind).sortable();
        Some(if own.key == OBJECT {
            column.to(GET, OPENED).primary()
        } else {
            column
        })
    }

    fn search(&self) -> &'static [&'static str] {
        &[STATUS, REASON, OBJECT, NAMESPACE, MESSAGE]
    }

    fn dress(&self, _: &mut Cells, _: &dyn Texts, _: &str) {}

    fn cut(&self, is_wide: bool) -> &'static str {
        if is_wide { CUT_WIDE } else { CUT }
    }

    fn function(&self, section: &'static Section, reader: Reader) -> FunctionDef {
        let mut screen = List::new("kube.event.list.title")
            .continuous()
            .scope([CLUSTER_PARAM, NAMESPACES_PARAM])
            .search(self.search().iter().copied());
        for own in section.columns {
            if own.key == MESSAGE {
                screen = screen.column(
                    Column::new(NAMESPACE, ColumnType::Text)
                        .sortable()
                        .filter_remote(namespaces::OPTIONS)
                        .filter_unless(CLUSTER_PARAM)
                        .pinned(ANYWHERE),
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
                        .params(OPENED)
                        .icon("folder-open")
                        .hidden_if("target == null")
                        .default()
                        .row_only(),
                )
                .row_actions([OPEN])
                .aside(GET, OPENED)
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
            notice: found.notice,
            columns: found.columns,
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

pub(crate) fn is_open(
    is_about_a_secret: bool,
    namespace: Option<&Namespace>,
    secrets: Option<&Scope>,
) -> bool {
    !is_about_a_secret
        || secrets
            .zip(namespace)
            .is_some_and(|(scope, namespace)| scope.covers(namespace))
}

fn is_named(event: &ListedEvent, reading: &Scope) -> bool {
    let is_namespace = event
        .entry
        .is_some_and(|entry| entry.id == namespace_facts::NAMESPACE);
    !is_namespace || reading.keeps(Namespace::parse(&event.name).ok().as_ref())
}

fn line(asked: Asked<'_>, event: ListedEvent) -> Line {
    let text = |text: String| (!text.is_empty()).then_some(Cell::Text(text));
    let status = if event.warning { WARNING } else { NORMAL };
    let about = format!("{} {}", event.kind, event.name);
    let is_seen = |entry: &Entry| {
        entry.namespaced || *asked.permitted == Scope::All || is_seen_from_namespaces(entry)
    };
    let leads = event
        .entry
        .filter(|entry| !event.is_about_a_secret() && is_seen(entry));
    let home = event
        .home
        .filter(|home| event.namespace.as_ref() != Some(home))
        .map(|home| Cell::Text(home.as_str().to_owned()));
    Line {
        pause_unread: false,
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
            home,
        ],
        uid: event.uid,
        name: event.own_name,
        namespace: event.namespace,
        created_at: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_event_about_a_secret_is_shown_only_where_secrets_are() {
        let namespace = |name: &str| Namespace::parse(name).expect("a namespace");
        let shop = Scope::Named(BTreeSet::from([namespace("shop")]));
        for (is_about_a_secret, place, secrets, expected) in [
            (true, Some("shop"), None, false),
            (true, Some("shop"), Some(&Scope::All), true),
            (true, Some("shop"), Some(&shop), true),
            (true, Some("bank"), Some(&shop), false),
            (true, None, Some(&shop), false),
            (false, Some("bank"), None, true),
        ] {
            let place = place.map(namespace);
            let shown = is_open(is_about_a_secret, place.as_ref(), secrets);
            assert_eq!(shown, expected, "{is_about_a_secret} {place:?}");
        }
    }
}
