use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fmt;
use std::io::Read;
use std::marker::PhantomData;
use std::mem::size_of;

use serde::Deserialize;
use serde::de::{self, DeserializeSeed, Deserializer, IgnoredAny, MapAccess, SeqAccess, Visitor};

use crate::archive::{
    self, Archive, ArchiveError, BIND_INDEX, Budget, Limits, MANIFEST, Member, Refusal, bytes,
    shown,
};

pub const FORMAT: &str = "keel-import-mgr5";
pub const VERSION: u32 = 1;
pub const STRING: usize = 4096;
pub const PASSWD: &str = "mail/passwd.json";

const COLUMNS: usize = 1024;
const TABLES: usize = 1024;
const PARTS: usize = 16;
const MASTERS: usize = 16;
const SOURCE_ID: usize = 16;

thread_local! {
    static PROBLEM: RefCell<Option<String>> = const { RefCell::new(None) };
}

fn fail<E: de::Error>(message: String) -> E {
    PROBLEM.with(|cell| {
        let mut slot = cell.borrow_mut();
        if slot.is_none() {
            *slot = Some(message);
        }
    });
    E::custom("refused")
}

fn locate(label: &str, index: usize) {
    PROBLEM.with(|cell| {
        if let Some(message) = cell.borrow_mut().as_mut() {
            *message = format!("{label} {index}: {message}");
        }
    });
}

fn take_problem() -> Option<String> {
    PROBLEM.with(|cell| cell.borrow_mut().take())
}

fn parsing<T>(
    member: &str,
    budget: &Budget,
    run: impl FnOnce() -> Result<T, serde_json::Error>,
) -> Result<T, ArchiveError> {
    take_problem();
    let result = run();
    let problem = take_problem();
    result.map_err(|error| {
        if budget.exceeded() {
            budget.refusal(member)
        } else {
            json_error(member, &error, problem)
        }
    })
}

fn json_error(member: &str, error: &serde_json::Error, problem: Option<String>) -> ArchiveError {
    let place = format!("at line {} column {}", error.line(), error.column());
    let reason = match problem {
        Some(problem) => format!("{problem} {place}"),
        None => {
            let what = match error.classify() {
                serde_json::error::Category::Io => "cannot be read",
                serde_json::error::Category::Syntax => "is not JSON",
                serde_json::error::Category::Data => "does not have the expected shape",
                serde_json::error::Category::Eof => "ends early",
            };
            format!("it {what} {place}")
        }
    };
    ArchiveError::Json {
        member: member.to_owned(),
        reason,
    }
}

fn text_refused(value: &str) -> bool {
    value.len() > STRING || value.contains('\0')
}

fn text_problem(value: &str) -> Option<String> {
    if value.len() > STRING {
        Some(format!("a text longer than {STRING} bytes"))
    } else if value.contains('\0') {
        Some("a text with U+0000".to_owned())
    } else {
        None
    }
}

fn length(text: &str) -> u64 {
    bytes(text.len())
}

fn optional(text: Option<&String>) -> u64 {
    text.map_or(0, |text| length(text))
}

fn strings(texts: &[String]) -> u64 {
    texts
        .iter()
        .map(|text| bytes(size_of::<String>()).saturating_add(length(text)))
        .fold(0, u64::saturating_add)
}

pub(crate) trait Weigh {
    fn weight(&self) -> u64;
}

#[derive(Clone, PartialEq, Eq)]
pub struct Secret(String);

impl Secret {
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(..)")
    }
}

impl<'de> Deserialize<'de> for Secret {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_str(TextVisitor).map(Secret)
    }
}

struct Text(String);

impl<'de> Deserialize<'de> for Text {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_str(TextVisitor).map(Text)
    }
}

impl Weigh for Text {
    fn weight(&self) -> u64 {
        bytes(size_of::<String>()).saturating_add(length(&self.0))
    }
}

struct TextVisitor;

impl Visitor<'_> for TextVisitor {
    type Value = String;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "a text of at most {STRING} bytes")
    }

    fn visit_str<E: de::Error>(self, value: &str) -> Result<String, E> {
        match text_problem(value) {
            Some(problem) => Err(fail(problem)),
            None => Ok(value.to_owned()),
        }
    }
}

fn text<'de, D: Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
    deserializer.deserialize_str(TextVisitor)
}

fn text_opt<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<String>, D::Error> {
    Option::<Text>::deserialize(deserializer).map(|text| text.map(|text| text.0))
}

fn texts<'de, D: Deserializer<'de>>(
    deserializer: D,
    limit: usize,
    label: &'static str,
) -> Result<Vec<String>, D::Error> {
    deserializer
        .deserialize_seq(ListVisitor::<Text> {
            limit,
            label,
            budget: None,
            marker: PhantomData,
        })
        .map(|texts| texts.into_iter().map(|text| text.0).collect())
}

fn parts<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<String>, D::Error> {
    texts(deserializer, PARTS, "part")
}

fn columns<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<String>, D::Error> {
    texts(deserializer, COLUMNS, "column")
}

struct ListVisitor<'b, T> {
    limit: usize,
    label: &'static str,
    budget: Option<&'b Budget>,
    marker: PhantomData<T>,
}

impl<'de, T: Deserialize<'de> + Weigh> Visitor<'de> for ListVisitor<'_, T> {
    type Value = Vec<T>;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "a list of at most {} items", self.limit)
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Vec<T>, A::Error> {
        let mut items = Vec::new();
        loop {
            let index = items.len() + 1;
            if items.len() == self.limit {
                if seq.next_element::<IgnoredAny>()?.is_some() {
                    return Err(fail(format!(
                        "the list holds more than {} items of kind {}",
                        self.limit, self.label
                    )));
                }
                break;
            }
            match seq.next_element::<T>() {
                Ok(Some(item)) => {
                    if let Some(budget) = self.budget
                        && !budget.charge(item.weight())
                    {
                        return Err(fail(format!("{} {index}: over the budget", self.label)));
                    }
                    items.push(item);
                }
                Ok(None) => break,
                Err(error) => {
                    locate(self.label, index);
                    return Err(error);
                }
            }
        }
        items.shrink_to_fit();
        Ok(items)
    }
}

impl<'de, T: Deserialize<'de> + Weigh> DeserializeSeed<'de> for ListVisitor<'_, T> {
    type Value = Vec<T>;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Vec<T>, D::Error> {
        deserializer.deserialize_seq(self)
    }
}

struct KeySeed(&'static [&'static str]);

impl<'de> DeserializeSeed<'de> for KeySeed {
    type Value = Option<usize>;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Option<usize>, D::Error> {
        deserializer.deserialize_str(self)
    }
}

