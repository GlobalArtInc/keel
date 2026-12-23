use std::collections::BTreeMap;
use std::fmt;
use std::io::Read;
use std::marker::PhantomData;

use serde::Deserialize;
use serde::de::{self, DeserializeSeed, Deserializer, IgnoredAny, MapAccess, SeqAccess, Visitor};

use crate::archive::{self, Archive, ArchiveError, BIND_INDEX, Limits, MANIFEST, Member, Refusal};

pub const FORMAT: &str = "keel-import-mgr5";
pub const VERSION: u32 = 1;
pub const STRING: usize = 4096;
pub const PASSWD: &str = "mail/passwd.json";

const MEMBERS: usize = 200_000;
const COLUMNS: usize = 1024;
const TABLES: usize = 1024;
const PARTS: usize = 16;
const MASTERS: usize = 64;
const SOURCE_ID: usize = 16;
const SECRET_MEMBERS: [&str; 3] = [PASSWD, "mysql/users.json", "panel/ftp_users.json"];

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

struct TextVisitor;

impl Visitor<'_> for TextVisitor {
    type Value = String;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "a text of at most {STRING} bytes")
    }

    fn visit_str<E: de::Error>(self, value: &str) -> Result<String, E> {
        if value.len() > STRING {
            return Err(E::custom(format_args!(
                "a text is longer than {STRING} bytes"
            )));
        }
        Ok(value.to_owned())
    }
}

fn text<'de, D: Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
    deserializer.deserialize_str(TextVisitor)
}

fn text_opt<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<String>, D::Error> {
    Option::<Text>::deserialize(deserializer).map(|text| text.map(|text| text.0))
}

fn texts<'de, const N: usize, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Vec<String>, D::Error> {
    list::<N, D, Text>(deserializer).map(|texts| texts.into_iter().map(|text| text.0).collect())
}

fn list<'de, const N: usize, D: Deserializer<'de>, T: Deserialize<'de>>(
    deserializer: D,
) -> Result<Vec<T>, D::Error> {
    deserializer.deserialize_seq(ListVisitor::<T> {
        limit: N,
        marker: PhantomData,
    })
}

struct ListVisitor<T> {
    limit: usize,
    marker: PhantomData<T>,
}

impl<'de, T: Deserialize<'de>> Visitor<'de> for ListVisitor<T> {
    type Value = Vec<T>;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "a list of at most {} items", self.limit)
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Vec<T>, A::Error> {
        let mut items = Vec::new();
        loop {
            if items.len() == self.limit {
                if seq.next_element::<IgnoredAny>()?.is_some() {
                    return Err(de::Error::custom(format_args!(
                        "a list holds more than {} items",
                        self.limit
                    )));
                }
                return Ok(items);
            }
            match seq.next_element()? {
                Some(item) => items.push(item),
                None => return Ok(items),
            }
        }
    }
}

impl<'de, T: Deserialize<'de>> DeserializeSeed<'de> for ListVisitor<T> {
    type Value = Vec<T>;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Vec<T>, D::Error> {
        deserializer.deserialize_seq(self)
    }
}

struct Columns(Vec<String>);

impl<'de> Deserialize<'de> for Columns {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        texts::<COLUMNS, D>(deserializer).map(Columns)
    }
}

