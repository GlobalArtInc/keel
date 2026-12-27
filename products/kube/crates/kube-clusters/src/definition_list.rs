use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::system::Texts;
use keel_kube_client::account::CustomKind;
use keel_kube_client::catalog;
use keel_kube_client::{Cell, Definition, Error, Shape};

use crate::api::CLUSTER_PARAM;
use crate::custom_kinds::is_secret;
use crate::custom_list;
use crate::kinds::{OwnColumn, SECTIONS, Section, told};
use crate::object_create::button_of;
use crate::object_list::{Asked, Cells, Lines, Listed, Objects, Own, READ, Reader, Reads};
use crate::object_place::KIND_PARAM;
use crate::snapshots::Line;

pub(crate) const LIST: &str = "kube.definition.list";
const NAME: &str = "name";
const GROUP: &str = "group";
const VERSION: &str = "version";
const SCOPE: &str = "scope";
const PLURAL: &str = "plural";
const CREATED_AT: &str = "createdAt";
const NAMESPACED: &str = "namespaced";
const WHOLE: &str = "cluster";
const CHOSEN: (&str, &str) = (CLUSTER_PARAM, "$screen.params.cluster");
const OWN_LISTS: [&str; 2] = ["autoscaling.k8s.io", "gateway.networking.k8s.io"];

pub(crate) const COLUMNS: &[OwnColumn] = &[
    told(GROUP, Shape::Text),
    told(VERSION, Shape::Text),
    told(SCOPE, Shape::Text),
    told(PLURAL, Shape::Text),
];
pub(crate) const KINDS: &[&str] = &["definition"];
pub(crate) const READS: Reads = Reads {
    section: LIST,
    kinds: KINDS,
    columns: COLUMNS,
    own: Some(&Definitions),
};

pub(crate) struct Definitions;

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "KubeDefinitionRow",
    rename_all = "camelCase"
)]
struct DefinitionRow {
    id: String,
    name: String,
    group: Option<String>,
    version: Option<String>,
    scope: Option<String>,
    created_at: Option<DateTime<Utc>>,
    custom: Option<String>,
    section: Option<&'static str>,
}

struct Rows(Objects);

#[async_trait]
impl Own for Definitions {
    async fn lines(&self, asked: Asked<'_>) -> Result<Lines, Error> {
        let found = asked.client.definitions(asked.rows).await?;
        Ok(Lines {
            lines: found
                .definitions
                .into_iter()
                .map(|definition| line(asked, definition))
                .collect(),
            cut: found.cut,
            closed: Vec::new(),
        })
    }

    fn column(&self, own: &OwnColumn) -> Option<Column> {
        match own.key {
            PLURAL => None,
            SCOPE => Some(
                Column::new(SCOPE, ColumnType::Status)
                    .sortable()
                    .filter_options([NAMESPACED, WHOLE])
                    .map([(NAMESPACED, Tone::Neutral), (WHOLE, Tone::Neutral)]),
            ),
            key => Some(Column::new(key, ColumnType::Text).sortable()),
        }
    }

    fn search(&self) -> &'static [&'static str] {
        &[NAME, GROUP, PLURAL]
    }

    fn dress(&self, _: &mut Cells, _: &dyn Texts, _: &str) {}

    fn function(&self, section: &'static Section, reader: Reader) -> FunctionDef {
        let mut name = Column::new(NAME, ColumnType::Link);
        for list in SECTIONS.iter().filter(|list| is_defined(list)) {
            let condition = format!("section == '{}'", list.function);
            name = name.to_if(&condition, list.function, [CHOSEN]);
        }
        let name = name
            .plain_if("custom == null")
            .to(custom_list::LIST, [CHOSEN, (KIND_PARAM, "$custom")])
            .sortable()
            .primary();
        let screen = List::new("kube.definition.list.title")
            .continuous()
            .scope([CLUSTER_PARAM])
            .search(self.search().iter().copied())
            .column(name);
        let screen = section
            .columns
            .iter()
            .filter_map(|own| self.column(own))
            .fold(screen, List::column)
            .column(Column::new(CREATED_AT, ColumnType::Datetime).sortable());
        let screen = button_of(section.kinds)
            .into_iter()
            .fold(screen, List::action)
            .empty("kube.definition.empty", None)
            .invalidate_on(["kube.object.*", "kube.workload.*", "kube.cluster.*"]);
        function::<ListQuery, Page<DefinitionRow>>(section.function)
            .kind(Kind::List)
            .access(Level::Admin, READ)
            .unowned()
            .ui(screen)
            .default_sort(NAME, SortDir::Asc)
            .source(Rows(Objects { section, reader }))
    }
}