impl Visitor<'_> for KeySeed {
    type Value = Option<usize>;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a key")
    }

    fn visit_str<E: de::Error>(self, value: &str) -> Result<Option<usize>, E> {
        Ok(self.0.iter().position(|key| *key == value))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Manifest {
    pub format: String,
    pub version: u32,
    pub reader: String,
    pub created_at: String,
    pub source: Source,
    pub parts: Vec<String>,
    pub schema: BTreeMap<String, Vec<String>>,
    pub members: Vec<Listed>,
    pub skipped: Vec<Skipped>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Source {
    #[serde(deserialize_with = "text")]
    pub id: String,
    #[serde(deserialize_with = "text")]
    pub flavour: String,
    #[serde(default, deserialize_with = "text_opt")]
    pub panel_version: Option<String>,
    #[serde(default, deserialize_with = "text_opt")]
    pub os: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Listed {
    #[serde(deserialize_with = "text")]
    pub name: String,
    pub size: u64,
    #[serde(deserialize_with = "text")]
    pub sha256: String,
}

impl Weigh for Listed {
    fn weight(&self) -> u64 {
        bytes(size_of::<Self>())
            .saturating_add(length(&self.name))
            .saturating_add(length(&self.sha256))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Skipped {
    #[serde(deserialize_with = "text")]
    pub path: String,
    #[serde(deserialize_with = "text")]
    pub reason: String,
}

impl Weigh for Skipped {
    fn weight(&self) -> u64 {
        bytes(size_of::<Self>())
            .saturating_add(length(&self.path))
            .saturating_add(length(&self.reason))
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ManifestHead {
    #[serde(deserialize_with = "text")]
    format: String,
    version: u32,
    #[serde(deserialize_with = "text")]
    reader: String,
    #[serde(deserialize_with = "text")]
    created_at: String,
    source: Source,
    #[serde(default, deserialize_with = "parts")]
    parts: Vec<String>,
}

#[derive(Default)]
struct ManifestLists {
    schema: BTreeMap<String, Vec<String>>,
    members: Option<Vec<Listed>>,
    skipped: Vec<Skipped>,
}

struct ListsSeed<'b> {
    limit: usize,
    budget: &'b Budget,
}

impl<'de> DeserializeSeed<'de> for ListsSeed<'_> {
    type Value = ManifestLists;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<ManifestLists, D::Error> {
        deserializer.deserialize_map(self)
    }
}

impl<'de> Visitor<'de> for ListsSeed<'_> {
    type Value = ManifestLists;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a manifest")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<ManifestLists, A::Error> {
        const KEYS: [&str; 3] = ["members", "skipped", "schema"];
        let mut lists = ManifestLists::default();
        let mut seen = [false; KEYS.len()];
        while let Some(key) = map.next_key_seed(KeySeed(&KEYS))? {
            let Some(index) = key else {
                map.next_value::<IgnoredAny>()?;
                continue;
            };
            if let Some(flag) = seen.get_mut(index) {
                if *flag {
                    return Err(fail("a key of the manifest appears twice".to_owned()));
                }
                *flag = true;
            }
            match index {
                0 => {
                    lists.members = Some(map.next_value_seed(ListVisitor::<Listed> {
                        limit: self.limit,
                        label: "member",
                        budget: Some(self.budget),
                        marker: PhantomData,
                    })?);
                }
                1 => {
                    lists.skipped = map.next_value_seed(ListVisitor::<Skipped> {
                        limit: self.limit,
                        label: "skipped",
                        budget: Some(self.budget),
                        marker: PhantomData,
                    })?;
                }
                _ => {
                    lists.schema = map.next_value_seed(SchemaSeed {
                        budget: self.budget,
                    })?;
                }
            }
        }
        if lists.members.is_none() {
            return Err(fail("the manifest lists no members".to_owned()));
        }
        Ok(lists)
    }
}

struct Columns(Vec<String>);

impl<'de> Deserialize<'de> for Columns {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        columns(deserializer).map(Columns)
    }
}

fn schema_weight(table: &str, columns: &[String]) -> u64 {
    bytes(size_of::<(String, Vec<String>)>())
        .saturating_add(length(table))
        .saturating_add(strings(columns))
}

struct SchemaSeed<'b> {
    budget: &'b Budget,
}

impl<'de> DeserializeSeed<'de> for SchemaSeed<'_> {
    type Value = BTreeMap<String, Vec<String>>;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
        deserializer.deserialize_map(self)
    }
}

impl<'de> Visitor<'de> for SchemaSeed<'_> {
    type Value = BTreeMap<String, Vec<String>>;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "the columns of at most {TABLES} tables")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let mut tables = BTreeMap::new();
        loop {
            let index = tables.len() + 1;
            let entry = map
                .next_key::<Text>()
                .and_then(|key| match key {
                    Some(Text(table)) => map.next_value::<Columns>().map(|c| Some((table, c.0))),
                    None => Ok(None),
                })
                .inspect_err(|_| locate("schema table", index))?;
            let Some((table, columns)) = entry else {
                return Ok(tables);
            };
            if tables.len() == TABLES {
                return Err(fail(format!("the schema names more than {TABLES} tables")));
            }
            if !self.budget.charge(schema_weight(&table, &columns)) {
                return Err(fail(format!("schema table {index}: over the budget")));
            }
            if tables.insert(table, columns).is_some() {
                return Err(fail(format!("schema table {index}: named twice")));
            }
        }
    }
}

impl Manifest {
    fn head_weight(&self) -> u64 {
        [
            bytes(size_of::<Self>()),
            length(&self.format),
            length(&self.reader),
            length(&self.created_at),
            length(&self.source.id),
            length(&self.source.flavour),
            optional(self.source.panel_version.as_ref()),
            optional(self.source.os.as_ref()),
            strings(&self.parts),
        ]
        .into_iter()
        .fold(0, u64::saturating_add)
    }

    #[cfg(test)]
    pub(crate) fn weight(&self) -> u64 {
        let lists = self
            .members
            .iter()
            .map(Weigh::weight)
            .chain(self.skipped.iter().map(Weigh::weight))
            .chain(
                self.schema
                    .iter()
                    .map(|(table, columns)| schema_weight(table, columns)),
            )
            .fold(0, u64::saturating_add);
        self.head_weight().saturating_add(lists)
    }

    pub(crate) fn parse(
        bytes: &[u8],
        limits: &Limits,
        budget: &Budget,
    ) -> Result<Self, ArchiveError> {
        let head: ManifestHead = parsing(MANIFEST, budget, || serde_json::from_slice(bytes))?;
        let lists = parsing(MANIFEST, budget, || {
            let mut deserializer = serde_json::Deserializer::from_slice(bytes);
            let lists = ListsSeed {
                limit: limits.members,
                budget,
            }
            .deserialize(&mut deserializer)?;
            deserializer.end()?;
            Ok(lists)
        })?;
        let manifest = Self {
            format: head.format,
            version: head.version,
            reader: head.reader,
            created_at: head.created_at,
            source: head.source,
            parts: head.parts,
            schema: lists.schema,
            members: lists.members.unwrap_or_default(),
            skipped: lists.skipped,
        };
        if !budget.charge(manifest.head_weight()) {
            return Err(budget.refusal(MANIFEST));
        }
        let refused = |reason| ArchiveError::Refused {
            member: MANIFEST.to_owned(),
            reason,
        };
        if manifest.format != FORMAT {
            return Err(refused(Refusal::Format));
        }
        if manifest.version != VERSION {
            return Err(refused(Refusal::Version));
        }
        let id = manifest.source.id.as_bytes();
        if id.len() != SOURCE_ID
            || !id
                .iter()
                .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
        {
            return Err(refused(Refusal::SourceId));
        }
        if let Some(listed) = manifest
            .members
            .iter()
            .find(|listed| archive::hex32(&listed.sha256).is_none())
        {
            return Err(ArchiveError::Refused {
                member: listed.name.clone(),
                reason: Refusal::Digest,
            });
        }
        Ok(manifest)
    }
}

#[derive(Clone, Copy)]
pub(crate) enum CellKind {
    Text,
    Int,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Need {
    Required,
    Optional,
    Whole,
}

#[derive(Clone, Copy)]
pub(crate) struct Field {
    column: &'static str,
    kind: CellKind,
    need: Need,
}

#[cfg(all(test, feature = "fuzz"))]
impl Field {
    pub(crate) fn column(&self) -> &'static str {
        self.column
    }
}

pub(crate) enum Cell {
    Missing,
    Null,
    Bad,
    Text(String),
    Int(i64),
}

impl Cell {
    fn text(self) -> Option<String> {
        match self {
            Self::Text(text) => Some(text),
            Self::Int(number) => Some(number.to_string()),
            Self::Missing | Self::Null | Self::Bad => None,
        }
    }

    fn int(self) -> Option<i64> {
        match self {
            Self::Int(number) => Some(number),
            Self::Missing | Self::Null | Self::Bad | Self::Text(_) => None,
        }
    }

    fn whole_int(self, column: &'static str) -> Result<Option<i64>, &'static str> {
        match self {
            Self::Bad => Err(column),
            cell => Ok(cell.int()),
        }
    }

    fn empty(&self) -> bool {
        match self {
            Self::Null => true,
            Self::Text(text) => text.trim().is_empty(),
            Self::Missing | Self::Bad | Self::Int(_) => false,
        }
    }
}

pub(crate) trait Table: Sized + Weigh {
    const NAME: &'static str;
    const FIELDS: &'static [Field];
    const SKIP_EMPTY: Option<&'static str> = None;
    const SKIP_BESIDE: Option<&'static str> = None;
    const GROUP: Option<&'static str> = None;
    fn build(cells: Vec<Cell>) -> Result<Self, &'static str>;
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Damaged(u32);

impl Damaged {
    fn of(fields: &[Field], marks: &[&str], cells: &[Cell]) -> Self {
        let bits = fields
            .iter()
            .zip(cells)
            .enumerate()
            .filter(|(_, (field, cell))| matches!(cell, Cell::Bad) && marks.contains(&field.column))
            .filter_map(|(at, _)| u32::try_from(at).ok().and_then(|at| 1_u32.checked_shl(at)))
            .fold(0, |bits, bit| bits | bit);
        Self(bits)
    }