fn schema<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<BTreeMap<String, Vec<String>>, D::Error> {
    struct SchemaVisitor;

    impl<'de> Visitor<'de> for SchemaVisitor {
        type Value = BTreeMap<String, Vec<String>>;

        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            write!(f, "the columns of at most {TABLES} tables")
        }

        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            let mut tables = BTreeMap::new();
            while let Some(Text(table)) = map.next_key()? {
                if tables.len() == TABLES {
                    return Err(de::Error::custom(format_args!(
                        "the schema names more than {TABLES} tables"
                    )));
                }
                let Columns(columns) = map.next_value()?;
                if tables.insert(table, columns).is_some() {
                    return Err(de::Error::custom("the schema names a table twice"));
                }
            }
            Ok(tables)
        }
    }

    deserializer.deserialize_map(SchemaVisitor)
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Manifest {
    #[serde(deserialize_with = "text")]
    pub format: String,
    pub version: u32,
    #[serde(deserialize_with = "text")]
    pub reader: String,
    #[serde(deserialize_with = "text")]
    pub created_at: String,
    pub source: Source,
    #[serde(default, deserialize_with = "texts::<PARTS, _>")]
    pub parts: Vec<String>,
    #[serde(default, deserialize_with = "schema")]
    pub schema: BTreeMap<String, Vec<String>>,
    #[serde(deserialize_with = "list::<MEMBERS, _, _>")]
    pub members: Vec<Listed>,
    #[serde(default, deserialize_with = "list::<MEMBERS, _, _>")]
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

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Skipped {
    #[serde(deserialize_with = "text")]
    pub path: String,
    #[serde(deserialize_with = "text")]
    pub reason: String,
}

impl Manifest {
    pub(crate) fn parse(bytes: &[u8]) -> Result<Self, ArchiveError> {
        let manifest: Self =
            serde_json::from_slice(bytes).map_err(|error| json_error(MANIFEST, &error))?;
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

fn json_error(member: &str, error: &serde_json::Error) -> ArchiveError {
    let reason = if SECRET_MEMBERS.contains(&member) {
        let what = match error.classify() {
            serde_json::error::Category::Io => "cannot be read",
            serde_json::error::Category::Syntax => "is not JSON",
            serde_json::error::Category::Data => "does not have the expected shape",
            serde_json::error::Category::Eof => "ends early",
        };
        format!(
            "it {what} at line {} column {}",
            error.line(),
            error.column()
        )
    } else {
        error.to_string()
    };
    ArchiveError::Json {
        member: member.to_owned(),
        reason,
    }
}

#[derive(Clone, Copy)]
pub(crate) enum CellKind {
    Text,
    Int,
}

#[derive(Clone, Copy)]
pub(crate) struct Field {
    column: &'static str,
    kind: CellKind,
    required: bool,
}

pub(crate) enum Cell {
    Missing,
    Null,
    Text(String),
    Int(i64),
}

impl Cell {
    fn text(self) -> Option<String> {
        match self {
            Self::Text(text) => Some(text),
            Self::Int(number) => Some(number.to_string()),
            Self::Missing | Self::Null => None,
        }
    }

    fn int(self) -> Option<i64> {
        match self {
            Self::Int(number) => Some(number),
            Self::Missing | Self::Null | Self::Text(_) => None,
        }
    }
}

pub(crate) trait Table: Sized {
    const NAME: &'static str;
    const FIELDS: &'static [Field];
    fn build(cells: Vec<Cell>) -> Result<Self, String>;
}

fn null(column: &str) -> String {
    format!("the column {column} is null")
}

macro_rules! field_type {
    (req Text) => { String };
    (opt Text) => { Option<String> };
    (req Int) => { i64 };
    (opt Int) => { Option<i64> };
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

macro_rules! field_required {
    (req) => {
        true
    };
    (opt) => {
        false
    };
}

macro_rules! field_take {
    ($cell:expr, $column:literal, req Text) => {
        $cell.and_then(Cell::text).ok_or_else(|| null($column))?
    };
    ($cell:expr, $column:literal, opt Text) => {
        $cell.and_then(Cell::text)
    };
    ($cell:expr, $column:literal, req Int) => {
        $cell.and_then(Cell::int).ok_or_else(|| null($column))?
    };
    ($cell:expr, $column:literal, opt Int) => {
        $cell.and_then(Cell::int)
    };
    ($cell:expr, $column:literal, opt Secret) => {
        $cell.and_then(Cell::text).map(Secret)
    };
}

macro_rules! table {
    ($row:ident = $table:literal { $($field:ident: $column:literal $need:ident $kind:ident),* $(,)? }) => {
        #[derive(Clone, Debug, PartialEq, Eq)]
        pub struct $row {
            $(pub $field: field_type!($need $kind),)*
        }

        impl Table for $row {
            const NAME: &'static str = $table;
            const FIELDS: &'static [Field] = &[$(Field {
                column: $column,
                kind: field_kind!($kind),
                required: field_required!($need),
            }),*];

            fn build(cells: Vec<Cell>) -> Result<Self, String> {
                let mut cells = cells.into_iter();
                Ok(Self {
                    $($field: field_take!(cells.next(), $column, $need $kind),)*
                })
            }
        }
    };
}

table!(User = "users" {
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

table!(Domain = "domain" {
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

table!(PdnsRecord = "records" {
    domain_id: "domain_id" req Int,
    name: "name" opt Text,
    kind: "type" opt Text,
    content: "content" opt Text,
    ttl: "ttl" opt Int,
    prio: "prio" opt Int,
    disabled: "disabled" opt Int,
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

impl CellSeed {
    fn wrong<E: de::Error>(&self, what: &str) -> E {
        E::custom(format_args!(
            "the column {} holds {what}",
            self.field.column
        ))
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
            CellKind::Text => Err(self.wrong("a boolean")),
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
            CellKind::Int => i64::try_from(value)
                .map(Cell::Int)
                .map_err(|_| self.wrong("a number out of range")),
            CellKind::Text => Ok(Cell::Text(value.to_string())),
        }
    }

    fn visit_f64<E: de::Error>(self, value: f64) -> Result<Cell, E> {
        match self.field.kind {
            CellKind::Int => {
                let whole = value.fract() == 0.0 && value.abs() < 9.0e15;
                if whole {
                    format!("{value:.0}")
                        .parse()
                        .map(Cell::Int)
                        .map_err(|_| self.wrong("a number out of range"))
                } else {
                    Err(self.wrong("a number that is not whole"))
                }
            }
            CellKind::Text => Ok(Cell::Text(value.to_string())),
        }
    }

    fn visit_str<E: de::Error>(self, value: &str) -> Result<Cell, E> {
        match self.field.kind {
            CellKind::Text => {
                if value.len() > STRING {
                    Err(self.wrong(&format!("a text longer than {STRING} bytes")))
                } else {
                    Ok(Cell::Text(value.to_owned()))
                }
            }
            CellKind::Int if value.is_empty() => Ok(Cell::Null),
            CellKind::Int => value
                .parse()
                .map(Cell::Int)
                .map_err(|_| self.wrong("a text that is not a whole number")),
        }
    }

    fn visit_seq<A: SeqAccess<'de>>(self, _seq: A) -> Result<Cell, A::Error> {
        Err(self.wrong("a list"))
    }

    fn visit_map<A: MapAccess<'de>>(self, _map: A) -> Result<Cell, A::Error> {
        Err(self.wrong("an object"))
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
                        return Err(de::Error::custom("a row has more cells than columns"));
                    }
                    break;
                }
            }
            index += 1;
        }
        if index != self.slots.len() {
            return Err(de::Error::custom("a row has fewer cells than columns"));
        }
        Ok(cells)
    }
}