#[async_trait]
impl ListSource for Rows {
    type Row = DefinitionRow;

    async fn fetch(&self, call: &Call<ListQuery>, spec: &ListSpec) -> Result<Page<DefinitionRow>> {
        let found = self.0.fetch(call, spec).await?;
        Ok(Page {
            data: found.data.into_iter().map(DefinitionRow::of).collect(),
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

impl DefinitionRow {
    fn of(row: Listed) -> Self {
        let text = |key: &str| {
            row.cells
                .get(key)
                .and_then(Value::as_str)
                .map(str::to_owned)
        };
        let (group, plural) = (text(GROUP), text(PLURAL));
        let named = group.as_deref().zip(plural.as_deref());
        Self {
            custom: named
                .and_then(|(group, plural)| custom(group, plural, &row.name))
                .map(|own| own.to_string()),
            section: named.and_then(|(group, plural)| listed(group, plural, &row.name)),
            version: text(VERSION),
            scope: text(SCOPE),
            group,
            id: row.id,
            name: row.name,
            created_at: row.created_at,
        }
    }
}

fn custom(group: &str, plural: &str, kind: &str) -> Option<CustomKind> {
    let own = CustomKind::new(group, plural).ok()?;
    (!is_secret(kind)).then_some(own)
}

pub(crate) fn own_kind(line: &Line) -> Option<CustomKind> {
    let text = |key: &str| {
        let place = COLUMNS.iter().position(|own| own.key == key)?;
        match line.cell(place)? {
            Cell::Text(text) => Some(text.as_str()),
            Cell::Number(_) | Cell::Flag(_) => None,
        }
    };
    custom(text(GROUP)?, text(PLURAL)?, &line.name)
}

fn listed(group: &str, plural: &str, kind: &str) -> Option<&'static str> {
    let entry = catalog::by_kind(group, kind).filter(|entry| entry.plural == plural)?;
    SECTIONS
        .iter()
        .find(|list| is_defined(list) && list.kinds.contains(&entry.id))
        .map(|list| list.function)
}

fn is_defined(list: &Section) -> bool {
    list.kinds
        .iter()
        .filter_map(|kind| catalog::by_id(kind))
        .any(|entry| {
            let is_built_in = !entry.group.contains('.') || entry.group.ends_with(".k8s.io");
            !is_built_in || OWN_LISTS.contains(&entry.group)
        })
}

fn line(asked: Asked<'_>, definition: Definition) -> Line {
    let text = |text: String| (!text.is_empty()).then_some(Cell::Text(text));
    let scope = definition
        .namespaced
        .map(|namespaced| if namespaced { NAMESPACED } else { WHOLE });
    Line {
        pause_unread: false,
        kind: asked.entry,
        uid: definition.uid,
        name: if definition.kind.is_empty() {
            definition.name
        } else {
            definition.kind
        },
        object: definition.object,
        namespace: None,
        created_at: definition.created_at,
        cells: vec![
            text(definition.group),
            text(definition.version),
            scope.map(|scope| Cell::Text(scope.to_owned())),
            text(definition.plural),
        ],
    }
}
