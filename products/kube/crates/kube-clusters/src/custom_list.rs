use std::collections::{BTreeMap, BTreeSet};
use std::iter::once;

use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::system::Texts;
use keel::sdk::tokio::time::Instant;
use keel_kube_client::{Client, Error, Namespace, Scope, Shape, Table, TableQuery};

use crate::api::{CLUSTER_PARAM, NAMESPACES_PARAM};
use crate::custom_kinds::{CustomKinds, Declared};
use crate::namespaces;
use crate::object_create::button;
use crate::object_list::{
    ANYWHERE, Field, OPENED, Picked, READ, Rank, Reader, SYSTEM, Sieve, cut, fitting, ranked,
    shown, unopened,
};
use crate::object_page::GET;
use crate::object_place::{Gate, KIND_PARAM, ObjectAddress, ObjectRow, Refusal, chosen_kind};
use crate::search::folded;
use crate::showing::Showing;
use crate::snapshots::{CustomLine, Drawn, Key, Loaded, ROWS, Sheet};
use crate::workload_page::within;

pub(crate) const ENTITY: &str = "kube.custom";
pub(crate) const LIST: &str = "kube.custom.list";
pub(crate) const HEADING: &str = "kube.custom.heading";
const NAME: &str = "name";
const NAMESPACE: &str = "namespace";
const CREATED_AT: &str = "createdAt";
const OPEN: &str = "open";
const PRINTED: [&str; 2] = ["Name", "Age"];

struct Customs {
    reader: Reader,
    kinds: CustomKinds,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "KubeCustomRow",
    rename_all = "camelCase"
)]
struct CustomRow {
    id: String,
    object: Option<String>,
    name: String,
    namespace: Option<String>,
    created_at: Option<DateTime<Utc>>,
    #[serde(flatten)]
    cells: BTreeMap<String, Value>,
}

struct Chosen<'s> {
    lines: Vec<(usize, &'s CustomLine)>,
    hidden: usize,
}

impl CustomLine {
    fn text(&self, field: Field) -> Option<&str> {
        match field {
            Field::Name => Some(&self.name),
            Field::Namespace => self.namespace.as_ref().map(Namespace::as_str),
            Field::Kind | Field::CreatedAt | Field::Own(_) => None,
        }
    }

    fn rank(&self, field: Field) -> Option<Rank> {
        match field {
            Field::CreatedAt => self
                .created_at
                .map(|at| Rank::Number(at.timestamp_millis() as f64)),
            _ => self.text(field).map(|text| Rank::Text(text.to_lowercase())),
        }
    }

    fn place(&self) -> (&str, Option<&Namespace>, &str) {
        (&self.name, self.namespace.as_ref(), &self.uid)
    }

    fn is_in(&self, names: &BTreeSet<Namespace>) -> bool {
        self.namespace
            .as_ref()
            .is_some_and(|namespace| names.contains(namespace))
    }
}

impl CustomRow {
    fn of(
        cluster: Id,
        own: &Declared,
        columns: &[PageColumn],
        place: usize,
        line: &CustomLine,
    ) -> Self {
        let row = line.object.clone().and_then(|name| {
            let address = ObjectAddress::custom(cluster, own, line.namespace.clone(), name)?;
            ObjectRow::parse(&format!("{address}/{}", line.uid)).ok()
        });
        Self {
            id: row
                .as_ref()
                .map_or_else(|| format!("-/{place}"), ToString::to_string),
            object: row.map(|row| row.address.to_string()),
            name: line.name.clone(),
            namespace: line.namespace.as_ref().map(ToString::to_string),
            created_at: line.created_at,
            cells: columns
                .iter()
                .zip(&line.cells)
                .map(|(column, cell)| {
                    let value = cell.as_ref().map_or(Value::Null, shown);
                    (column.key.clone(), value)
                })
                .collect(),
        }
    }
}

impl Customs {
    async fn sheet(
        &self,
        db: &Db,
        gate: &Gate,
        own: &Declared,
        names: &BTreeSet<Namespace>,
    ) -> Result<Loaded> {
        let wanted = match gate.list(own, names) {
            Ok(wanted) => wanted,
            Err(refusal) => return Ok(Err(refusal)),
        };
        let key = |scope: &Scope| Key::new(gate.row(), LIST, once((own.print(), scope)));
        let Reader { stored, sheets } = &self.reader;
        if !names.is_empty()
            && let Ok(whole) = gate.list(own, &BTreeSet::new())
            && let Some(sheet) = sheets.fresh(&key(&whole))
            && sheet.is_whole()
        {
            return Ok(Ok(sheet));
        }
        let key = key(&wanted);
        if let Some(sheet) = sheets.fresh(&key) {
            return Ok(Ok(sheet));
        }
        let opening = stored.opening(db, gate.row().clone()).await?;
        let (gate, own) = (gate.clone(), own.clone());
        let load = move |until: Instant| async move {
            let client = opening.client().await?;
            read(&client, &gate, &own, &wanted, until).await
        };
        Ok(sheets.read(key, load).await)
    }
}