struct RowsSeed<'a, T> {
    slots: &'a [Option<(usize, Field)>],
    limit: usize,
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
        let seed = || RowSeed {
            slots: self.slots,
            width: T::FIELDS.len(),
        };
        let mut rows = Vec::new();
        loop {
            if rows.len() == self.limit {
                if seq.next_element::<IgnoredAny>()?.is_some() {
                    return Err(de::Error::custom(format_args!(
                        "the table holds more than {} rows",
                        self.limit
                    )));
                }
                return Ok(rows);
            }
            let Some(cells) = seq.next_element_seed(seed())? else {
                return Ok(rows);
            };
            let row = T::build(cells).map_err(|reason| {
                de::Error::custom(format_args!("row {}: {reason}", rows.len() + 1))
            })?;
            rows.push(row);
        }
    }
}

struct TableSeed<'a, T> {
    rows: RowsSeed<'a, T>,
}

struct RowsKey(bool);

impl<'de> Deserialize<'de> for RowsKey {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct KeyVisitor;

        impl Visitor<'_> for KeyVisitor {
            type Value = RowsKey;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a key")
            }

            fn visit_str<E: de::Error>(self, value: &str) -> Result<RowsKey, E> {
                Ok(RowsKey(value == "rows"))
            }
        }

        deserializer.deserialize_str(KeyVisitor)
    }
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
        while let Some(RowsKey(is_rows)) = map.next_key()? {
            if !is_rows {
                map.next_value::<IgnoredAny>()?;
                continue;
            }
            let Some(seed) = seed.take() else {
                return Err(de::Error::custom("the rows appear twice"));
            };
            rows = Some(map.next_value_seed(seed)?);
        }
        rows.ok_or_else(|| de::Error::custom("the rows are missing"))
    }
}

