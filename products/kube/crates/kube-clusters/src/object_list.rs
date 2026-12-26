use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::serde_json::Map;
use keel::sdk::system::Texts;
use keel::types::{Filter, FilterOp, FilterValue};
use keel_kube_client::catalog::{self, Entry};
use keel_kube_client::{
    Cell, Client, Error, Namespace, ObjectKind, Row, Scope, Shape, Table, TableQuery,
};

use crate::api::Stored;
use crate::kinds::{OwnColumn, Section};
use crate::namespaces;
use crate::object_place::{Gate, ObjectAddress, Refusal};
use crate::poll::is_system;
use crate::snapshots::{Key, Line, Loaded, ROWS, Sheet, Sheets};

pub(crate) const READ: &str = "kube.object.read";
const ERROR_CLUSTER: &str = "kube.object.error.cluster";
const CUT: &str = "kube.object.cut";
const CLUSTER: &str = "cluster";
const NAME: &str = "name";
const NAMESPACE: &str = "namespace";
const CREATED_AT: &str = "createdAt";
const NOTHING: &str = "<none>";
const WHOLE_NUMBERS: f64 = 9_007_199_254_740_992.0;

#[derive(Clone, Copy)]
pub(crate) struct Reads {
    pub section: &'static str,
    pub kinds: &'static [&'static str],
    pub columns: &'static [OwnColumn],
}

#[derive(Clone)]
pub(crate) struct Reader {
    stored: Arc<Stored>,
    sheets: Arc<Sheets>,
}