async fn read(
    client: &Client,
    gate: &Gate,
    own: &Declared,
    wanted: &Scope,
    until: Instant,
) -> Result<Sheet, Refusal> {
    let scope = gate.way(own, wanted)?;
    let query = TableQuery {
        rows: ROWS,
        labels: &[],
    };
    let mut read = Err(Error::NotFound {
        text: own.name().to_string(),
    });
    for kind in own.served() {
        read = within(until, client.table(kind, &scope, query)).await;
        if !matches!(read, Err(Error::NotFound { .. })) {
            break;
        }
    }
    let mut found = read.map_err(|error| {
        tracing::warn!(cluster = gate.id(), kind = %own.name(), error = %error, "a kind a cluster defines itself was not read");
        gate.refusal(&error)
    })?;
    let (is_cut, closed) = (found.cut, std::mem::take(&mut found.closed));
    if !closed.is_empty() {
        tracing::warn!(cluster = gate.id(), kind = %own.name(), namespaces = closed.len(), "some namespaces of a cluster did not open");
    }
    let drawn = drawn(found, own.is_namespaced(), wanted);
    Ok(Sheet::drawn(drawn, is_cut).without(closed))
}

fn drawn(table: Table, is_namespaced: bool, wanted: &Scope) -> Drawn {
    let Table { columns, rows, .. } = table;
    let is_drawn =
        |name: &str| !name.is_empty() && !PRINTED.iter().any(|own| own.eq_ignore_ascii_case(name));
    let places: Vec<usize> = (0..columns.len())
        .filter(|place| is_drawn(&columns[*place].name))
        .collect();
    let lines = rows
        .into_iter()
        .filter(|row| wanted.keeps(row.namespace.as_ref()))
        .map(|row| CustomLine {
            cells: places
                .iter()
                .map(|place| fitting(columns[*place].shape, row.cells.get(*place)?.as_ref()?))
                .collect(),
            uid: row.uid,
            name: row.name,
            object: row.object,
            namespace: row.namespace.filter(|_| is_namespaced),
            created_at: row.created_at,
        })
        .collect();
    let columns = places
        .iter()
        .enumerate()
        .map(|(number, place)| PageColumn {
            key: format!("c{number}"),
            label: columns[*place].name.clone(),
            kind: match columns[*place].shape {
                Shape::Number => PageColumnType::Number,
                Shape::Flag => PageColumnType::Boolean,
                Shape::Text | Shape::Words | Shape::Address | Shape::Size => PageColumnType::Text,
            },
            hidden: columns[*place].priority > 0,
        })
        .collect();
    Drawn { columns, lines }
}

fn chosen<'s>(
    lines: &'s [CustomLine],
    query: &ListQuery,
    sieves: &[Sieve<'_>],
    showing: &Showing,
) -> Result<Chosen<'s>> {
    let (field, down) = match &query.sort {
        None => (Field::Name, false),
        Some(sort) => {
            let field = Field::of(&sort.key, &[]).ok_or_else(|| {
                KeelError::validation("keel.error.list.not_sortable")
                    .field("sort.key")
                    .param("field", sort.key.clone())
            })?;
            (field, sort.dir == SortDir::Desc)
        }
    };
    let needle = folded(query.search.trim());
    let is_found = |line: &CustomLine| {
        let holds = |field| {
            line.text(field)
                .is_some_and(|text| folded(text).contains(&needle))
        };
        needle.is_empty() || holds(Field::Name) || holds(Field::Namespace)
    };
    let is_shown = |line: &CustomLine| showing.names().is_none_or(|names| line.is_in(names));
    let hides_system =
        showing.hides_system() && !query.filters.iter().any(|filter| filter.key == NAMESPACE);
    let is_hidden = |line: &CustomLine| {
        let namespace = line.namespace.as_ref().filter(|_| hides_system);
        namespace.is_some_and(|namespace| !showing.shows(namespace.as_str()))
    };
    let mut hidden = 0;
    let mut found: Vec<(Option<Rank>, usize, &CustomLine)> = Vec::new();
    for (place, line) in lines.iter().enumerate() {
        let passes = |sieve: &Sieve<'_>| sieve.holds(line.text(sieve.field));
        if !is_shown(line) || !is_found(line) || !sieves.iter().all(passes) {
            continue;
        }
        if is_hidden(line) {
            hidden += 1;
        } else {
            found.push((line.rank(field), place, line));
        }
    }
    found.sort_by(|(one, _, line), (other, _, next)| {
        ranked(one.as_ref(), other.as_ref(), down).then_with(|| line.place().cmp(&next.place()))
    });
    let lines = found.into_iter().map(|(_, place, line)| (place, line));
    Ok(Chosen {
        lines: lines.collect(),
        hidden,
    })
}

#[async_trait]
impl ListSource for Customs {
    type Row = CustomRow;