    pub(crate) fn columns<T: Table>(self) -> Vec<&'static str> {
        T::FIELDS
            .iter()
            .enumerate()
            .filter(|(at, _)| self.at(*at))
            .map(|(_, field)| field.column)
            .collect()
    }

    pub(crate) fn has<T: Table>(self, column: &str) -> bool {
        T::FIELDS
            .iter()
            .position(|field| field.column == column)
            .is_some_and(|at| self.at(at))
    }

    fn at(self, at: usize) -> bool {
        u32::try_from(at)
            .ok()
            .and_then(|at| 1_u32.checked_shl(at))
            .is_some_and(|bit| self.0 & bit != 0)
    }
}

macro_rules! marked {
    ($value:tt; $($mark:literal),+) => {
        $value
    };
}

macro_rules! field_type {
    (req Text) => { String };
    (opt Text) => { Option<String> };
    (req Int) => { i64 };
    (opt Int) => { Option<i64> };
    (whole Int) => { Option<i64> };
    (opt Secret) => { Option<Secret> };
}

macro_rules! field_kind {
    (Text) => {
        CellKind::Text
    };
    (Secret) => {
        CellKind::Text
    };
    (Int) => {
        CellKind::Int
    };
}

macro_rules! field_need {
    (req) => {
        Need::Required
    };
    (opt) => {
        Need::Optional
    };
    (whole) => {
        Need::Whole
    };
}

macro_rules! field_take {
    ($cell:expr, $column:literal, req Text) => {
        $cell.and_then(Cell::text).ok_or($column)?
    };
    ($cell:expr, $column:literal, opt Text) => {
        $cell.and_then(Cell::text)
    };
    ($cell:expr, $column:literal, req Int) => {
        $cell.and_then(Cell::int).ok_or($column)?
    };
    ($cell:expr, $column:literal, opt Int) => {
        $cell.and_then(Cell::int)
    };
    ($cell:expr, $column:literal, whole Int) => {
        $cell.map_or(Ok(None), |cell| cell.whole_int($column))?
    };
    ($cell:expr, $column:literal, opt Secret) => {
        $cell.and_then(Cell::text).map(Secret)
    };
}

macro_rules! field_weight {
    ($value:expr, req Text) => {
        length(&$value)
    };
    ($value:expr, opt Text) => {
        optional($value.as_ref())
    };
    ($value:expr, opt Secret) => {
        $value.as_ref().map_or(0, |secret| length(&secret.0))
    };
    ($value:expr, $need:ident Int) => {
        0
    };
}

macro_rules! table {
    ($row:ident = $table:literal $(skip $skip:literal $(beside $beside:literal)?)? $(group $group:literal)? $(marks [$($mark:literal),+])? { $($field:ident: $column:literal $need:ident $kind:ident),* $(,)? }) => {
        #[derive(Clone, Debug, PartialEq, Eq)]
        pub struct $row {
            $(pub $field: field_type!($need $kind),)*
            $(pub damaged: marked!(Damaged; $($mark),+),)?
        }

        impl Weigh for $row {
            fn weight(&self) -> u64 {
                [bytes(size_of::<Self>()), $(field_weight!(self.$field, $need $kind)),*]
                    .into_iter()
                    .fold(0, u64::saturating_add)
            }
        }

        impl Table for $row {
            const NAME: &'static str = $table;
            const FIELDS: &'static [Field] = &[$(Field {
                column: $column,
                kind: field_kind!($kind),
                need: field_need!($need),
            }),*];
            $(
                const SKIP_EMPTY: Option<&'static str> = Some($skip);
                $(const SKIP_BESIDE: Option<&'static str> = Some($beside);)?
            )?
            $(const GROUP: Option<&'static str> = Some($group);)?

            fn build(cells: Vec<Cell>) -> Result<Self, &'static str> {
                $(let unreadable = Damaged::of(Self::FIELDS, &[$($mark),+], &cells);)?
                let mut cells = cells.into_iter();
                Ok(Self {
                    $($field: field_take!(cells.next(), $column, $need $kind),)*
                    $(damaged: marked!(unreadable; $($mark),+),)?
                })
            }
        }
    };
}

table!(User = "users" marks ["active", "level", "parent", "owner"] {
    id: "id" req Int,
    name: "name" req Text,
    active: "active" opt Text,
    level: "level" opt Int,
    home: "home" opt Text,
    fullname: "fullname" opt Text,
    uid: "uid" opt Int,
    gid: "gid" opt Int,
    shell: "shell" opt Text,
    parent: "parent" opt Int,
    owner: "owner" opt Int,
});

table!(UserProp = "userprops" {
    user: "users" req Int,
    name: "name" req Text,
    value: "value" opt Text,
});

table!(Domain = "domain" marks ["users"] {
    id: "id" req Int,
    name: "name" req Text,
    name_idn: "name_idn" opt Text,
    user: "users" opt Int,
    dtype: "dtype" opt Text,
    comment: "comment" opt Text,
});

table!(DnssecDomain = "core_dnssec_domain" {
    name: "name" req Text,
});

table!(WebDomain = "webdomain" {
    id: "id" req Int,
    name: "name" req Text,
    name_idn: "name_idn" opt Text,
    docroot: "docroot" opt Text,
    active: "active" opt Text,
    user: "users" opt Int,
    php: "php" opt Text,
    php_mode: "php_mode" opt Text,
    php_cgi_version: "php_cgi_version" opt Text,
    secure: "secure" opt Text,
    ssl_cert: "ssl_cert" opt Text,
    ssl_cert_id: "ssl_cert_id" opt Int,
    redirect_http: "redirect_http" opt Text,
    redirect_www: "redirect_www" opt Text,
    hsts: "hsts" opt Text,
    nodejs: "nodejs" opt Text,
    python: "python" opt Text,
    nginx_proxy: "nginx_proxy" opt Text,
    autosubdomain: "autosubdomain" opt Text,
    cgi: "cgi" opt Text,
});

table!(WebDomainAlias = "webdomain_alias" {
    name: "name" req Text,
    name_idn: "name_idn" opt Text,
    webdomain: "webdomain" req Int,
});

table!(WebDomainAddress = "webdomain_ipaddr" {
    value: "value" req Text,
    webdomain: "webdomain" req Int,
});

table!(Address = "ipaddr" {
    name: "name" req Text,
});

table!(MailDomain = "emaildomain" {
    id: "id" req Int,
    name: "name" req Text,
    name_idn: "name_idn" opt Text,
    defaction: "defaction" opt Text,
    redirval: "redirval" opt Text,
    active: "active" opt Text,
    user: "users" opt Int,
});

table!(Mail = "email" {
    id: "id" req Int,
    name: "name" req Text,
    domain: "domain" req Int,
    maxsize: "maxsize" opt Int,
    path: "path" opt Text,
    active: "active" opt Text,
});

table!(MailAlias = "email_alias" {
    name: "name" req Text,
    email: "email" req Int,
});

table!(MailForward = "email_forward" {
    name: "name" req Text,
    email: "email" req Int,
});

table!(MailResponder = "email_responder" {
    email: "email" req Int,
});

table!(DbServer = "db_server" {
    id: "id" req Int,
    name: "name" req Text,
    kind: "type" opt Text,
    host: "host" opt Text,
});

table!(DbAssign = "db_assign" {
    id: "id" req Int,
    name: "name" req Text,
    user: "users" opt Int,
    db_server: "db_server" opt Int,
});

table!(DbCache = "db_cache" {
    db_assign: "db_assign" req Int,
    size: "size" opt Int,
});

table!(Certificate = "sslcert" {
    id: "id" req Int,
    name: "name" req Text,
    user: "users" opt Int,
    valid_after: "valid_after" opt Text,
    kind: "type" opt Text,
    letsencrypt: "letsencrypt" opt Text,
});

table!(FtpUser = "ftp_users" {
    id: "id" req Int,
    name: "name" req Text,
    home: "home" opt Text,
    passwd: "passwd" opt Secret,
    hash: "hash" opt Secret,
    active: "active" opt Text,
    enabled: "enabled" opt Text,
    user: "users" opt Int,
});

table!(SlaveServer = "core_slaveserver" {
    name: "name" req Text,
});

table!(PdnsDomain = "domains" {
    id: "id" req Int,
    name: "name" req Text,
    kind: "type" opt Text,
    master: "master" opt Text,
});

table!(PdnsRecord = "records" skip "type" beside "content" group "domain_id" {
    domain_id: "domain_id" req Int,
    name: "name" req Text,
    kind: "type" req Text,
    content: "content" req Text,
    ttl: "ttl" whole Int,
    prio: "prio" whole Int,
    disabled: "disabled" whole Int,
});