type Step = (&'static Entry, Scope);

pub(crate) fn cluster_of(scope: &Map<String, Value>) -> Result<Id> {
    scope
        .get(CLUSTER)
        .and_then(Value::as_str)
        .and_then(|cluster| cluster.parse().ok())
        .ok_or_else(|| KeelError::validation(ERROR_CLUSTER).field("scope.cluster"))
}

fn steps(
    gate: &Gate,
    kinds: &[&'static str],
    asked: &BTreeSet<Namespace>,
) -> Result<Vec<Step>, Refusal> {
    kinds
        .iter()
        .map(|kind| {
            let entry = catalog::by_id(kind).ok_or(Refusal::Absent)?;
            Ok((entry, gate.list(entry, asked)?))
        })
        .collect()
}

impl Reader {
    pub(crate) fn new(stored: Arc<Stored>, sheets: Arc<Sheets>) -> Self {
        Self { stored, sheets }
    }

    pub(crate) async fn sheet(
        &self,
        db: &Db,
        gate: &Gate,
        reads: Reads,
        asked: &BTreeSet<Namespace>,
    ) -> Result<Loaded> {
        let key_of = |steps: &[Step]| {
            let scopes = steps.iter().map(|(_, scope)| scope);
            Key::new(gate.row(), reads.section, reads.kinds, scopes)
        };
        let own = match steps(gate, reads.kinds, asked) {
            Ok(own) => own,
            Err(refusal) => return Ok(Err(refusal)),
        };
        if !asked.is_empty()
            && let Ok(whole) = steps(gate, reads.kinds, &BTreeSet::new())
            && let Some(sheet) = self.sheets.fresh(&key_of(&whole))
            && !sheet.cut
        {
            return Ok(Ok(sheet));
        }
        let key = key_of(&own);
        if let Some(sheet) = self.sheets.fresh(&key) {
            return Ok(Ok(sheet));
        }
        let opening = self.stored.opening(db, gate.row().clone()).await?;
        let gate = gate.clone();
        let load = async move {
            let client = opening.client().await?;
            loaded(&client, &own, reads.columns).await.map_err(|error| {
                let cluster = gate.row().id.as_str();
                tracing::warn!(cluster, section = reads.section, error = %error, "a section of a cluster was not read");
                gate.refusal(&error)
            })
        };
        Ok(self.sheets.read(key, load).await)
    }
}

async fn loaded(client: &Client, steps: &[Step], columns: &[OwnColumn]) -> Result<Sheet, Error> {
    let mut lines = Vec::new();
    let mut cut = false;
    for (entry, scope) in steps {
        let table = table(client, entry, scope, ROWS - lines.len()).await?;
        cut |= table.cut;
        let places: Vec<Option<usize>> = columns
            .iter()
            .map(|own| table.columns.iter().position(|sent| sent.name == own.from))
            .collect();
        lines.extend(
            table
                .rows
                .into_iter()
                .map(|row| Line::of(entry, row, columns, &places)),
        );
    }
    Ok(Sheet::new(lines, cut))
}

async fn table(client: &Client, entry: &Entry, scope: &Scope, rows: usize) -> Result<Table, Error> {
    let query = TableQuery { rows, labels: &[] };
    let mut read = Err(Error::NotFound {
        text: entry.kind.to_owned(),
    });
    for &version in entry.versions {
        let kind = ObjectKind::new(
            entry.group,
            version,
            entry.plural,
            entry.kind,
            entry.namespaced,
        );
        read = client.table(&kind, scope, query).await;
        if !matches!(read, Err(Error::NotFound { .. })) {
            break;
        }
    }
    read
}

fn fitting(shape: Shape, cell: &Cell) -> Option<Cell> {
    match (shape, cell) {
        (Shape::Number, Cell::Number(_)) | (Shape::Flag, Cell::Flag(_)) => Some(cell.clone()),
        (Shape::Text, Cell::Text(text)) if text == NOTHING => None,
        (Shape::Text, Cell::Text(_)) => Some(cell.clone()),
        (Shape::Text, Cell::Number(number)) => Some(Cell::Text(number.to_string())),
        (Shape::Text, Cell::Flag(flag)) => Some(Cell::Text(flag.to_string())),
        (Shape::Number | Shape::Flag, _) => None,
    }
}

fn shown(cell: &Cell) -> Value {
    match cell {
        Cell::Number(number) if number.fract() == 0.0 && number.abs() < WHOLE_NUMBERS => {
            json!(*number as i64)
        }
        Cell::Number(number) => json!(number),
        Cell::Flag(flag) => json!(flag),
        Cell::Text(text) => json!(text),
    }
}

#[derive(Clone, Copy)]
enum Field {
    Name,
    Namespace,
    CreatedAt,
    Own(usize),
}

impl Field {
    fn of(key: &str, columns: &[OwnColumn]) -> Option<Self> {
        match key {
            NAME => Some(Self::Name),
            NAMESPACE => Some(Self::Namespace),
            CREATED_AT => Some(Self::CreatedAt),
            key => columns.iter().position(|own| own.key == key).map(Self::Own),
        }
    }
}

enum Rank {
    Number(f64),
    Text(String),
}

impl Rank {
    fn order(&self, other: &Self) -> Ordering {
        match (self, other) {
            (Self::Number(one), Self::Number(other)) => one.total_cmp(other),
            (Self::Text(one), Self::Text(other)) => one.cmp(other),
            (Self::Number(_), Self::Text(_)) => Ordering::Less,
            (Self::Text(_), Self::Number(_)) => Ordering::Greater,
        }
    }
}

impl Line {
    fn of(kind: &'static Entry, row: Row, columns: &[OwnColumn], places: &[Option<usize>]) -> Self {
        Self {
            kind,
            cells: columns
                .iter()
                .zip(places)
                .map(|(own, place)| fitting(own.shape, row.cells.get((*place)?)?.as_ref()?))
                .collect(),
            uid: row.uid,
            name: row.name,
            object: row.object,
            namespace: row.namespace,
            created_at: row.created_at,
        }
    }

    fn cell(&self, place: usize) -> Option<&Cell> {
        self.cells.get(place)?.as_ref()
    }

    fn text(&self, field: Field) -> Option<&str> {
        match field {
            Field::Name => Some(&self.name),
            Field::Namespace => self.namespace.as_ref().map(Namespace::as_str),
            Field::CreatedAt => None,
            Field::Own(place) => match self.cell(place)? {
                Cell::Text(text) => Some(text),
                Cell::Number(_) | Cell::Flag(_) => None,
            },
        }
    }

    fn rank(&self, field: Field) -> Option<Rank> {
        if let Some(text) = self.text(field) {
            return Some(Rank::Text(text.to_lowercase()));
        }
        match field {
            Field::CreatedAt => self
                .created_at
                .map(|at| Rank::Number(at.timestamp_millis() as f64)),
            Field::Own(place) => match self.cell(place)? {
                Cell::Number(number) => Some(Rank::Number(*number)),
                Cell::Flag(flag) => Some(Rank::Number(f64::from(u8::from(*flag)))),
                Cell::Text(_) => None,
            },
            Field::Name | Field::Namespace => None,
        }
    }

    fn place(&self) -> (&str, Option<&Namespace>, &str) {
        (&self.name, self.namespace.as_ref(), &self.uid)
    }
}

struct Sieve<'q> {
    field: Field,
    values: Vec<&'q str>,
    keeps: bool,
}

impl<'q> Sieve<'q> {
    fn of(index: usize, filter: &'q Filter, columns: &[OwnColumn]) -> Result<Self> {
        let refused = || {
            KeelError::validation("keel.error.list.not_filterable")
                .field(format!("filters[{index}].key"))
                .param("field", filter.key.clone())
        };
        let field = Field::of(&filter.key, columns)
            .filter(|field| match field {
                Field::Name | Field::Namespace => true,
                Field::CreatedAt => false,
                Field::Own(place) => columns[*place].shape == Shape::Text,
            })
            .ok_or_else(refused)?;
        let keeps = match filter.op {
            FilterOp::Eq => true,
            FilterOp::Ne => false,
            FilterOp::Gt | FilterOp::Gte | FilterOp::Lt | FilterOp::Lte => return Err(refused()),
        };
        Ok(Self {
            field,
            values: values(filter).iter().map(String::as_str).collect(),
            keeps,
        })
    }

    fn passes(&self, line: &Line) -> bool {
        let listed = line
            .text(self.field)
            .is_some_and(|text| self.values.contains(&text));
        listed == self.keeps
    }
}

fn values(filter: &Filter) -> &[String] {
    match &filter.value {
        FilterValue::One(value) => std::slice::from_ref(value),
        FilterValue::Many(values) => values.as_slice(),
    }
}

fn asked(filters: &[Filter]) -> Result<BTreeSet<Namespace>> {
    let found = filters
        .iter()
        .enumerate()
        .find(|(_, filter)| filter.key == NAMESPACE && filter.op == FilterOp::Eq);
    let Some((index, filter)) = found else {
        return Ok(BTreeSet::new());
    };
    values(filter)
        .iter()
        .map(|value| {
            Namespace::parse(value).map_err(|_| {
                KeelError::validation("keel.error.list.filter_value")
                    .field(format!("filters[{index}].value"))
                    .param("value", value.clone())
            })
        })
        .collect()
}

fn chosen<'s>(
    sheet: &'s Sheet,
    query: &ListQuery,
    search: &[String],
    columns: &[OwnColumn],
) -> Result<Vec<(usize, &'s Line)>> {
    let sieves: Vec<Sieve<'_>> = query
        .filters
        .iter()
        .enumerate()
        .map(|(index, filter)| Sieve::of(index, filter, columns))
        .collect::<Result<_>>()?;
    let shows_system = query.filters.iter().any(|filter| filter.key == NAMESPACE);
    let needle = query.search.trim().to_lowercase();
    let searched: Vec<Field> = search
        .iter()
        .filter_map(|key| Field::of(key, columns))
        .collect();
    let matches = |line: &Line| {
        needle.is_empty()
            || searched.iter().any(|field| {
                line.text(*field)
                    .is_some_and(|text| text.to_lowercase().contains(&needle))
            })
    };
    let hidden = |line: &Line| {
        !shows_system
            && line
                .namespace
                .as_ref()
                .is_some_and(|namespace| is_system(namespace.as_str()))
    };
    let (field, down) = match &query.sort {
        None => (Field::Name, false),
        Some(sort) => {
            let field = Field::of(&sort.key, columns).ok_or_else(|| {
                KeelError::validation("keel.error.list.not_sortable")
                    .field("sort.key")
                    .param("field", sort.key.clone())
            })?;
            (field, sort.dir == SortDir::Desc)
        }
    };
    let mut found: Vec<(Option<Rank>, usize, &Line)> = sheet
        .lines
        .iter()
        .enumerate()
        .filter(|(_, line)| {
            !hidden(line) && matches(line) && sieves.iter().all(|sieve| sieve.passes(line))
        })
        .map(|(place, line)| (line.rank(field), place, line))
        .collect();
    found.sort_by(|(one, _, line), (other, _, next)| {
        let ranked = match (one, other) {
            (Some(one), Some(other)) if down => other.order(one),
            (Some(one), Some(other)) => one.order(other),
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            (None, None) => Ordering::Equal,
        };
        ranked.then_with(|| line.place().cmp(&next.place()))
    });
    Ok(found
        .into_iter()
        .map(|(_, place, line)| (place, line))
        .collect())
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "KubeObjectRow",
    rename_all = "camelCase"
)]
struct Listed {
    id: String,
    object: Option<String>,
    name: String,
    namespace: Option<String>,
    created_at: Option<DateTime<Utc>>,
    #[serde(flatten)]
    cells: BTreeMap<&'static str, Value>,
}