#[derive(Deserialize)]
struct Head {
    #[serde(deserialize_with = "texts::<COLUMNS, _>")]
    columns: Vec<String>,
}

pub(crate) fn table<T: Table>(
    member: &str,
    bytes: &[u8],
    limits: &Limits,
) -> Result<Vec<T>, ArchiveError> {
    let head: Head = serde_json::from_slice(bytes).map_err(|error| json_error(member, &error))?;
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
                reason: format!("the column {column} appears twice"),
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
        .find(|(field, found)| field.required && !**found)
        .map(|(field, _)| field)
    {
        return Err(ArchiveError::Column {
            member: member.to_owned(),
            table: T::NAME,
            column: field.column,
        });
    }
    let mut deserializer = serde_json::Deserializer::from_slice(bytes);
    let rows = TableSeed {
        rows: RowsSeed::<T> {
            slots: &slots,
            limit: limits.rows,
            marker: PhantomData,
        },
    }
    .deserialize(&mut deserializer)
    .and_then(|rows| deserializer.end().map(|()| rows))
    .map_err(|error| json_error(member, &error))?;
    Ok(rows)
}

fn entries<'de, T: Deserialize<'de>>(
    member: &str,
    bytes: &'de [u8],
    limits: &Limits,
) -> Result<Vec<T>, ArchiveError> {
    let mut deserializer = serde_json::Deserializer::from_slice(bytes);
    ListVisitor::<T> {
        limit: limits.rows,
        marker: PhantomData,
    }
    .deserialize(&mut deserializer)
    .and_then(|items| deserializer.end().map(|()| items))
    .map_err(|error| json_error(member, &error))
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Mailbox {
    #[serde(deserialize_with = "text")]
    pub address: String,
    pub hash: Secret,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct BindZone {
    #[serde(deserialize_with = "text")]
    pub zone: String,
    #[serde(default, deserialize_with = "text_opt")]
    pub file: Option<String>,
    #[serde(default, deserialize_with = "texts::<MASTERS, _>")]
    pub masters: Vec<String>,
    #[serde(default, rename = "type", deserialize_with = "text_opt")]
    pub kind: Option<String>,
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

impl Panel {
    fn read(
        &mut self,
        table_name: &str,
        member: &str,
        bytes: &[u8],
        limits: &Limits,
    ) -> Result<bool, ArchiveError> {
        macro_rules! dispatch {
            ($($field:ident: $row:ty),* $(,)?) => {
                $(
                    if table_name == <$row as Table>::NAME {
                        self.$field = Some(table::<$row>(member, bytes, limits)?);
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

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Pdns {
    pub domains: Option<Vec<PdnsDomain>>,
    pub records: Option<Vec<PdnsRecord>>,
    pub signed: Option<Vec<PdnsSigned>>,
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
}

impl Snapshot {
    pub fn rows(&self) -> usize {
        fn count<T>(rows: Option<&Vec<T>>) -> usize {
            rows.map_or(0, Vec::len)
        }
        let panel = &self.panel;
        [
            count(panel.users.as_ref()),
            count(panel.userprops.as_ref()),
            count(panel.domain.as_ref()),
            count(panel.dnssec.as_ref()),
            count(panel.webdomain.as_ref()),
            count(panel.webdomain_alias.as_ref()),
            count(panel.webdomain_ipaddr.as_ref()),
            count(panel.ipaddr.as_ref()),
            count(panel.emaildomain.as_ref()),
            count(panel.email.as_ref()),
            count(panel.email_alias.as_ref()),
            count(panel.email_forward.as_ref()),
            count(panel.email_responder.as_ref()),
            count(panel.db_server.as_ref()),
            count(panel.db_assign.as_ref()),
            count(panel.db_cache.as_ref()),
            count(panel.sslcert.as_ref()),
            count(panel.ftp_users.as_ref()),
            count(panel.slave_servers.as_ref()),
            count(self.pdns.domains.as_ref()),
            count(self.pdns.records.as_ref()),
            count(self.pdns.signed.as_ref()),
            self.bind.as_ref().map_or(0, |bind| bind.zones.len()),
            count(self.mail.as_ref()),
        ]
        .into_iter()
        .sum()
    }

    pub fn from_archive(archive: Archive, limits: &Limits) -> Result<Self, ArchiveError> {
        let Archive {
            manifest,
            members,
            metadata,
        } = archive;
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
                "dns/pdns/domains.json" => pdns.domains = Some(table(&name, &bytes, limits)?),
                "dns/pdns/records.json" => pdns.records = Some(table(&name, &bytes, limits)?),
                "dns/pdns/signed.json" => pdns.signed = Some(table(&name, &bytes, limits)?),
                BIND_INDEX => index = Some(entries::<BindZone>(&name, &bytes, limits)?),
                PASSWD => mail = Some(entries::<Mailbox>(&name, &bytes, limits)?),
                _ if archive::zone_file(&name) => {
                    zone_files.insert(name, bytes);
                }
                _ => match table_name {
                    Some(table_name) if panel.read(table_name, &name, &bytes, limits)? => {}
                    _ => unread.push(name),
                },
            }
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
                                "the zone {} names the file {file}, which the archive does not carry",
                                zone.zone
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
                ["1", "", "", null, 10.0]
            ]),
        );
        let snapshot = snapshot(
            Tar::new()
                .file("panel/users.json", &users)
                .file("dns/pdns/records.json", &records)
                .file("panel/unknown_table.json", b"[]"),
        )
        .unwrap();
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
            }
        );
        assert_eq!((users[1].id, users[1].level), (2, None));
        let records = snapshot.pdns.records.unwrap();
        assert_eq!(records[1].prio, Some(10));
        assert_eq!(records[1].kind.as_deref(), Some(""));
        assert_eq!(records[0].ttl, None);
        assert_eq!(snapshot.panel.domain, None);
        assert_eq!(snapshot.unread, ["panel/unknown_table.json"]);
    }

    #[test]
    fn a_missing_required_column_names_the_table_and_the_column() {
        let domain = table_json(&["id", "users"], json!([[1, 1]]));
        let error = snapshot(Tar::new().file("panel/domain.json", &domain)).unwrap_err();
        assert!(
            matches!(&error, ArchiveError::Column { member, table: "domain", column: "name" } if member == "panel/domain.json"),
            "{error}"
        );
        let users = table_json(&["id", "name"], json!([[1, null]]));
        let error = snapshot(Tar::new().file("panel/users.json", &users)).unwrap_err();
        assert!(
            error.to_string().contains("row 1: the column name is null"),
            "{error}"
        );
    }

    #[test]
    fn a_text_or_a_row_count_over_its_limit_is_refused() {
        let long = "a".repeat(STRING + 1);
        let users = table_json(&["id", "name"], json!([[1, long]]));
        let error = snapshot(Tar::new().file("panel/users.json", &users)).unwrap_err();
        assert!(matches!(error, ArchiveError::Json { .. }), "{error}");
        let users = table_json(&["id", "name"], json!([[1, "a"], [2, "b"]]));
        let bytes = Tar::new().file("panel/users.json", &users).finish();
        let limits = Limits {
            rows: 1,
            ..Limits::default()
        };
        let error = read(bytes.as_slice(), bytes.len() as u64, &limits).unwrap_err();
        assert!(error.to_string().contains("more than 1 rows"), "{error}");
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
        let bind = snapshot.bind.unwrap();
        assert_eq!(
            bind.file(&bind.zones[0]),
            Some(b"@ 3600 IN A 192.0.2.1\n".as_slice())
        );
        assert_eq!(bind.file(&bind.zones[1]), None);
        assert_eq!(bind.zones[1].masters, ["192.0.2.53"]);
        assert_eq!(snapshot.unread, ["dns/bind/2.zone"]);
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