    async fn fetch(&self, call: &Call<ListQuery>, _: &ListSpec) -> Result<Page<CustomRow>> {
        let query = call.params();
        let name = chosen_kind(&query.scope)?;
        let showing = Showing::of_scope(&query.scope)?;
        let sieves = Sieve::all(&query.filters, &[])?;
        let Some((cluster, gate)) = Gate::chosen(call.db(), &query.scope).await? else {
            return Ok(Page::new(Vec::new(), 0));
        };
        let texts = call.require::<dyn Texts>()?;
        let lang = call.principal().lang.as_str();
        let said = |key: &str, params: &Value| {
            texts
                .text(lang, key, params)
                .unwrap_or_else(|| key.to_owned())
        };
        let refused = |heading: String, refusal: &Refusal| {
            let notice = refusal.notice(cluster, texts.as_ref(), lang);
            Page::new(Vec::new(), 0).heading(heading).notice(notice)
        };
        if let Err(refusal) = gate.permitted() {
            return Ok(refused(name.to_string(), &refusal));
        }
        let found = self.kinds.find(&self.reader, call.db(), &gate, &name);
        let own = match found.await? {
            Ok(own) => own,
            Err(refusal) => return Ok(refused(name.to_string(), &refusal)),
        };
        let heading = said(
            HEADING,
            &json!({ "kind": own.kind(), "group": name.group() }),
        );
        let showing = if own.is_namespaced() {
            showing
        } else {
            Showing::default()
        };
        let told = |is_empty| showing.told(&gate, &own, is_empty, texts.as_ref(), lang);
        let Some(picked) = Picked::of(&showing, &query.filters)? else {
            return Ok(Page::new(Vec::new(), 0).heading(heading).notes(told(false)));
        };
        let sheet = match self.sheet(call.db(), &gate, &own, &picked.names).await? {
            Ok(sheet) => sheet,
            Err(refusal) => {
                if refusal == Refusal::Absent {
                    self.kinds.lose(gate.id(), &name);
                }
                return Ok(refused(heading, &refusal));
            }
        };
        let Drawn { columns, lines } = &sheet.drawn;
        let Chosen {
            lines: found,
            hidden,
        } = chosen(lines, query, &sieves, &showing)?;
        let is_empty = found.is_empty()
            && query.search.trim().is_empty()
            && query.filters.is_empty()
            && !sheet.cut
            && sheet.closed.is_empty();
        let size = query.page_size as usize;
        let passed = (query.page as usize).saturating_sub(1).saturating_mul(size);
        let data = found
            .iter()
            .skip(passed)
            .take(size)
            .map(|(place, line)| CustomRow::of(cluster, &own, columns, *place, line))
            .collect();
        let mut left_out = Vec::new();
        if sheet.cut {
            let spread = gate.spread(&own, &picked.names);
            let is_read = |line: &&CustomLine| {
                spread
                    .as_ref()
                    .is_none_or(|spread| spread.keeps(line.namespace.as_ref()))
            };
            let limit = lines.iter().filter(is_read).count();
            left_out.push(said(cut(spread.is_some()), &json!({ "limit": limit })));
        }
        if hidden > 0 {
            left_out.push(said(SYSTEM, &json!({ "count": hidden })));
        }
        left_out.extend(told(is_empty));
        let mut notes: Vec<String> = unopened(&sheet, texts.as_ref(), lang).into_iter().collect();
        let mut page = Page::new(data, found.len() as u64).heading(heading);
        if !columns.is_empty() {
            page = page.columns(PageColumns {
                before: Some(CREATED_AT.to_owned()),
                items: columns.clone(),
            });
        }
        if found.is_empty() {
            notes.extend(left_out);
        } else if !left_out.is_empty() {
            page = page.footer(left_out.join(". "));
        }
        Ok(page.notes(notes))
    }
}

pub(crate) fn register(r: &mut Registrar, reader: &Reader) {
    let source = Customs {
        reader: reader.clone(),
        kinds: CustomKinds::default(),
    };
    r.function(list(source));
}

fn list(source: Customs) -> FunctionDef {
    let screen = List::new("kube.custom.list.title")
        .continuous()
        .scope([CLUSTER_PARAM, KIND_PARAM, NAMESPACES_PARAM])
        .search([NAME, NAMESPACE])
        .column(
            Column::new(NAME, ColumnType::Link)
                .to(GET, OPENED)
                .sortable()
                .primary(),
        )
        .column(
            Column::new(NAMESPACE, ColumnType::Text)
                .sortable()
                .filter_remote(namespaces::OPTIONS)
                .filter_unless(CLUSTER_PARAM)
                .pinned(ANYWHERE),
        )
        .column(Column::new(CREATED_AT, ColumnType::Datetime).sortable())
        .action(
            Action::new(OPEN, ActionRole::Child)
                .screen(GET)
                .params(OPENED)
                .icon("folder-open")
                .hidden_if("object == null")
                .default()
                .row_only(),
        )
        .action(button(Some("$screen.params.kind")))
        .row_actions([OPEN])
        .aside(GET, OPENED)
        .empty("kube.custom.empty", None)
        .invalidate_on(["kube.object.*", "kube.workload.*", "kube.cluster.*"]);
    function::<ListQuery, Page<CustomRow>>(LIST)
        .kind(Kind::List)
        .access(Level::Admin, READ)
        .unowned()
        .ui(screen)
        .default_sort(NAME, SortDir::Asc)
        .source(source)
}