impl Listed {
    fn of(cluster: Id, place: usize, line: &Line, columns: &'static [OwnColumn]) -> Self {
        let object = line.object.clone().and_then(|name| {
            ObjectAddress::of(cluster, line.kind, line.namespace.clone(), name)
                .map(|address| address.to_string())
        });
        Self {
            id: match &object {
                Some(address) => format!("{address}/{}", line.uid),
                None => format!("-/{place}"),
            },
            object,
            name: line.name.clone(),
            namespace: line.namespace.as_ref().map(ToString::to_string),
            created_at: line.created_at,
            cells: columns
                .iter()
                .enumerate()
                .map(|(place, own)| (own.key, line.cell(place).map_or(Value::Null, shown)))
                .collect(),
        }
    }
}

struct Objects {
    section: &'static Section,
    reader: Reader,
}

#[async_trait]
impl ListSource for Objects {
    type Row = Listed;

    async fn fetch(&self, call: &Call<ListQuery>, spec: &ListSpec) -> Result<Page<Listed>> {
        let query = call.params();
        let cluster = cluster_of(&query.scope)?;
        let asked = asked(&query.filters)?;
        let columns = self.section.columns;
        let gate = Gate::read(call.db(), cluster).await?;
        let read = self
            .reader
            .sheet(call.db(), &gate, self.section.reads(), &asked)
            .await?;
        let texts = call.require::<dyn Texts>()?;
        let lang = call.principal().lang.as_str();
        let sheet = match read {
            Ok(sheet) => sheet,
            Err(refusal) => return Ok(refused(&refusal, texts.as_ref(), lang)),
        };
        let found = chosen(&sheet, query, &spec.search, columns)?;
        let size = query.page_size as usize;
        let passed = (query.page as usize).saturating_sub(1).saturating_mul(size);
        let data = found
            .iter()
            .skip(passed)
            .take(size)
            .map(|(place, line)| Listed::of(cluster, *place, line, columns))
            .collect();
        let page = Page::new(data, found.len() as u64);
        if !sheet.cut {
            return Ok(page);
        }
        let cut = texts
            .text(lang, CUT, &json!({ "limit": ROWS }))
            .unwrap_or_else(|| CUT.to_owned());
        Ok(if found.is_empty() {
            page.notes([cut])
        } else {
            page.footer(cut)
        })
    }
}