table!(PdnsSigned = "signed" {
    domain_id: "domain_id" req Int,
    cryptokeys: "cryptokeys" opt Int,
    domainmetadata: "domainmetadata" opt Int,
});

struct CellSeed {
    field: Field,
}

impl<'de> DeserializeSeed<'de> for CellSeed {
    type Value = Cell;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Cell, D::Error> {
        deserializer.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for CellSeed {
    type Value = Cell;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "a value of the column {}", self.field.column)
    }

    fn visit_unit<E: de::Error>(self) -> Result<Cell, E> {
        Ok(Cell::Null)
    }

    fn visit_none<E: de::Error>(self) -> Result<Cell, E> {
        Ok(Cell::Null)
    }

    fn visit_bool<E: de::Error>(self, value: bool) -> Result<Cell, E> {
        match self.field.kind {
            CellKind::Int => Ok(Cell::Int(i64::from(value))),
            CellKind::Text => Ok(Cell::Bad),
        }
    }

    fn visit_i64<E: de::Error>(self, value: i64) -> Result<Cell, E> {
        match self.field.kind {
            CellKind::Int => Ok(Cell::Int(value)),
            CellKind::Text => Ok(Cell::Text(value.to_string())),
        }
    }

    fn visit_u64<E: de::Error>(self, value: u64) -> Result<Cell, E> {
        match self.field.kind {
            CellKind::Int => Ok(i64::try_from(value).map_or(Cell::Bad, Cell::Int)),
            CellKind::Text => Ok(Cell::Text(value.to_string())),
        }
    }

    fn visit_f64<E: de::Error>(self, value: f64) -> Result<Cell, E> {
        match self.field.kind {
            CellKind::Int => {
                let whole = value.fract() == 0.0 && value.abs() < 9.0e15;
                if whole {
                    Ok(format!("{value:.0}").parse().map_or(Cell::Bad, Cell::Int))
                } else {
                    Ok(Cell::Bad)
                }
            }
            CellKind::Text => Ok(Cell::Text(value.to_string())),
        }
    }

    fn visit_str<E: de::Error>(self, value: &str) -> Result<Cell, E> {
        match self.field.kind {
            CellKind::Text if text_refused(value) => Ok(Cell::Bad),
            CellKind::Text => Ok(Cell::Text(value.to_owned())),
            CellKind::Int if value.is_empty() => Ok(Cell::Null),
            CellKind::Int => Ok(value.parse().map_or(Cell::Bad, Cell::Int)),
        }
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Cell, A::Error> {
        while seq.next_element::<IgnoredAny>()?.is_some() {}
        Ok(Cell::Bad)
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Cell, A::Error> {
        while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
        Ok(Cell::Bad)
    }
}

struct RowSeed<'a> {
    slots: &'a [Option<(usize, Field)>],
    width: usize,
}

impl<'de> DeserializeSeed<'de> for RowSeed<'_> {
    type Value = Vec<Cell>;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Vec<Cell>, D::Error> {
        deserializer.deserialize_seq(self)
    }
}

impl<'de> Visitor<'de> for RowSeed<'_> {
    type Value = Vec<Cell>;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "a row of {} cells", self.slots.len())
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Vec<Cell>, A::Error> {
        let mut cells: Vec<Cell> = (0..self.width).map(|_| Cell::Missing).collect();
        let mut index = 0;
        loop {
            match self.slots.get(index) {
                Some(Some((slot, field))) => {
                    match seq.next_element_seed(CellSeed { field: *field })? {
                        Some(cell) => {
                            if let Some(target) = cells.get_mut(*slot) {
                                *target = cell;
                            }
                        }
                        None => break,
                    }
                }
                Some(None) => {
                    if seq.next_element::<IgnoredAny>()?.is_none() {
                        break;
                    }
                }
                None => {
                    if seq.next_element::<IgnoredAny>()?.is_some() {
                        return Err(fail("it has more cells than columns".to_owned()));
                    }
                    break;
                }
            }
            index += 1;
        }
        if index != self.slots.len() {
            return Err(fail("it has fewer cells than columns".to_owned()));
        }
        Ok(cells)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Dropped {
    pub table: &'static str,
    pub column: &'static str,
    pub count: u64,
    pub rows: bool,
}

fn dropped_weight(count: usize) -> u64 {
    bytes(size_of::<Dropped>()).saturating_mul(bytes(count))
}

fn damaged_weight(count: usize) -> u64 {
    bytes(size_of::<(i64, u64)>())
        .saturating_mul(3)
        .saturating_mul(bytes(count))
}

struct Tally {
    counts: Vec<u64>,
    bad: Vec<usize>,
    damaged: BTreeMap<i64, u64>,
    skip: Option<usize>,
    beside: Option<usize>,
    group: Option<usize>,
}

impl Tally {
    fn of<T: Table>() -> Self {
        let at = |column: Option<&str>| {
            column.and_then(|column| T::FIELDS.iter().position(|field| field.column == column))
        };
        Self {
            counts: vec![0; T::FIELDS.len()],
            bad: Vec::with_capacity(T::FIELDS.len()),
            damaged: BTreeMap::new(),
            skip: at(T::SKIP_EMPTY),
            beside: at(T::SKIP_BESIDE),
            group: at(T::GROUP),
        }
    }

    fn blank(&self, cells: &[Cell]) -> Option<usize> {
        self.skip
            .filter(|at| cells.get(*at).is_some_and(Cell::empty))
    }

    fn silent(&self, cells: &[Cell]) -> bool {
        self.beside
            .is_none_or(|at| cells.get(at).is_some_and(Cell::empty))
    }

    fn group_of(&self, cells: &[Cell]) -> Option<i64> {
        match self.group.and_then(|at| cells.get(at)) {
            Some(Cell::Int(id)) => Some(*id),
            _ => None,
        }
    }

    fn count(&mut self, at: usize) {
        if let Some(count) = self.counts.get_mut(at) {
            *count = count.saturating_add(1);
        }
    }

    fn damage(&mut self, group: Option<i64>, budget: &Budget) -> bool {
        let Some(id) = group else {
            return true;
        };
        if let Some(count) = self.damaged.get_mut(&id) {
            *count = count.saturating_add(1);
            return true;
        }
        if !budget.charge(damaged_weight(1)) {
            return false;
        }
        self.damaged.insert(id, 1);
        true
    }

    fn dropped<T: Table>(&self) -> Vec<Dropped> {
        T::FIELDS
            .iter()
            .zip(&self.counts)
            .filter(|(_, count)| **count > 0)
            .map(|(field, count)| Dropped {
                table: T::NAME,
                column: field.column,
                count: *count,
                rows: field.need != Need::Optional,
            })
            .collect()
    }
}

struct RowsSeed<'a, T> {
    slots: &'a [Option<(usize, Field)>],
    limit: usize,
    budget: &'a Budget,
    tally: &'a mut Tally,
    marker: PhantomData<T>,
}

impl<'de, T: Table> DeserializeSeed<'de> for RowsSeed<'_, T> {
    type Value = Vec<T>;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Vec<T>, D::Error> {
        deserializer.deserialize_seq(self)
    }
}

impl<'de, T: Table> Visitor<'de> for RowsSeed<'_, T> {
    type Value = Vec<T>;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "at most {} rows", self.limit)
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Vec<T>, A::Error> {
        let tally = self.tally;
        let mut rows = Vec::new();
        let mut read = 0;
        loop {
            let index = read + 1;
            if read == self.limit {
                if seq.next_element::<IgnoredAny>()?.is_some() {
                    return Err(fail(format!(
                        "the table holds more than {} rows",
                        self.limit
                    )));
                }
                break;
            }
            let seed = RowSeed {
                slots: self.slots,
                width: T::FIELDS.len(),
            };
            let cells = match seq.next_element_seed(seed) {
                Ok(Some(cells)) => cells,
                Ok(None) => break,
                Err(error) => {
                    locate("row", index);
                    return Err(error);
                }
            };
            read = index;
            if let Some(at) = tally.blank(&cells) {
                if tally.silent(&cells) {
                    continue;
                }
                tally.count(at);
                let group = tally.group_of(&cells);
                if !tally.damage(group, self.budget) {
                    return Err(fail(format!("row {index}: over the budget")));
                }
                continue;
            }
            tally.bad.clear();
            tally.bad.extend(
                cells
                    .iter()
                    .enumerate()
                    .filter(|(_, cell)| matches!(cell, Cell::Bad))
                    .map(|(at, _)| at),
            );
            let group = tally.group_of(&cells);
            let row = match T::build(cells) {
                Ok(row) => row,
                Err(column) => {
                    if let Some(at) = T::FIELDS.iter().position(|field| field.column == column) {
                        tally.count(at);
                    }
                    if !tally.damage(group, self.budget) {
                        return Err(fail(format!("row {index}: over the budget")));
                    }
                    continue;
                }
            };
            let bad = std::mem::take(&mut tally.bad);
            for at in &bad {
                tally.count(*at);
            }
            tally.bad = bad;
            if !self.budget.charge(row.weight()) {
                return Err(fail(format!("row {index}: over the budget")));
            }
            rows.push(row);
        }
        rows.shrink_to_fit();
        Ok(rows)
    }
}

