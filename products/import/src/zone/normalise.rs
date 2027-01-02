use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};
use std::net::{Ipv4Addr, Ipv6Addr};
use std::ops::RangeInclusive;
use std::rc::Rc;

use keel::types::{Check, is_alias_target, quote_text};

use super::master::{self, decode};
use super::{
    DISPLAY_MAX, EXPIRE_MAX, EXPIRE_MIN, LABEL_MAX, MINIMUM_MAX, MINIMUM_MIN, OWNER_MAX,
    PROBLEMS_MAX, PlannedRecord, PlannedZone, Problem, REFRESH_MAX, REFRESH_MIN, RETRY_MAX,
    RETRY_MIN, RecordKind, Severity, Soa, TTL_DEFAULT, TTL_MAX, TTL_MIN, VALUE_MAX, ZONE_NAME_MIN,
    ZONE_PROBLEMS,
};

const APEX: &str = "@";
const SOA: &str = "SOA";
const NOWHERE: &str = ".";
const CHARACTER_STRING: usize = 255;
const CAA_TAG: usize = 15;
const ELLIPSIS: &str = "...";
const GENERIC: &[u8] = b"\\#";
const SEVERITIES: usize = 3;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Name(pub(super) Vec<Vec<u8>>);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Syntax {
    Master,
    Content,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Token {
    pub(super) raw: Vec<u8>,
    pub(super) quoted: bool,
}

pub(super) struct Source {
    pub(super) line: Option<usize>,
    pub(super) owner: Name,
    pub(super) ttl: Option<i64>,
    pub(super) kind: String,
    pub(super) rdata: Vec<Token>,
    pub(super) origin: Rc<Name>,
    pub(super) syntax: Syntax,
    pub(super) broken: bool,
}

#[derive(Default)]
pub(super) struct Problems {
    sequence: usize,
    kept: [Vec<(usize, Problem)>; SEVERITIES],
    suppressed: usize,
    worst: Option<Severity>,
}

impl Problems {
    pub(super) fn push(
        &mut self,
        severity: Severity,
        key: &'static str,
        params: Vec<(&'static str, String)>,
    ) {
        self.keep(PROBLEMS_MAX - ZONE_PROBLEMS, severity, key, params);
    }

    pub(super) fn push_zone(
        &mut self,
        severity: Severity,
        key: &'static str,
        params: Vec<(&'static str, String)>,
    ) {
        self.keep(PROBLEMS_MAX, severity, key, params);
    }

    fn keep(
        &mut self,
        limit: usize,
        severity: Severity,
        key: &'static str,
        params: Vec<(&'static str, String)>,
    ) {
        let kept: usize = self.kept.iter().map(Vec::len).sum();
        if kept >= limit {
            let lower = self.kept[..rank(severity)]
                .iter_mut()
                .find(|list| !list.is_empty())
                .and_then(Vec::pop);
            match lower {
                Some((_, evicted)) => self.suppress(evicted.severity),
                None => {
                    self.suppress(severity);
                    return;
                }
            }
        }
        let problem = Problem {
            severity,
            key,
            params: params
                .into_iter()
                .map(|(name, value)| (name, display(value.as_bytes())))
                .collect(),
        };
        self.kept[rank(severity)].push((self.sequence, problem));
        self.sequence += 1;
    }

    fn suppress(&mut self, severity: Severity) {
        self.suppressed += 1;
        self.worst = self.worst.max(Some(severity));
    }

    fn finish(self) -> Vec<Problem> {
        let mut kept: Vec<(usize, Problem)> = self.kept.into_iter().flatten().collect();
        kept.sort_by_key(|(sequence, _)| *sequence);
        let mut list: Vec<Problem> = kept.into_iter().map(|(_, problem)| problem).collect();
        if let Some(severity) = self.worst {
            list.push(Problem {
                severity,
                key: "problems_truncated",
                params: BTreeMap::from([("count", self.suppressed.to_string())]),
            });
        }
        list
    }
}

const fn rank(severity: Severity) -> usize {
    match severity {
        Severity::Info => 0,
        Severity::Warning => 1,
        Severity::Blocker => 2,
    }
}

pub(super) struct ZoneName {
    ascii: String,
    unicode: String,
    labels: Vec<String>,
}

impl ZoneName {
    pub(super) fn into_names(self) -> (String, String) {
        (self.ascii, self.unicode)
    }

    pub(super) fn origin(&self) -> Name {
        Name(
            self.labels
                .iter()
                .map(|label| label.as_bytes().to_vec())
                .collect(),
        )
    }
}

pub(super) fn zone_name(text: &str) -> Option<ZoneName> {
    let trimmed = text.strip_suffix('.').unwrap_or(text);
    let labels = trimmed
        .split('.')
        .map(|label| ascii_label(label.as_bytes()))
        .collect::<Option<Vec<_>>>()?;
    let ascii = labels.join(".");
    if ascii.len() < ZONE_NAME_MIN || !Check::Domain.matches(&ascii) {
        return None;
    }
    let (unicode, checked) = idna::domain_to_unicode(&ascii);
    checked.ok()?;
    Some(ZoneName {
        ascii,
        unicode,
        labels,
    })
}

pub(super) fn refused(text: &str) -> PlannedZone {
    let shown = display(text.as_bytes());
    let mut problems = Problems::default();
    problems.push_zone(
        Severity::Blocker,
        "zone_name_invalid",
        vec![("name", shown.clone())],
    );
    PlannedZone {
        name: shown.clone(),
        unicode: shown,
        soa: Soa::default(),
        records: Vec::new(),
        problems: problems.finish(),
        serial: None,
        nameservers: Vec::new(),
        largest_ttl: None,
    }
}

struct SourceSoa {
    primary: String,
    hostmaster: String,
    serial: Option<u32>,
    soa: Soa,
}

struct Data {
    value: String,
    priority: Option<u16>,
    weight: Option<u16>,
    port: Option<u16>,
}

impl Data {
    fn plain(value: String) -> Self {
        Self {
            value,
            priority: None,
            weight: None,
            port: None,
        }
    }
}

enum Refusal {
    Invalid,
    NotPrintable,
}

pub(super) struct Planner {
    zone: ZoneName,
    pub(super) problems: Problems,
    records: Vec<PlannedRecord>,
    defaulted: Vec<usize>,
    soa: Option<SourceSoa>,
    nameservers: Vec<String>,
    largest_ttl: Option<u32>,
}

impl Planner {
    pub(super) fn new(zone: ZoneName) -> Self {
        Self {
            zone,
            problems: Problems::default(),
            records: Vec::new(),
            defaulted: Vec::new(),
            soa: None,
            nameservers: Vec::new(),
            largest_ttl: None,
        }
    }

    fn push(
        &mut self,
        severity: Severity,
        key: &'static str,
        source: &Source,
        mut params: Vec<(&'static str, String)>,
    ) {
        if let Some(line) = source.line {
            params.push(("line", line.to_string()));
        }
        self.problems.push(severity, key, params);
    }

    pub(super) fn source(&mut self, source: &Source) {
        let kind = display(source.kind.as_bytes());
        let Some(labels) = ascii_labels(&source.owner) else {
            let params = vec![("name", display_name(&source.owner)), ("type", kind)];
            self.push(Severity::Warning, "record_name_invalid", source, params);
            return;
        };
        let Some(relative) = self.relative(&labels) else {
            let params = vec![("name", labels.join(".")), ("type", kind)];
            self.push(Severity::Warning, "record_outside_zone", source, params);
            return;
        };
        if let Some(ttl) = source.ttl {
            let served = u32::try_from(ttl.max(0)).unwrap_or(u32::MAX);
            self.largest_ttl = self.largest_ttl.max(Some(served));
        }
        if source.kind == SOA {
            self.soa(source, &relative);
            return;
        }
        let Some(record_kind) = RecordKind::parse(&source.kind) else {
            let params = vec![
                ("name", relative),
                ("type", kind),
                ("value", display_tokens(&source.rdata)),
            ];
            self.push(Severity::Warning, "record_type_unsupported", source, params);
            return;
        };
        if !is_owner(&relative) {
            let params = vec![("name", relative), ("type", kind)];
            self.push(Severity::Warning, "record_name_invalid", source, params);
            return;
        }
        if record_kind == RecordKind::Ns && relative == APEX {
            let host = match source.rdata.as_slice() {
                [host] => target(host, &source.origin),
                _ => None,
            };
            self.nameservers
                .push(host.unwrap_or_else(|| display_tokens(&source.rdata)));
            return;
        }
        let data = match convert(record_kind, source) {
            Ok(data) => data,
            Err(refusal) => {
                let value = ("value", display_tokens(&source.rdata));
                let (key, params) = match refusal {
                    Refusal::NotPrintable => ("txt_not_printable", vec![("name", relative), value]),
                    Refusal::Invalid => (
                        "record_value_invalid",
                        vec![("name", relative), ("type", kind), value],
                    ),
                };
                self.push(Severity::Warning, key, source, params);
                return;
            }
        };
        let ttl = match source.ttl {
            Some(ttl) => self.ttl(source, &relative, record_kind, ttl),
            None => {
                self.defaulted.push(self.records.len());
                TTL_DEFAULT
            }
        };
        self.records.push(PlannedRecord {
            name: relative,
            kind: record_kind,
            value: data.value,
            ttl,
            priority: data.priority,
            weight: data.weight,
            port: data.port,
        });
    }

    fn relative(&self, labels: &[String]) -> Option<String> {
        let zone = &self.zone.labels;
        let inner = labels.len().checked_sub(zone.len())?;
        if labels[inner..] != zone[..] {
            return None;
        }
        Some(if inner == 0 {
            APEX.to_owned()
        } else {
            labels[..inner].join(".")
        })
    }

    fn soa(&mut self, source: &Source, relative: &str) {
        if relative != APEX || self.soa.is_some() {
            let params = vec![("name", relative.to_owned())];
            self.push(Severity::Warning, "soa_ignored", source, params);
            return;
        }
        match soa(source) {
            Some(found) => self.soa = Some(found),
            None => {
                let params = vec![
                    ("name", relative.to_owned()),
                    ("type", SOA.to_owned()),
                    ("value", display_tokens(&source.rdata)),
                ];
                self.push(Severity::Warning, "record_value_invalid", source, params);
            }
        }
    }

    fn ttl(&mut self, source: &Source, name: &str, kind: RecordKind, ttl: i64) -> u32 {
        let clamped = ttl.clamp(i64::from(TTL_MIN), i64::from(TTL_MAX));
        if clamped != ttl {
            let params = vec![
                ("name", name.to_owned()),
                ("type", kind.as_str().to_owned()),
                ("ttl", ttl.to_string()),
                ("clamped", clamped.to_string()),
            ];
            self.push(Severity::Warning, "ttl_clamped", source, params);
        }
        u32::try_from(clamped).unwrap_or(TTL_DEFAULT)
    }

    fn defaults(&mut self) {
        if self.defaulted.is_empty() {
            return;
        }
        let minimum = self.soa.as_ref().map(|found| found.soa.minimum);
        let (ttl, from) = match minimum {
            Some(minimum) => (minimum.clamp(TTL_MIN, TTL_MAX), "soa_minimum"),
            None => (TTL_DEFAULT, "default"),
        };
        if minimum.is_some() {
            self.largest_ttl = self.largest_ttl.max(minimum);
        }
        for &index in &self.defaulted {
            if let Some(record) = self.records.get_mut(index) {
                record.ttl = ttl;
            }
        }
        self.problems.push_zone(
            Severity::Info,
            "ttl_defaulted",
            vec![
                ("count", self.defaulted.len().to_string()),
                ("ttl", ttl.to_string()),
                ("from", from.to_owned()),
            ],
        );
    }

    pub(super) fn finish(mut self) -> PlannedZone {
        self.defaults();
        self.records.sort_by(order);
        let records = self.unique();
        let records = self.without_conflicting_cnames(records);
        let soa = self.planned_soa();
        self.nameservers.sort();
        self.nameservers.dedup();
        PlannedZone {
            name: self.zone.ascii,
            unicode: self.zone.unicode,
            soa,
            records,
            problems: self.problems.finish(),
            serial: self.soa.as_ref().and_then(|found| found.serial),
            nameservers: self.nameservers,
            largest_ttl: self.largest_ttl,
        }
    }

    fn unique(&mut self) -> Vec<PlannedRecord> {
        let mut kept: Vec<PlannedRecord> = Vec::with_capacity(self.records.len());
        for record in std::mem::take(&mut self.records) {
            if kept.last().is_some_and(|last| same(last, &record)) {
                self.problems.push(
                    Severity::Info,
                    "record_duplicate",
                    vec![
                        ("name", record.name),
                        ("type", record.kind.as_str().to_owned()),
                        ("value", record.value),
                    ],
                );
                continue;
            }
            kept.push(record);
        }
        kept
    }

    fn without_conflicting_cnames(&mut self, records: Vec<PlannedRecord>) -> Vec<PlannedRecord> {
        let mut counts: BTreeMap<&str, (usize, usize)> = BTreeMap::new();
        for record in &records {
            let entry = counts.entry(record.name.as_str()).or_default();
            if record.kind == RecordKind::Cname {
                entry.0 += 1;
            } else {
                entry.1 += 1;
            }
        }
        let conflicted: BTreeSet<String> = counts
            .into_iter()
            .filter(|(name, (cnames, others))| {
                *cnames > 0 && (*name == APEX || *others > 0 || *cnames > 1)
            })
            .map(|(name, _)| name.to_owned())
            .collect();
        let mut kept = Vec::with_capacity(records.len());
        for record in records {
            if record.kind == RecordKind::Cname && conflicted.contains(&record.name) {
                self.problems.push(
                    Severity::Warning,
                    "cname_beside_data",
                    vec![("name", record.name), ("value", record.value)],
                );
                continue;
            }
            kept.push(record);
        }
        kept
    }

    fn planned_soa(&mut self) -> Soa {
        let Some(found) = self.soa.as_ref() else {
            self.problems
                .push_zone(Severity::Warning, "soa_missing", Vec::new());
            return Soa::default();
        };
        let source = found.soa;
        let mut params = vec![
            ("primary", found.primary.clone()),
            ("hostmaster", found.hostmaster.clone()),
        ];
        if let Some(serial) = found.serial {
            params.push(("serial", serial.to_string()));
        }
        self.problems
            .push_zone(Severity::Info, "soa_replaced", params);
        Soa {
            refresh: self.clamp("refresh", source.refresh, REFRESH_MIN..=REFRESH_MAX),
            retry: self.clamp("retry", source.retry, RETRY_MIN..=RETRY_MAX),
            expire: self.clamp("expire", source.expire, EXPIRE_MIN..=EXPIRE_MAX),
            minimum: self.clamp("minimum", source.minimum, MINIMUM_MIN..=MINIMUM_MAX),
        }
    }

    fn clamp(&mut self, field: &'static str, value: u32, range: RangeInclusive<u32>) -> u32 {
        let clamped = value.clamp(*range.start(), *range.end());
        if clamped != value {
            self.problems.push_zone(
                Severity::Warning,
                "soa_clamped",
                vec![
                    ("field", field.to_owned()),
                    ("value", value.to_string()),
                    ("clamped", clamped.to_string()),
                ],
            );
        }
        clamped
    }
}

fn order(left: &PlannedRecord, right: &PlannedRecord) -> Ordering {
    (left.name != APEX)
        .cmp(&(right.name != APEX))
        .then_with(|| left.name.cmp(&right.name))
        .then_with(|| left.kind.as_str().cmp(right.kind.as_str()))
        .then_with(|| left.priority.cmp(&right.priority))
        .then_with(|| left.weight.cmp(&right.weight))
        .then_with(|| left.port.cmp(&right.port))
        .then_with(|| left.value.cmp(&right.value))
        .then_with(|| left.ttl.cmp(&right.ttl))
}

fn same(left: &PlannedRecord, right: &PlannedRecord) -> bool {
    left.name == right.name
        && left.kind == right.kind
        && left.value == right.value
        && left.priority == right.priority
        && left.weight == right.weight
        && left.port == right.port
}

fn convert(kind: RecordKind, source: &Source) -> Result<Data, Refusal> {
    let generic = source
        .rdata
        .first()
        .is_some_and(|token| !token.quoted && token.raw == GENERIC);
    if source.broken || generic {
        return Err(Refusal::Invalid);
    }
    let origin = source.origin.as_ref();
    let data = match (kind, source.rdata.as_slice()) {
        (RecordKind::A, [address]) => Data::plain(
            bare(address)
                .and_then(|text| text.parse::<Ipv4Addr>().ok())
                .ok_or(Refusal::Invalid)?
                .to_string(),
        ),
        (RecordKind::Aaaa, [address]) => Data::plain(
            bare(address)
                .and_then(|text| text.parse::<Ipv6Addr>().ok())
                .ok_or(Refusal::Invalid)?
                .to_string(),
        ),
        (RecordKind::Cname, [host]) => Data::plain(alias(host, origin).ok_or(Refusal::Invalid)?),
        (RecordKind::Ns, [host]) => Data::plain(target(host, origin).ok_or(Refusal::Invalid)?),
        (RecordKind::Mx, [preference, host]) => {
            let preference = number(preference).ok_or(Refusal::Invalid)?;
            let host = if preference == 0 {
                target_or_nowhere(host, origin)
            } else {
                target(host, origin)
            };
            Data {
                priority: Some(preference),
                ..Data::plain(host.ok_or(Refusal::Invalid)?)
            }
        }
        (RecordKind::Srv, [priority, weight, port, host]) => Data {
            priority: Some(number(priority).ok_or(Refusal::Invalid)?),
            weight: Some(number(weight).ok_or(Refusal::Invalid)?),
            port: Some(number(port).ok_or(Refusal::Invalid)?),
            ..Data::plain(target_or_nowhere(host, origin).ok_or(Refusal::Invalid)?)
        },
        (RecordKind::Txt, strings) if !strings.is_empty() => Data::plain(text(strings)?),
        (RecordKind::Caa, [flags, tag, value]) => {
            Data::plain(caa(flags, tag, value).ok_or(Refusal::Invalid)?)
        }
        _ => return Err(Refusal::Invalid),
    };
    if data.value.is_empty() || data.value.len() > VALUE_MAX {
        return Err(Refusal::Invalid);
    }
    Ok(data)
}

fn bare(token: &Token) -> Option<&str> {
    if token.quoted || token.raw.contains(&b'\\') {
        return None;
    }
    std::str::from_utf8(&token.raw).ok()
}

fn number(token: &Token) -> Option<u16> {
    let text = bare(token)?;
    if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

fn target(token: &Token, origin: &Name) -> Option<String> {
    named(token, origin).filter(|name| Check::Domain.matches(name))
}

fn alias(token: &Token, origin: &Name) -> Option<String> {
    named(token, origin).filter(|name| is_alias_target(name))
}

fn target_or_nowhere(token: &Token, origin: &Name) -> Option<String> {
    if bare(token) == Some(NOWHERE) {
        return Some(NOWHERE.to_owned());
    }
    target(token, origin)
}

fn named(token: &Token, origin: &Name) -> Option<String> {
    let name = master::name(token, origin)?;
    Some(ascii_labels(&name)?.join("."))
}

fn text(strings: &[Token]) -> Result<String, Refusal> {
    let mut parts = Vec::with_capacity(strings.len());
    for token in strings {
        let bytes = decode(&token.raw).ok_or(Refusal::Invalid)?;
        if bytes.iter().any(|(byte, _)| !is_printable(*byte)) {
            return Err(Refusal::NotPrintable);
        }
        parts.push(quote(bytes.iter().map(|(byte, _)| *byte)));
    }
    quote_text(&parts.join(" ")).ok_or(Refusal::Invalid)
}

// https://www.rfc-editor.org/rfc/rfc8659#section-4.1.1
fn caa(flags: &Token, tag: &Token, value: &Token) -> Option<String> {
    let flags = bare(flags)?;
    if flags.is_empty() || !flags.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let flags: u8 = flags.parse().ok()?;
    let tag = bare(tag)?;
    if tag.is_empty()
        || tag.len() > CAA_TAG
        || !tag.bytes().all(|byte| byte.is_ascii_alphanumeric())
    {
        return None;
    }
    let bytes = decode(&value.raw)?;
    if bytes.len() > CHARACTER_STRING || bytes.iter().any(|(byte, _)| !is_printable(*byte)) {
        return None;
    }
    let caa = format!(
        "{flags} {tag} {}",
        quote(bytes.iter().map(|(byte, _)| *byte))
    );
    Check::Caa.matches(&caa).then_some(caa)
}

// https://www.rfc-editor.org/rfc/rfc1035#section-3.3.13
fn soa(source: &Source) -> Option<SourceSoa> {
    let tokens = source.rdata.as_slice();
    let fewest = match source.syntax {
        Syntax::Master => 7,
        Syntax::Content => 2,
    };
    if source.broken || tokens.len() < fewest || tokens.len() > 7 {
        return None;
    }
    let origin = source.origin.as_ref();
    let shown = |token: &Token| {
        master::name(token, origin).map(|name| match ascii_labels(&name) {
            Some(labels) => labels.join("."),
            None => display_name(&name),
        })
    };
    let primary = shown(&tokens[0])?;
    let hostmaster = shown(&tokens[1])?;
    let serial = match tokens.get(2) {
        Some(token) => Some(serial(token)?),
        None => None,
    };
    let timer = |index: usize, default: u32| match tokens.get(index) {
        Some(token) if !token.quoted => master::ttl(&token.raw),
        Some(_) => None,
        None => Some(default),
    };
    let defaults = Soa::default();
    Some(SourceSoa {
        primary,
        hostmaster,
        serial,
        soa: Soa {
            refresh: timer(3, defaults.refresh)?,
            retry: timer(4, defaults.retry)?,
            expire: timer(5, defaults.expire)?,
            minimum: timer(6, defaults.minimum)?,
        },
    })
}

fn serial(token: &Token) -> Option<u32> {
    let text = bare(token)?;
    if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

fn quote(bytes: impl Iterator<Item = u8>) -> String {
    let mut quoted = String::from("\"");
    for byte in bytes {
        if byte == b'"' || byte == b'\\' {
            quoted.push('\\');
        }
        quoted.push(char::from(byte));
    }
    quoted.push('"');
    quoted
}

fn is_printable(byte: u8) -> bool {
    (0x20..0x7f).contains(&byte)
}

fn ascii_labels(name: &Name) -> Option<Vec<String>> {
    name.0.iter().map(|label| ascii_label(label)).collect()
}

fn ascii_label(label: &[u8]) -> Option<String> {
    let ascii = if label.is_ascii() {
        String::from_utf8(label.to_ascii_lowercase()).ok()?
    } else {
        idna::domain_to_ascii(std::str::from_utf8(label).ok()?).ok()?
    };
    let fits = !ascii.is_empty() && ascii.len() <= LABEL_MAX && !ascii.contains('.');
    fits.then_some(ascii)
}

pub(super) fn is_owner(name: &str) -> bool {
    if name == APEX || name == "*" {
        return true;
    }
    let labels = name.strip_prefix("*.").unwrap_or(name);
    name.len() <= OWNER_MAX
        && labels.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= LABEL_MAX
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
        })
}

pub(super) fn display(bytes: &[u8]) -> String {
    let mut out = String::new();
    for &byte in bytes {
        let width = if is_printable(byte) { 1 } else { 4 };
        if out.len() + width > DISPLAY_MAX {
            out.push_str(ELLIPSIS);
            break;
        }
        if is_printable(byte) {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("\\{byte:03}"));
        }
    }
    out
}

pub(super) fn display_name(name: &Name) -> String {
    let mut bytes = Vec::new();
    for label in &name.0 {
        for &byte in label {
            if byte == b'.' || byte == b'\\' {
                bytes.push(b'\\');
            }
            bytes.push(byte);
        }
        bytes.push(b'.');
    }
    if bytes.is_empty() {
        bytes.push(b'.');
    }
    display(&bytes)
}

fn display_tokens(tokens: &[Token]) -> String {
    let mut bytes = Vec::new();
    for (index, token) in tokens.iter().enumerate() {
        if index > 0 {
            bytes.push(b' ');
        }
        if token.quoted {
            bytes.push(b'"');
            bytes.extend_from_slice(&token.raw);
            bytes.push(b'"');
        } else {
            bytes.extend_from_slice(&token.raw);
        }
        if bytes.len() > DISPLAY_MAX {
            break;
        }
    }
    display(&bytes)
}