fn refused<T>(refusal: &Refusal, texts: &dyn Texts, lang: &str) -> Page<T> {
    Page::new(Vec::new(), 0).notes(refusal.words(texts, lang))
}

pub(crate) fn list(section: &'static Section, reader: Reader) -> FunctionDef {
    let entity = section.entity();
    let is_placed = section
        .kinds
        .iter()
        .filter_map(|kind| catalog::by_id(kind))
        .any(|entry| entry.namespaced);
    let namespace = is_placed.then_some(NAMESPACE);
    let texts = section
        .columns
        .iter()
        .filter(|own| own.shape == Shape::Text)
        .map(|own| own.key);
    let mut screen = List::new(&format!("{}.title", section.function))
        .search([NAME].into_iter().chain(namespace).chain(texts))
        .column(Column::new(NAME, ColumnType::Text).sortable().primary());
    if let Some(namespace) = namespace {
        screen = screen.column(
            Column::new(namespace, ColumnType::Text)
                .sortable()
                .filter_remote(namespaces::OPTIONS),
        );
    }
    for own in section.columns {
        let kind = match own.shape {
            Shape::Number => ColumnType::Number,
            Shape::Flag => ColumnType::Boolean,
            Shape::Text => ColumnType::Text,
        };
        screen = screen.column(Column::new(own.key, kind).sortable());
    }
    function::<ListQuery, Page<Listed>>(section.function)
        .kind(Kind::List)
        .access(Level::Admin, READ)
        .unowned()
        .ui(screen
            .column(Column::new(CREATED_AT, ColumnType::Datetime).sortable())
            .empty(&format!("{entity}.empty"), None)
            .invalidate_on(["kube.object.*", "kube.workload.*", "kube.cluster.*"]))
        .default_sort(NAME, SortDir::Asc)
        .source(Objects { section, reader })
}

#[cfg(test)]
mod tests {
    use keel_kube_client::ObjectName;

    use super::*;

    const COLUMNS: &[OwnColumn] = &[
        OwnColumn {
            key: "keys",
            from: "Data",
            shape: Shape::Number,
        },
        OwnColumn {
            key: "class",
            from: "Class",
            shape: Shape::Text,
        },
    ];