struct TableSeed<'a, T> {
    rows: RowsSeed<'a, T>,
}

impl<'de, T: Table> DeserializeSeed<'de> for TableSeed<'_, T> {
    type Value = Vec<T>;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Vec<T>, D::Error> {
        deserializer.deserialize_map(self)
    }
}

impl<'de, T: Table> Visitor<'de> for TableSeed<'_, T> {
    type Value = Vec<T>;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("an object with columns and rows")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Vec<T>, A::Error> {
        let mut rows = None;
        let mut seed = Some(self.rows);
        while let Some(key) = map.next_key_seed(KeySeed(&["rows"]))? {
            if key.is_none() {
                map.next_value::<IgnoredAny>()?;
                continue;
            }
            let Some(seed) = seed.take() else {
                return Err(fail("the rows appear twice".to_owned()));
            };
            rows = Some(map.next_value_seed(seed)?);
        }
        rows.ok_or_else(|| fail("the rows are missing".to_owned()))
    }
}

#[derive(Deserialize)]
struct Head {
    #[serde(deserialize_with = "columns")]
    columns: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unreadable {
    pub member: String,
    pub table: &'static str,
    pub column: &'static str,
}

pub(crate) struct Parsed<T> {
    pub(crate) rows: Vec<T>,
    pub(crate) dropped: Vec<Dropped>,
    pub(crate) damaged: BTreeMap<i64, u64>,
}

pub(crate) fn table<T: Table>(
    member: &str,
    bytes: &[u8],
    limits: &Limits,
    budget: &Budget,
) -> Result<Result<Parsed<T>, Unreadable>, ArchiveError> {
    let head: Head = parsing(member, budget, || serde_json::from_slice(bytes))?;
    let mut slots = Vec::with_capacity(head.columns.len());
    let mut found = vec![false; T::FIELDS.len()];
    for (index, column) in head.columns.iter().enumerate() {
        if head
            .columns
            .get(..index)
            .is_some_and(|before| before.contains(column))
        {
            return Err(ArchiveError::Json {
                member: member.to_owned(),
                reason: format!("the column {} appears twice", shown(column)),
            });
        }
        let slot = T::FIELDS
            .iter()
            .position(|field| field.column == column)
            .and_then(|position| Some((position, *T::FIELDS.get(position)?)));
        if let Some((position, _)) = slot
            && let Some(flag) = found.get_mut(position)
        {
            *flag = true;
        }
        slots.push(slot);
    }
    if let Some(field) = T::FIELDS
        .iter()
        .zip(&found)
        .find(|(field, found)| field.need == Need::Required && !**found)
        .map(|(field, _)| field)
    {
        return Ok(Err(Unreadable {
            member: member.to_owned(),
            table: T::NAME,
            column: field.column,
        }));
    }
    let mut tally = Tally::of::<T>();
    let rows = parsing(member, budget, || {
        let mut deserializer = serde_json::Deserializer::from_slice(bytes);
        let rows = TableSeed {
            rows: RowsSeed::<T> {
                slots: &slots,
                limit: limits.rows,
                budget,
                tally: &mut tally,
                marker: PhantomData,
            },
        }
        .deserialize(&mut deserializer)?;
        deserializer.end()?;
        Ok(rows)
    })?;
    let dropped = tally.dropped::<T>();
    if !budget.charge(dropped_weight(dropped.len())) {
        return Err(budget.refusal(member));
    }
    Ok(Ok(Parsed {
        rows,
        dropped,
        damaged: tally.damaged,
    }))
}

fn entries<'de, T: Deserialize<'de> + Weigh>(
    member: &str,
    bytes: &'de [u8],
    limits: &Limits,
    budget: &Budget,
    label: &'static str,
) -> Result<Vec<T>, ArchiveError> {
    parsing(member, budget, || {
        let mut deserializer = serde_json::Deserializer::from_slice(bytes);
        let items = ListVisitor::<T> {
            limit: limits.rows,
            label,
            budget: Some(budget),
            marker: PhantomData,
        }
        .deserialize(&mut deserializer)?;
        deserializer.end()?;
        Ok(items)
    })
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Mailbox {
    #[serde(deserialize_with = "text")]
    pub address: String,
    pub hash: Secret,
}

impl Weigh for Mailbox {
    fn weight(&self) -> u64 {
        bytes(size_of::<Self>())
            .saturating_add(length(&self.address))
            .saturating_add(length(&self.hash.0))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct BindZone {
    #[serde(deserialize_with = "text")]
    pub zone: String,
    #[serde(default, deserialize_with = "text_opt")]
    pub file: Option<String>,
    #[serde(default)]
    pub masters: Masters,
    #[serde(default, rename = "type", deserialize_with = "text_opt")]
    pub kind: Option<String>,
}

impl Weigh for BindZone {
    fn weight(&self) -> u64 {
        [
            bytes(size_of::<Self>()),
            length(&self.zone),
            optional(self.file.as_ref()),
            optional(self.kind.as_ref()),
            strings(&self.masters.kept),
        ]
        .into_iter()
        .fold(0, u64::saturating_add)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Masters {
    pub kept: Vec<String>,
    pub listed: u64,
    pub unreadable: u64,
}

impl<'de> Deserialize<'de> for Masters {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_seq(MastersVisitor)
    }
}

struct MastersVisitor;

impl<'de> Visitor<'de> for MastersVisitor {
    type Value = Masters;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a list of masters")
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Masters, A::Error> {
        let mut masters = Masters::default();
        loop {
            let index = masters.listed.saturating_add(1);
            if masters.kept.len() == MASTERS {
                if seq.next_element::<IgnoredAny>()?.is_none() {
                    break;
                }
            } else {
                match seq.next_element_seed(MasterSeed) {
                    Ok(Some(Some(master))) => masters.kept.push(master),
                    Ok(Some(None)) => masters.unreadable = masters.unreadable.saturating_add(1),
                    Ok(None) => break,
                    Err(error) => {
                        locate("master", usize::try_from(index).unwrap_or(usize::MAX));
                        return Err(error);
                    }
                }
            }
            masters.listed = index;
        }
        masters.kept.shrink_to_fit();
        Ok(masters)
    }
}

struct MasterSeed;

impl<'de> DeserializeSeed<'de> for MasterSeed {
    type Value = Option<String>;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
        deserializer.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for MasterSeed {
    type Value = Option<String>;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a master")
    }

    fn visit_str<E: de::Error>(self, value: &str) -> Result<Self::Value, E> {
        Ok((!text_refused(value)).then(|| value.to_owned()))
    }

    fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
        Ok(None)
    }

    fn visit_none<E: de::Error>(self) -> Result<Self::Value, E> {
        Ok(None)
    }

    fn visit_bool<E: de::Error>(self, _: bool) -> Result<Self::Value, E> {
        Ok(None)
    }

    fn visit_i64<E: de::Error>(self, _: i64) -> Result<Self::Value, E> {
        Ok(None)
    }

    fn visit_u64<E: de::Error>(self, _: u64) -> Result<Self::Value, E> {
        Ok(None)
    }

    fn visit_f64<E: de::Error>(self, _: f64) -> Result<Self::Value, E> {
        Ok(None)
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
        while seq.next_element::<IgnoredAny>()?.is_some() {}
        Ok(None)
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
        Ok(None)
    }
}

#[derive(Clone, Default, PartialEq, Eq)]
pub struct Bind {
    pub zones: Vec<BindZone>,
    files: BTreeMap<String, Vec<u8>>,
}

impl Bind {
    pub fn file(&self, zone: &BindZone) -> Option<&[u8]> {
        zone.file
            .as_ref()
            .and_then(|file| self.files.get(file))
            .map(Vec::as_slice)
    }
}

impl fmt::Debug for Bind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Bind")
            .field("zones", &self.zones)
            .field(
                "files",
                &self
                    .files
                    .iter()
                    .map(|(name, bytes)| (name.as_str(), bytes.len()))
                    .collect::<Vec<_>>(),
            )
            .finish()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Panel {
    pub users: Option<Vec<User>>,
    pub userprops: Option<Vec<UserProp>>,
    pub domain: Option<Vec<Domain>>,
    pub dnssec: Option<Vec<DnssecDomain>>,
    pub webdomain: Option<Vec<WebDomain>>,
    pub webdomain_alias: Option<Vec<WebDomainAlias>>,
    pub webdomain_ipaddr: Option<Vec<WebDomainAddress>>,
    pub ipaddr: Option<Vec<Address>>,
    pub emaildomain: Option<Vec<MailDomain>>,
    pub email: Option<Vec<Mail>>,
    pub email_alias: Option<Vec<MailAlias>>,
    pub email_forward: Option<Vec<MailForward>>,
    pub email_responder: Option<Vec<MailResponder>>,
    pub db_server: Option<Vec<DbServer>>,
    pub db_assign: Option<Vec<DbAssign>>,
    pub db_cache: Option<Vec<DbCache>>,
    pub sslcert: Option<Vec<Certificate>>,
    pub ftp_users: Option<Vec<FtpUser>>,
    pub slave_servers: Option<Vec<SlaveServer>>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Pdns {
    pub domains: Option<Vec<PdnsDomain>>,
    pub records: Option<Vec<PdnsRecord>>,
    pub signed: Option<Vec<PdnsSigned>>,
}

struct Reading<'a> {
    limits: &'a Limits,
    budget: Budget,
    unreadable: Vec<Unreadable>,
    dropped: Vec<Dropped>,
    damaged: BTreeMap<i64, u64>,
}

impl Reading<'_> {
    fn table<T: Table>(
        &mut self,
        slot: &mut Option<Vec<T>>,
        member: &str,
        bytes: &[u8],
    ) -> Result<(), ArchiveError> {
        match table::<T>(member, bytes, self.limits, &self.budget)? {
            Ok(parsed) => {
                *slot = Some(parsed.rows);
                self.dropped.extend(parsed.dropped);
                for (id, count) in parsed.damaged {
                    let total = self.damaged.entry(id).or_default();
                    *total = total.saturating_add(count);
                }
            }
            Err(unreadable) => self.unreadable.push(unreadable),
        }
        Ok(())
    }

    fn panel(
        &mut self,
        panel: &mut Panel,
        table_name: &str,
        member: &str,
        bytes: &[u8],
    ) -> Result<bool, ArchiveError> {
        macro_rules! dispatch {
            ($($field:ident: $row:ty),* $(,)?) => {
                $(
                    if table_name == <$row as Table>::NAME {
                        self.table::<$row>(&mut panel.$field, member, bytes)?;
                        return Ok(true);
                    }
                )*
            };
        }
        dispatch!(
            users: User,
            userprops: UserProp,
            domain: Domain,
            dnssec: DnssecDomain,
            webdomain: WebDomain,
            webdomain_alias: WebDomainAlias,
            webdomain_ipaddr: WebDomainAddress,
            ipaddr: Address,
            emaildomain: MailDomain,
            email: Mail,
            email_alias: MailAlias,
            email_forward: MailForward,
            email_responder: MailResponder,
            db_server: DbServer,
            db_assign: DbAssign,
            db_cache: DbCache,
            sslcert: Certificate,
            ftp_users: FtpUser,
            slave_servers: SlaveServer,
        );
        Ok(false)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub manifest: Manifest,
    pub members: Vec<Member>,
    pub panel: Panel,
    pub pdns: Pdns,
    pub bind: Option<Bind>,
    pub mail: Option<Vec<Mailbox>>,
    pub unread: Vec<String>,
    pub unreadable: Vec<Unreadable>,
    pub dropped: Vec<Dropped>,
    pub records_damaged: BTreeMap<i64, u64>,
    typed: u64,
}

impl Snapshot {
    pub fn typed(&self) -> u64 {
        self.typed
    }

    #[cfg(test)]
    pub(crate) fn weight(&self) -> u64 {
        fn rows<T: Weigh>(rows: Option<&Vec<T>>) -> u64 {
            rows.map_or(0, |rows| {
                rows.iter().map(Weigh::weight).fold(0, u64::saturating_add)
            })
        }
        let panel = &self.panel;
        [
            self.manifest.weight(),
            self.members
                .iter()
                .map(Member::weight)
                .fold(0, u64::saturating_add),
            rows(panel.users.as_ref()),
            rows(panel.userprops.as_ref()),
            rows(panel.domain.as_ref()),
            rows(panel.dnssec.as_ref()),
            rows(panel.webdomain.as_ref()),
            rows(panel.webdomain_alias.as_ref()),
            rows(panel.webdomain_ipaddr.as_ref()),
            rows(panel.ipaddr.as_ref()),
            rows(panel.emaildomain.as_ref()),
            rows(panel.email.as_ref()),
            rows(panel.email_alias.as_ref()),
            rows(panel.email_forward.as_ref()),
            rows(panel.email_responder.as_ref()),
            rows(panel.db_server.as_ref()),
            rows(panel.db_assign.as_ref()),
            rows(panel.db_cache.as_ref()),
            rows(panel.sslcert.as_ref()),
            rows(panel.ftp_users.as_ref()),
            rows(panel.slave_servers.as_ref()),
            rows(self.pdns.domains.as_ref()),
            rows(self.pdns.records.as_ref()),
            rows(self.pdns.signed.as_ref()),
            rows(self.bind.as_ref().map(|bind| &bind.zones)),
            rows(self.mail.as_ref()),
            dropped_weight(self.dropped.len()),
            damaged_weight(self.records_damaged.len()),
        ]
        .into_iter()
        .fold(0, u64::saturating_add)
    }

    pub fn from_archive(archive: Archive, limits: &Limits) -> Result<Self, ArchiveError> {
        let Archive {
            manifest,
            members,
            metadata,
            typed,
        } = archive;
        let mut reading = Reading {
            limits,
            budget: Budget::new(limits.typed, typed),
            unreadable: Vec::new(),
            dropped: Vec::new(),
            damaged: BTreeMap::new(),
        };
        let mut panel = Panel::default();
        let mut pdns = Pdns::default();
        let mut index = None;
        let mut zone_files = BTreeMap::new();
        let mut mail = None;
        let mut unread = Vec::new();
        for (name, bytes) in metadata {
            let table_name = name
                .strip_prefix("panel/")
                .and_then(|rest| rest.strip_suffix(".json"));
            match name.as_str() {
                "dns/pdns/domains.json" => reading.table(&mut pdns.domains, &name, &bytes)?,
                "dns/pdns/records.json" => reading.table(&mut pdns.records, &name, &bytes)?,
                "dns/pdns/signed.json" => reading.table(&mut pdns.signed, &name, &bytes)?,
                BIND_INDEX => {
                    index = Some(entries::<BindZone>(
                        &name,
                        &bytes,
                        limits,
                        &reading.budget,
                        "zone",
                    )?);
                }
                PASSWD => {
                    mail = Some(entries::<Mailbox>(
                        &name,
                        &bytes,
                        limits,
                        &reading.budget,
                        "entry",
                    )?);
                }
                _ if archive::zone_file(&name) => {
                    zone_files.insert(name, bytes);
                    continue;
                }
                _ => match table_name {
                    Some(table_name) if reading.panel(&mut panel, table_name, &name, &bytes)? => {}
                    _ => unread.push(name),
                },
            }
            drop(bytes);
        }
        let bind = match index {
            Some(zones) => {
                let mut files = BTreeMap::new();
                for zone in &zones {
                    let Some(file) = &zone.file else { continue };
                    if files.contains_key(file) {
                        continue;
                    }
                    let Some(bytes) = zone_files.remove(file) else {
                        return Err(ArchiveError::Json {
                            member: BIND_INDEX.to_owned(),
                            reason: format!(
                                "the zone {} names the file {}, which the archive does not carry",
                                shown(&zone.zone),
                                shown(file)
                            ),
                        });
                    };
                    files.insert(file.clone(), bytes);
                }
                Some(Bind { zones, files })
            }
            None => None,
        };
        unread.extend(zone_files.into_keys());
        unread.sort();
        Ok(Self {
            manifest,
            members,
            panel,
            pdns,
            bind,
            mail,
            unread,
            unreadable: reading.unreadable,
            dropped: reading.dropped,
            records_damaged: reading.damaged,
            typed: reading.budget.used(),
        })
    }
}

pub fn read<R: Read>(reader: R, size: u64, limits: &Limits) -> Result<Snapshot, ArchiveError> {
    let archive = archive::read(reader, size, limits)?;
    Snapshot::from_archive(archive, limits)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::testing::{Tar, table_json};

    type Case = (
        &'static str,
        Tar,
        Limits,
        fn(&Result<Snapshot, ArchiveError>) -> bool,
    );

    fn snapshot(tar: Tar) -> Result<Snapshot, ArchiveError> {
        let bytes = tar.finish();
        read(bytes.as_slice(), bytes.len() as u64, &Limits::default())
    }

    #[test]
    fn missing_optional_columns_read_as_none_and_unknown_ones_are_ignored() {
        let users = table_json(
            &["name", "color", "id", "level"],
            json!([["alice", "red", 1, "16"], ["bob", ["nested"], "2", null]]),
        );
        let records = table_json(
            &["domain_id", "name", "type", "content", "prio"],
            json!([
                [1, "www.example.org", "A", "192.0.2.1", null],
                ["1", "", "MX", "mail.example.org", 10.0]
            ]),
        );
        let snapshot = snapshot(
            Tar::new()
                .file("panel/users.json", &users)
                .file("dns/pdns/records.json", &records)
                .file("panel/unknown_table.json", b"[]"),
        )
        .unwrap();
        assert_eq!(snapshot.typed(), snapshot.weight());
        let users = snapshot.panel.users.unwrap();
        assert_eq!(
            users[0],
            User {
                id: 1,
                name: "alice".to_owned(),
                active: None,
                level: Some(16),
                home: None,
                fullname: None,
                uid: None,
                gid: None,
                shell: None,
                parent: None,
                owner: None,
                damaged: Damaged::default(),
            }
        );
        assert_eq!((users[1].id, users[1].level), (2, None));
        let records = snapshot.pdns.records.unwrap();
        assert_eq!(records[1].prio, Some(10));
        assert_eq!(records[1].kind, "MX");
        assert_eq!(records[0].ttl, None);
        assert_eq!(snapshot.panel.domain, None);
        assert_eq!(snapshot.unread, ["panel/unknown_table.json"]);
        assert_eq!(snapshot.dropped, []);
    }

    fn dropped(table: &'static str, column: &'static str, count: u64, rows: bool) -> Dropped {
        Dropped {
            table,
            column,
            count,
            rows,
        }
    }

    #[test]
    fn a_damaged_cell_empties_an_optional_value_or_leaves_its_row_out() {
        let long = "a".repeat(STRING + 1);
        let users = table_json(
            &["id", "name", "level", "home", "fullname"],
            json!([
                [1, "a", "x", null, null],
                [2, "b", 1.5, null, null],
                [3, "c", 18_446_744_073_709_551_615_u64, null, null],
                [4, "d", null, ["nested", [1]], null],
                [5, "e", null, {"a": {"b": 1}}, null],
                [6, long, null, null, null],
                [7, true, null, null, null],
                [null, "f", null, null, null],
                ["x", "g", null, null, null],
                [9.5, "h", null, null, null],
                [10, "i", null, "a\u{0}b", 42],
                [11, "j", 16, "/home/j", null]
            ]),
        );
        let snapshot = snapshot(Tar::new().file("panel/users.json", &users)).unwrap();
        assert_eq!(snapshot.typed(), snapshot.weight());
        let users = snapshot.panel.users.as_ref().unwrap();
        let read: Vec<(i64, Option<i64>, Option<&str>)> = users
            .iter()
            .map(|user| (user.id, user.level, user.home.as_deref()))
            .collect();
        assert_eq!(
            read,
            [
                (1, None, None),
                (2, None, None),
                (3, None, None),
                (4, None, None),
                (5, None, None),
                (10, None, None),
                (11, Some(16), Some("/home/j"))
            ]
        );
        assert_eq!(users[5].fullname.as_deref(), Some("42"));
        assert_eq!(
            snapshot.dropped,
            [
                dropped("users", "id", 3, true),
                dropped("users", "name", 2, true),
                dropped("users", "level", 3, false),
                dropped("users", "home", 3, false),
            ]
        );
    }

    fn records_of(rows: serde_json::Value) -> Snapshot {
        let records = table_json(
            &[
                "domain_id",
                "name",
                "type",
                "content",
                "ttl",
                "prio",
                "disabled",
            ],
            rows,
        );
        let snapshot = snapshot(Tar::new().file("dns/pdns/records.json", &records)).unwrap();
        assert_eq!(snapshot.typed(), snapshot.weight());
        snapshot
    }

    fn names_of(snapshot: &Snapshot) -> Vec<&str> {
        snapshot
            .pdns
            .records
            .iter()
            .flatten()
            .map(|record| record.name.as_str())
            .collect()
    }

    #[test]
    fn a_record_without_a_readable_name_type_or_content_is_left_out_but_an_ent_goes_silently() {
        let snapshot = records_of(json!([
            [1, "a.example.org", null, null, null, null, 0],
            [1, "b.example.org", "", null, null, null, 0],
            [1, "c.example.org", " ", null, null, null, 0],
            [null, "d.example.org", null, null, null, null, 0],
            [3, "t.example.org", null, "192.0.2.1", 300, null, 0],
            [3, "u.example.org", " ", "192.0.2.1", 300, null, 0],
            [1, null, "A", "192.0.2.1", 300, null, 0],
            [1, ["e"], "A", "192.0.2.1", 300, null, 0],
            [1, "f.example.org", true, "192.0.2.1", 300, null, 0],
            [2, "g.example.net", "A", null, 300, null, 0],
            [2, "h.example.net", "TXT", {"a": 1}, 300, null, 0],
            [null, "x.example.org", "A", "192.0.2.1", 300, null, 0],
            [{"id": 1}, "y.example.org", "A", "192.0.2.1", 300, null, 0],
            [1, "ok.example.org", "A", "192.0.2.2", 300, null, 0]
        ]));
        assert_eq!(names_of(&snapshot), ["ok.example.org"]);
        assert_eq!(
            snapshot.dropped,
            [
                dropped("records", "domain_id", 2, true),
                dropped("records", "name", 2, true),
                dropped("records", "type", 3, true),
                dropped("records", "content", 2, true),
            ]
        );
        assert_eq!(
            snapshot.records_damaged,
            BTreeMap::from([(1, 3), (2, 2), (3, 2)])
        );
    }

    #[test]
    fn a_damaged_ttl_prio_or_disabled_leaves_the_record_out_and_a_null_one_is_normal() {
        let snapshot = records_of(json!([
            [1, "a.example.org", "A", "192.0.2.1", "x", null, 0],
            [1, "b.example.org", "MX", "mail.example.org", 300, 1.5, 0],
            [2, "c.example.net", "A", "192.0.2.1", 300, null, [1]],
            [2, "d.example.net", "A", "192.0.2.1", 300, null, "yes"],
            [
                1,
                "ok.example.org",
                "MX",
                "mail.example.org",
                null,
                null,
                null
            ]
        ]));
        assert_eq!(names_of(&snapshot), ["ok.example.org"]);
        let kept = &snapshot.pdns.records.as_ref().unwrap()[0];
        assert_eq!((kept.ttl, kept.prio, kept.disabled), (None, None, None));
        assert_eq!(
            snapshot.dropped,
            [
                dropped("records", "ttl", 1, true),
                dropped("records", "prio", 1, true),
                dropped("records", "disabled", 2, true),
            ]
        );
        assert_eq!(snapshot.records_damaged, BTreeMap::from([(1, 2), (2, 2)]));
    }

    #[test]
    fn each_rule_of_the_tables_refuses_or_sets_aside_its_member() {
        let long = "a".repeat(STRING + 1);
        let huge = "x".repeat(200_000);
        let cases: Vec<Case> = vec![
            (
                "a missing required column",
                Tar::new().file(
                    "panel/domain.json",
                    &table_json(&["id", "users"], json!([[1, 1]])),
                ),
                Limits::default(),
                |r| {
                    matches!(r, Ok(s) if s.panel.domain.is_none() && s.unreadable == [Unreadable {
                        member: "panel/domain.json".to_owned(),
                        table: "domain",
                        column: "name",
                    }])
                },
            ),
            (
                "a table of records without content",
                Tar::new().file(
                    "dns/pdns/records.json",
                    &table_json(
                        &["domain_id", "name", "type", "ttl"],
                        json!([[1, "a", "A", 1]]),
                    ),
                ),
                Limits::default(),
                |r| {
                    matches!(r, Ok(s) if s.pdns.records.is_none() && s.unreadable == [Unreadable {
                        member: "dns/pdns/records.json".to_owned(),
                        table: "records",
                        column: "content",
                    }])
                },
            ),
            (
                "a required cell that is null",
                Tar::new().file(
                    "panel/users.json",
                    &table_json(&["id", "name"], json!([[1, "a"], [2, null]])),
                ),
                Limits::default(),
                |r| {
                    matches!(r, Ok(s) if s.panel.users.as_ref().is_some_and(|u| u.len() == 1)
                        && s.dropped == [dropped("users", "name", 1, true)])
                },
            ),
            (
                "a duplicate column",
                Tar::new().file(
                    "panel/users.json",
                    &table_json(&["id", "name", "id"], json!([])),
                ),
                Limits::default(),
                |r| matches!(r, Err(ArchiveError::Json { reason, .. }) if reason.contains("the column id appears twice")),
            ),
            (
                "a short row",
                Tar::new().file(
                    "panel/users.json",
                    &table_json(&["id", "name"], json!([[1, "a"], [2]])),
                ),
                Limits::default(),
                |r| matches!(r, Err(ArchiveError::Json { reason, .. }) if reason.starts_with("row 2: it has fewer cells")),
            ),
            (
                "a long row",
                Tar::new().file(
                    "panel/users.json",
                    &table_json(&["id", "name"], json!([[1, "a", 3]])),
                ),
                Limits::default(),
                |r| matches!(r, Err(ArchiveError::Json { reason, .. }) if reason.starts_with("row 1: it has more cells")),
            ),
            (
                "a text over its limit",
                Tar::new().file(
                    "panel/users.json",
                    &table_json(&["id", "name"], json!([[1, "a"], [2, long]])),
                ),
                Limits::default(),
                |r| {
                    matches!(r, Ok(s) if s.panel.users.as_ref().is_some_and(|u| u.len() == 1)
                        && s.dropped == [dropped("users", "name", 1, true)])
                },
            ),
            (
                "a text with U+0000",
                Tar::new().file(
                    "panel/users.json",
                    &table_json(&["id", "name"], json!([[1, "a\u{0}b"]])),
                ),
                Limits::default(),
                |r| {
                    matches!(r, Ok(s) if s.panel.users.as_ref().is_some_and(Vec::is_empty)
                        && s.dropped == [dropped("users", "name", 1, true)])
                },
            ),
            (
                "a column name over the text limit",
                Tar::new().file("panel/users.json", &table_json(&["id", &long], json!([]))),
                Limits::default(),
                |r| matches!(r, Err(ArchiveError::Json { reason, .. }) if reason.starts_with("column 2: a text longer")),
            ),
            (
                "more rows than the limit",
                Tar::new().file(
                    "panel/users.json",
                    &table_json(&["id", "name"], json!([[1, "a"], [2, "b"]])),
                ),
                Limits {
                    rows: 1,
                    ..Limits::default()
                },
                |r| matches!(r, Err(ArchiveError::Json { reason, .. }) if reason.contains("more than 1 rows")),
            ),
            (
                "more rows than the limit, left out ones included",
                Tar::new().file(
                    "panel/users.json",
                    &table_json(&["id", "name"], json!([[1, null], [2, "b"]])),
                ),
                Limits {
                    rows: 1,
                    ..Limits::default()
                },
                |r| matches!(r, Err(ArchiveError::Json { reason, .. }) if reason.contains("more than 1 rows")),
            ),
            (
                "rows over the typed budget",
                Tar::new().file(
                    "panel/users.json",
                    &table_json(&["id", "name"], json!([[1, "a"], [2, "b"]])),
                ),
                Limits {
                    typed: 1000,
                    ..Limits::default()
                },
                |r| matches!(r, Err(ArchiveError::Refused { member, reason: Refusal::Typed { limit: 1000 } }) if member == "panel/users.json"),
            ),
            (
                "more masters than the limit",
                Tar::new().file(
                    BIND_INDEX,
                    json!([{"zone": "example.org", "masters": vec!["192.0.2.1"; 17]}])
                        .to_string()
                        .as_bytes(),
                ),
                Limits::default(),
                |r| {
                    matches!(r, Ok(s) if s.bind.as_ref().is_some_and(|b| {
                        b.zones[0].masters.kept.len() == 16 && b.zones[0].masters.listed == 17
                    }))
                },
            ),
            (
                "masters that are no text",
                Tar::new().file(
                    BIND_INDEX,
                    json!([{"zone": "example.org", "masters": ["192.0.2.1", 5, null, ["x"], "a\u{0}b"]}])
                        .to_string()
                        .as_bytes(),
                ),
                Limits::default(),
                |r| {
                    matches!(r, Ok(s) if s.bind.as_ref().is_some_and(|b| {
                        let masters = &b.zones[0].masters;
                        masters.kept == ["192.0.2.1"] && masters.unreadable == 4 && masters.listed == 5
                    }))
                },
            ),
            (
                "a broken table",
                Tar::new().file(
                    "panel/users.json",
                    b"{\"columns\": [\"id\"], \"rows\": [[1]",
                ),
                Limits::default(),
                |r| matches!(r, Err(ArchiveError::Json { reason, .. }) if reason.starts_with("it ends early")),
            ),
            (
                "a value in an error",
                Tar::new().file(
                    "panel/users.json",
                    json!({"columns": huge}).to_string().as_bytes(),
                ),
                Limits::default(),
                |r| matches!(r, Err(ArchiveError::Json { reason, .. }) if reason.len() < 200),
            ),
        ];
        for (rule, tar, limits, expected) in cases {
            let bytes = tar.finish();
            let result = read(bytes.as_slice(), bytes.len() as u64, &limits);
            assert!(expected(&result), "{rule}: {result:?}");
        }
    }

    #[test]
    fn the_bind_index_carries_the_bytes_of_its_zone_files() {
        let index = json!([
            {"zone": "example.org", "file": "dns/bind/1.zone", "masters": [], "type": "master"},
            {"zone": "example.net", "masters": ["192.0.2.53"], "type": "slave"}
        ]);
        let snapshot = snapshot(
            Tar::new()
                .file("dns/bind/1.zone", b"@ 3600 IN A 192.0.2.1\n")
                .file("dns/bind/2.zone", b"")
                .file(BIND_INDEX, index.to_string().as_bytes()),
        )
        .unwrap();
        let bind = snapshot.bind.as_ref().unwrap();
        assert_eq!(
            bind.file(&bind.zones[0]),
            Some(b"@ 3600 IN A 192.0.2.1\n".as_slice())
        );
        assert_eq!(bind.file(&bind.zones[1]), None);
        assert_eq!(bind.zones[1].masters.kept, ["192.0.2.53"]);
        assert_eq!(bind.zones[1].masters.kept.capacity(), 1);
        assert_eq!(bind.zones[1].masters.listed, 1);
        assert_eq!(snapshot.unread, ["dns/bind/2.zone"]);
        assert_eq!(snapshot.typed(), snapshot.weight());
        let index = json!([{"zone": "example.org", "file": "dns/bind/9.zone"}]);
        let error = snapshot_of(Tar::new().file(BIND_INDEX, index.to_string().as_bytes()));
        assert!(
            matches!(&error, ArchiveError::Json { member, .. } if member == BIND_INDEX),
            "{error}"
        );
    }

    fn snapshot_of(tar: Tar) -> ArchiveError {
        snapshot(tar).unwrap_err()
    }

    #[test]
    fn a_hash_of_the_passwd_file_appears_neither_in_debug_nor_in_errors() {
        let passwd = json!([{"address": "a@example.org", "hash": "$6$salt$SECRET-hash"}]);
        let snapshot = snapshot(Tar::new().file(PASSWD, passwd.to_string().as_bytes())).unwrap();
        let mail = snapshot.mail.as_ref().unwrap();
        assert_eq!(mail[0].hash.expose(), "$6$salt$SECRET-hash");
        assert!(!format!("{snapshot:?}").contains("SECRET"));
        let broken = json!(["$6$salt$SECRET-hash"]);
        let error = snapshot_of(Tar::new().file(PASSWD, broken.to_string().as_bytes()));
        assert!(!format!("{error} {error:?}").contains("SECRET"), "{error}");
    }
}
