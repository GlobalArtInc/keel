use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use reqwest::Method;
use serde::Deserialize;
use serde_json::Value;

use crate::address::{Namespace, ObjectKind, ObjectName, Path, Scope, uid};
use crate::client::{Call, Client, Wire};
use crate::error::Error;
use crate::model::{PageMeta, Texts};
use crate::objects::Object;
use crate::ownership::{POD_TEMPLATE_HASH, Parent, RawParent};
use crate::pages::{METADATA, METADATA_KIND, Piece, Placed, Reader, next, present};
use crate::source::without_logins;
use crate::text::{Room, clean};

const TABLE: &str = "application/json;as=Table;g=meta.k8s.io;v=v1, application/json";
const ONLY_TABLE: &str = "application/json;as=Table;g=meta.k8s.io;v=v1";
const TABLE_KIND: &str = "Table";
const PASSWORD: &str = "password";
const COLUMNS_CAP: usize = 32;
const COLUMN_NAME_CAP: usize = 64;
const CELL_CAP: usize = 512;
const NAME_CAP: usize = 253;
const ROW_CAP: usize = 4 << 10;

#[derive(Clone, Copy, Debug)]
pub struct TableQuery<'q> {
    pub rows: usize,
    pub labels: &'q [&'q str],
}

#[derive(Clone, Copy)]
pub(crate) enum Pick<'q> {
    Every,
    Fields(&'q str),
    Labels(&'q str),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Table {
    pub columns: Vec<Column>,
    pub rows: Vec<Row>,
    pub cut: bool,
    pub closed: Vec<Namespace>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Column {
    pub name: String,
    pub shape: Shape,
    pub priority: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shape {
    Number,
    Flag,
    Text,
    Words,
    Address,
    Size,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub uid: String,
    pub name: String,
    pub object: Option<ObjectName>,
    pub namespace: Option<Namespace>,
    pub owner: Option<Parent>,
    pub labels: BTreeMap<String, String>,
    pub created_at: Option<DateTime<Utc>>,
    pub cells: Vec<Option<Cell>>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Cell {
    Number(f64),
    Flag(bool),
    Text(String),
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawTable {
    kind: Option<String>,
    metadata: Option<PageMeta>,
    column_definitions: Option<Vec<RawColumn>>,
    rows: Option<Vec<RawRow>>,
    #[serde(default, deserialize_with = "present")]
    items: Option<Vec<Holder>>,
}

#[derive(Deserialize)]
struct RawColumn {
    name: Option<String>,
    r#type: Option<String>,
    format: Option<String>,
    priority: Option<i64>,
}

#[derive(Deserialize)]
struct RawRow {
    cells: Option<Vec<Value>>,
    object: Option<Holder>,
}

#[derive(Deserialize)]
struct Holder {
    metadata: Option<RawHead>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RawHead {
    name: Option<String>,
    namespace: Option<String>,
    uid: Option<String>,
    pub labels: Option<Texts>,
    creation_timestamp: Option<DateTime<Utc>>,
    owner_references: Option<Vec<RawParent>>,
}

pub(crate) struct Head {
    pub uid: String,
    pub name: String,
    pub object: Option<ObjectName>,
    pub namespace: Option<Namespace>,
    pub owner: Option<Parent>,
    pub created_at: Option<DateTime<Utc>>,
    pub room: Room,
}

struct TableReader<'q> {
    namespaced: bool,
    secret: bool,
    only_names: bool,
    labels: Vec<&'q str>,
    columns: Vec<Column>,
    places: Vec<usize>,
}

impl Table {
    pub fn cell<'r>(&self, row: &'r Row, column: &str) -> Option<&'r Cell> {
        let place = self.columns.iter().position(|own| own.name == column)?;
        row.cells.get(place)?.as_ref()
    }
}

impl Client {
    pub async fn table(
        &self,
        kind: &ObjectKind,
        scope: &Scope,
        query: TableQuery<'_>,
    ) -> Result<Table, Error> {
        self.chosen(kind, scope, query, Pick::Every).await
    }

    pub async fn table_of(&self, object: &Object) -> Result<Table, Error> {
        let kind = object.kind();
        let mut reader = TableReader::of(kind, Vec::new());
        let path = Path::of(kind, object.namespace())
            .name(object.name())
            .query("includeObject", "Metadata");
        let call = Call::new(Method::GET, "get", path).accept(ONLY_TABLE);
        let body = self.wire.answer(call).await?;
        let mut rows = reader.read(&self.wire, &body, &Scope::All)?.items;
        rows.retain(|row| {
            row.object.as_ref() == Some(object.name())
                && row.namespace.as_ref() == object.namespace()
                && row.uid == object.uid().unwrap_or_default()
        });
        if rows.len() != 1 {
            return Err(Error::broken("the cluster answered with another object"));
        }
        Ok(Table {
            columns: reader.columns,
            rows,
            cut: false,
            closed: Vec::new(),
        })
    }

    pub(crate) async fn chosen(
        &self,
        kind: &ObjectKind,
        scope: &Scope,
        query: TableQuery<'_>,
        pick: Pick<'_>,
    ) -> Result<Table, Error> {
        let scope = if kind.is_namespaced() {
            scope
        } else {
            &Scope::All
        };
        let mut labels = query.labels.to_vec();
        let pods = kind.group().is_empty() && kind.plural() == "pods";
        if pods && !labels.contains(&POD_TEMPLATE_HASH) {
            labels.push(POD_TEMPLATE_HASH);
        }
        let mut reader = TableReader::of(kind, labels);
        let found = self
            .wire
            .capped(
                scope,
                |namespace| {
                    let path = Path::of(kind, namespace).query("includeObject", "Metadata");
                    match pick {
                        Pick::Every => path,
                        Pick::Fields(fields) => path.fields(fields),
                        Pick::Labels(labels) => path.query("labelSelector", labels),
                    }
                },
                &mut reader,
                query.rows,
            )
            .await
            .map_err(|error| {
                if kind.is_secret() {
                    error.wordless()
                } else {
                    error
                }
            })?;
        Ok(Table {
            columns: reader.columns,
            rows: found.items,
            cut: found.cut,
            closed: found.closed,
        })
    }
}

impl Reader for TableReader<'_> {
    type Item = Row;

    fn accept(&self) -> &'static str {
        match (self.only_names, self.secret) {
            (true, _) => METADATA,
            (false, true) => ONLY_TABLE,
            (false, false) => TABLE,
        }
    }

    fn read(&mut self, wire: &Wire, body: &[u8], scope: &Scope) -> Result<Piece<Row>, Error> {
        let page: RawTable = wire.decode(body)?;
        let kind = page.kind.as_deref();
        let items = if !self.only_names && kind == Some(TABLE_KIND) {
            let places = self.places(page.column_definitions.unwrap_or_default());
            page.rows
                .unwrap_or_default()
                .into_iter()
                .map(|raw| {
                    let head = raw.object.and_then(|object| object.metadata);
                    (head, raw.cells.unwrap_or_default())
                })
                .filter(|(head, _)| scope.admits(head))
                .map(|(head, cells)| self.row(head, &cells, &places))
                .collect()
        } else {
            if (self.only_names || self.secret) && kind != Some(METADATA_KIND) {
                return Err(Error::broken(
                    "the cluster sent whole objects instead of a table",
                ));
            }
            page.items
                .ok_or_else(|| Error::broken("the answer is neither a table nor a list"))?
                .into_iter()
                .filter(|item| scope.admits(&item.metadata))
                .map(|item| self.row(item.metadata, &[], &[]))
                .collect()
        };
        Ok(Piece {
            items,
            next: next(page.metadata),
        })
    }

    fn falls_back(&mut self) -> bool {
        !std::mem::replace(&mut self.only_names, true)
    }
}

impl<'q> TableReader<'q> {
    fn of(kind: &ObjectKind, labels: Vec<&'q str>) -> Self {
        Self {
            namespaced: kind.is_namespaced(),
            secret: kind.is_secret(),
            only_names: false,
            labels,
            columns: Vec::new(),
            places: Vec::new(),
        }
    }

    fn places(&mut self, raw: Vec<RawColumn>) -> Vec<Option<usize>> {
        if raw.is_empty() {
            return self.places.iter().copied().map(Some).collect();
        }
        let (places, sent): (Vec<usize>, Vec<Column>) = raw
            .into_iter()
            .take(COLUMNS_CAP)
            .enumerate()
            .filter(|(_, column)| !column.is_password())
            .map(|(place, column)| (place, Column::from(column)))
            .unzip();
        if self.columns.is_empty() {
            self.columns.clone_from(&sent);
            self.places.clone_from(&places);
        }
        self.columns
            .iter()
            .enumerate()
            .map(|(place, own)| {
                let same = |column: &&Column| column.name == own.name;
                let earlier = self.columns.iter().take(place).filter(same).count();
                places
                    .iter()
                    .zip(&sent)
                    .filter(|(_, column)| column.name == own.name)
                    .map(|(place, _)| *place)
                    .nth(earlier)
            })
            .collect()
    }

    fn row(&self, raw: Option<RawHead>, cells: &[Value], places: &[Option<usize>]) -> Row {
        let mut raw = raw.unwrap_or_default();
        let labels = raw.labels.take().unwrap_or_default();
        let Head {
            uid,
            name,
            object,
            namespace,
            owner,
            created_at,
            mut room,
        } = raw.read(self.namespaced);
        Row {
            labels: self
                .labels
                .iter()
                .filter_map(|key| {
                    let value = room.text(labels.get(*key)?, CELL_CAP);
                    Some(((*key).to_owned(), value))
                })
                .collect(),
            cells: places
                .iter()
                .map(|place| Cell::read(cells.get((*place)?)?, &mut room))
                .collect(),
            uid,
            name,
            object,
            namespace,
            owner,
            created_at,
        }
    }
}

impl Placed for RawHead {
    fn home(&self) -> Option<&str> {
        self.namespace.as_deref()
    }
}

impl Placed for Option<RawHead> {
    fn home(&self) -> Option<&str> {
        self.as_ref()?.home()
    }
}

impl RawHead {
    pub(crate) fn read(self, namespaced: bool) -> Head {
        let raw = self.name.unwrap_or_default();
        let namespace = self
            .namespace
            .and_then(|namespace| Namespace::parse(&namespace).ok());
        let uid = uid(self.uid);
        let owner = Parent::read(self.owner_references);
        let mut room = Room::new(ROW_CAP);
        room.spend(uid.len());
        room.spend(namespace.as_ref().map_or(0, |own| own.as_str().len()));
        room.spend(owner.as_ref().map_or(0, Parent::weight));
        Head {
            uid,
            name: room.text(&raw, NAME_CAP),
            object: ObjectName::parse(&raw)
                .ok()
                .filter(|_| namespace.is_some() == namespaced && clean(&raw, NAME_CAP) == raw),
            namespace,
            owner,
            created_at: self.creation_timestamp,
            room,
        }
    }
}

impl RawColumn {
    fn is_password(&self) -> bool {
        self.format
            .as_deref()
            .is_some_and(|format| format.eq_ignore_ascii_case(PASSWORD))
    }
}

impl From<RawColumn> for Column {
    fn from(raw: RawColumn) -> Self {
        Self {
            name: clean(&raw.name.unwrap_or_default(), COLUMN_NAME_CAP),
            shape: match raw.r#type.as_deref() {
                Some("integer" | "number") => Shape::Number,
                Some("boolean") => Shape::Flag,
                _ => Shape::Text,
            },
            priority: raw
                .priority
                .map_or(0, |priority| i32::try_from(priority).unwrap_or(i32::MAX)),
        }
    }
}

impl Cell {
    fn read(raw: &Value, room: &mut Room) -> Option<Self> {
        match raw {
            Value::Number(number) => number.as_f64().map(Self::Number),
            Value::Bool(flag) => Some(Self::Flag(*flag)),
            Value::String(text) => Some(room.text(&without_logins(text), CELL_CAP))
                .filter(|text| !text.is_empty())
                .map(Self::Text),
            Value::Null | Value::Array(_) | Value::Object(_) => None,
        }
    }
}