    fn line(namespace: &str, name: &str, cells: [Option<Cell>; 2]) -> Line {
        Line {
            kind: catalog::by_id("config_map").expect("a kind"),
            uid: "u".to_owned(),
            name: name.to_owned(),
            object: ObjectName::parse(name).ok(),
            namespace: Namespace::parse(namespace).ok(),
            created_at: None,
            cells: cells
                .iter()
                .zip(COLUMNS)
                .map(|(cell, own)| fitting(own.shape, cell.as_ref()?))
                .collect(),
        }
    }

    fn number(number: f64) -> Option<Cell> {
        Some(Cell::Number(number))
    }

    fn text(text: &str) -> Option<Cell> {
        Some(Cell::Text(text.to_owned()))
    }

    fn sheet() -> Sheet {
        let lines = vec![
            line("shop", "Zeta", [number(10.0), text("nginx")]),
            line("shop", "alpha", [None, text("<none>")]),
            line("front", "alpha", [number(9.0), text("Traefik")]),
            line("kube-system", "ca", [number(1.0), number(2.0)]),
        ];
        Sheet::new(lines, false)
    }

    fn found(query: Value) -> Result<Vec<String>> {
        let query: ListQuery = keel::sdk::serde_json::from_value(query).expect("a query");
        let search = ["name", "namespace", "class"].map(str::to_owned);
        let sheet = sheet();
        let found = chosen(&sheet, &query, &search, COLUMNS)?;
        Ok(found
            .into_iter()
            .map(|(_, line)| format!("{}/{}", line.place().1.expect("a namespace"), line.name))
            .collect())
    }

    #[test]
    fn rows_are_ordered_by_what_the_column_holds_and_the_empty_ones_come_last() {
        let sorted = |key: &str, dir: &str| {
            found(json!({ "sort": { "key": key, "dir": dir } })).expect("the rows")
        };
        assert_eq!(
            sorted("name", "asc"),
            ["front/alpha", "shop/alpha", "shop/Zeta"]
        );
        assert_eq!(
            sorted("keys", "asc"),
            ["front/alpha", "shop/Zeta", "shop/alpha"]
        );
        assert_eq!(
            sorted("keys", "desc"),
            ["shop/Zeta", "front/alpha", "shop/alpha"]
        );
        assert_eq!(
            sorted("class", "desc"),
            ["front/alpha", "shop/Zeta", "shop/alpha"]
        );
    }

    #[test]
    fn a_filter_works_on_the_text_of_a_column_and_on_nothing_else() {
        let filtered = |filter: Value| found(json!({ "filters": [filter] }));
        let kept = filtered(json!({ "key": "class", "op": "ne", "value": ["nginx", "Traefik"] }));
        assert_eq!(kept.expect("the rows"), ["shop/alpha"]);
        let system = filtered(json!({ "key": "namespace", "value": "kube-system" }));
        assert_eq!(system.expect("the rows"), ["kube-system/ca"]);
        for filter in [
            json!({ "key": "keys", "value": "9" }),
            json!({ "key": "createdAt", "value": "2026-12-26" }),
            json!({ "key": "name", "op": "gt", "value": "a" }),
        ] {
            let refused = filtered(filter.clone()).expect_err("a refusal");
            assert_eq!(refused.key(), "keel.error.list.not_filterable", "{filter}");
        }
    }

    #[test]
    fn a_row_without_a_usable_name_is_shown_but_leads_nowhere() {
        let cluster = Id::ROOT_ACCOUNT;
        let mut hostile = line("shop", "a/b", [number(1.5), None]);
        hostile.uid = format!("{cluster}/config_map/shop/settings/u");
        let shown = json!(Listed::of(cluster, 7, &hostile, COLUMNS));
        assert_eq!(
            shown,
            json!({
                "id": "-/7", "object": null, "name": "a/b", "namespace": "shop",
                "createdAt": null, "keys": 1.5, "class": null,
            })
        );
        assert!(crate::object_place::ObjectRow::parse("-/7").is_err());

        let usable = line("shop", "settings", [number(3.0), None]);
        let shown = json!(Listed::of(cluster, 0, &usable, COLUMNS));
        let object = format!("{cluster}/config_map/shop/settings");
        assert_eq!(shown["object"], json!(object));
        assert_eq!(shown["id"], json!(format!("{object}/u")));
        assert_eq!(shown["keys"], json!(3));
    }
}
