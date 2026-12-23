use std::collections::BTreeMap;
use std::hash::{BuildHasher, RandomState};
use std::io::{self, Write};

use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::serde_json;
use keel::sdk::tokio::sync::mpsc;
use sha2::{Digest as _, Sha256};

use crate::archive::{ArchiveError, Limits, Refusal};
use crate::drop::{DropDir, Hashing, buffered, hex};
use crate::gate::PARSING;
use crate::problem::{self, Stored};
use crate::snapshot::{self, BindZone, Domain, PdnsDomain, PdnsRecord, Snapshot, User};
use crate::zone::{self, PdnsRow, PlannedRecord, PlannedZone, Severity, Soa};

pub(crate) const ERROR_DAMAGED: &str = "import.error.archive_damaged";
pub(crate) const ERROR_TOO_LARGE: &str = "import.error.archive_too_large";
pub(crate) const ERROR_MANIFEST: &str = "import.error.archive_manifest";
pub(crate) const ERROR_UNSAFE: &str = "import.error.archive_unsafe";
pub(crate) const ERROR_FORMAT: &str = "import.error.archive_format";
pub(crate) const ERROR_JSON: &str = "import.error.archive_json";
pub(crate) const ERROR_CHANGED: &str = "import.error.changed";
pub(crate) const ERROR_FLAVOUR: &str = "import.error.flavour";
pub(crate) const ERROR_PART: &str = "import.error.part";
pub(crate) const ERROR_STREAM: &str = "import.error.stream";
pub(crate) const KIND_USER: &str = "user";
pub(crate) const KIND_ZONE: &str = "zone";
pub(crate) const KIND_REPLICA: &str = "replica";
pub(crate) const KEY_MAX: usize = 512;
pub(crate) const BATCH_OBJECTS: usize = 200;
pub(crate) const BATCH_BYTES: usize = 4 * 1024 * 1024;
const FLAVOURS: [&str; 2] = ["hosting", "dns"];
const ALL: &str = "all";
const ACTIVE_COLUMN: &str = "active";
pub(crate) const SHOWN: usize = 256;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "snake_case")]
#[schemars(crate = "keel::sdk::schemars", rename = "ImportPart")]
pub(crate) enum Part {
    Dns,
    Users,
}

impl Part {
    pub(crate) const ALL: [Part; 2] = [Part::Dns, Part::Users];

    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Part::Dns => "dns",
            Part::Users => "users",
        }
    }
}

pub(crate) struct Head {
    pub(crate) source_key: String,
    pub(crate) flavour: String,
    pub(crate) read_at: Option<DateTime<Utc>>,
    pub(crate) held: Vec<Part>,
    pub(crate) sha256: String,
    pub(crate) size: u64,
    pub(crate) complete: Vec<&'static str>,
    pub(crate) parents_read: bool,
}

impl Head {
    pub(crate) fn refuse_absent(&self, parts: &[Part]) -> Result<()> {
        match parts.iter().position(|part| !self.held.contains(part)) {
            Some(index) => Err(KeelError::validation(ERROR_PART)
                .field(format!("parts[{index}]"))
                .param("part", parts.get(index).map_or("", |part| part.as_str()))),
            None => Ok(()),
        }
    }

    pub(crate) fn parts(&self) -> Vec<String> {
        self.held
            .iter()
            .map(|part| part.as_str().to_owned())
            .collect()
    }
}

pub(crate) struct Object {
    pub(crate) kind: &'static str,
    pub(crate) source_key: String,
    pub(crate) parent_key: Option<String>,
    pub(crate) name: String,
    pub(crate) records: Option<i32>,
    pub(crate) payload: String,
    pub(crate) digest: String,
    pub(crate) problems: String,
    pub(crate) payload_read: bool,
}

#[derive(Clone, Debug, Default, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "ImportCounts",
    rename_all = "camelCase"
)]
pub(crate) struct Counts {
    pub(crate) users: u64,
    pub(crate) zones: u64,
    pub(crate) replicas: u64,
    pub(crate) records: u64,
    pub(crate) members: u64,
    pub(crate) skipped: u64,
    pub(crate) unread: u64,
    pub(crate) unreadable: Vec<Unreadable>,
    pub(crate) dropped: Vec<Dropped>,
}

#[derive(Clone, Debug, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "ImportUnreadable",
    rename_all = "camelCase"
)]
pub(crate) struct Unreadable {
    pub(crate) table: String,
    pub(crate) column: String,
}

#[derive(Clone, Debug, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "ImportDropped",
    rename_all = "camelCase"
)]
pub(crate) struct Dropped {
    pub(crate) table: String,
    pub(crate) column: String,
    pub(crate) count: u64,
    pub(crate) key: String,
    pub(crate) params: BTreeMap<String, String>,
}

impl Dropped {
    fn of(dropped: &snapshot::Dropped) -> Self {
        let key = if dropped.rows {
            problem::DROPPED_ROWS
        } else {
            problem::DROPPED_VALUES
        };
        Self {
            table: dropped.table.to_owned(),
            column: dropped.column.to_owned(),
            count: dropped.count,
            key: key.to_owned(),
            params: BTreeMap::from([
                ("table".to_owned(), dropped.table.to_owned()),
                ("column".to_owned(), dropped.column.to_owned()),
                ("count".to_owned(), dropped.count.to_string()),
            ]),
        }
    }

    pub(crate) fn line(&self) -> String {
        let Self {
            table,
            column,
            count,
            ..
        } = self;
        if self.key == problem::DROPPED_ROWS {
            format!("{table}: {count} row(s) without a readable value in {column} were left out")
        } else {
            format!("{table}: {count} value(s) of {column} could not be read and were left empty")
        }
    }
}

pub(crate) enum Message {
    Head(Head),
    Batch(Vec<Object>),
    Done(Counts),
}

pub(crate) enum Next {
    Batch(Vec<Object>),
    Done(Counts),
}

pub(crate) type Receiver = mpsc::Receiver<Result<Message>>;
type Sender = mpsc::Sender<Result<Message>>;

pub(crate) async fn start(dir: DropDir, name: String, field: &'static str) -> Result<Receiver> {
    let (sender, receiver) = mpsc::channel(1);
    PARSING
        .start(move || produce(&dir, &name, field, &sender))
        .await?;
    Ok(receiver)
}

pub(crate) async fn head(receiver: &mut Receiver) -> Result<Head> {
    match receiver.recv().await {
        Some(Ok(Message::Head(head))) => Ok(head),
        Some(Err(error)) => Err(error),
        Some(Ok(_)) | None => Err(KeelError::internal(ERROR_STREAM)),
    }
}

pub(crate) async fn next(receiver: &mut Receiver) -> Result<Next> {
    match receiver.recv().await {
        Some(Ok(Message::Batch(batch))) => Ok(Next::Batch(batch)),
        Some(Ok(Message::Done(counts))) => Ok(Next::Done(counts)),
        Some(Err(error)) => Err(error),
        Some(Ok(Message::Head(_))) | None => Err(KeelError::internal(ERROR_STREAM)),
    }
}

pub(crate) async fn counts(receiver: &mut Receiver) -> Result<Counts> {
    loop {
        if let Next::Done(counts) = next(receiver).await? {
            return Ok(counts);
        }
    }
}

enum Stop {
    Gone,
    Failed(KeelError),
}

impl From<KeelError> for Stop {
    fn from(error: KeelError) -> Self {
        Stop::Failed(error)
    }
}

impl From<serde_json::Error> for Stop {
    fn from(error: serde_json::Error) -> Self {
        Stop::Failed(error.into())
    }
}

pub(crate) fn produce(dir: &DropDir, name: &str, field: &str, sender: &Sender) {
    match stream(dir, name, field, sender) {
        Ok(()) | Err(Stop::Gone) => {}
        Err(Stop::Failed(error)) => drop(sender.blocking_send(Err(error))),
    }
}

struct Out<'a> {
    sender: &'a Sender,
    batch: Vec<Object>,
    bytes: usize,
}

impl Out<'_> {
    fn send(&self, message: Message) -> Result<(), Stop> {
        self.sender
            .blocking_send(Ok(message))
            .map_err(|_| Stop::Gone)
    }

    fn push(&mut self, object: Object) -> Result<(), Stop> {
        let size = object.payload.len();
        if !self.batch.is_empty()
            && (self.batch.len() >= BATCH_OBJECTS || self.bytes + size > BATCH_BYTES)
        {
            self.flush()?;
        }
        self.bytes += size;
        self.batch.push(object);
        Ok(())
    }

    fn flush(&mut self) -> Result<(), Stop> {
        if self.batch.is_empty() {
            return Ok(());
        }
        let batch = std::mem::take(&mut self.batch);
        self.bytes = 0;
        self.send(Message::Batch(batch))
    }
}

fn stream(dir: &DropDir, name: &str, field: &str, sender: &Sender) -> Result<(), Stop> {
    let read = read(dir, name, field)?;
    emit(&read, field, sender)
}

pub(crate) struct Read {
    pub(crate) parsed: Snapshot,
    pub(crate) sha256: String,
    pub(crate) size: u64,
}

pub(crate) fn read(dir: &DropDir, name: &str, field: &str) -> Result<Read> {
    let opened = dir.open_archive(name, field)?;
    let size = opened.size;
    let mut reader = buffered(Hashing::new(opened.file));
    let parsed = snapshot::read(&mut reader, size, &Limits::default());
    let (sha256, count) = reader.into_inner().finish();
    let parsed = parsed.map_err(|error| refused(&error, name, field))?;
    if count != size {
        return Err(KeelError::validation(ERROR_CHANGED).field(field));
    }
    Ok(Read {
        parsed,
        sha256,
        size,
    })
}

fn emit(read: &Read, field: &str, sender: &Sender) -> Result<(), Stop> {
    let parsed = &read.parsed;
    let manifest = &parsed.manifest;
    if !FLAVOURS.contains(&manifest.source.flavour.as_str()) {
        return Err(KeelError::validation(ERROR_FLAVOUR).field(field).into());
    }
    let held = Part::ALL
        .into_iter()
        .filter(|part| {
            manifest
                .parts
                .iter()
                .any(|listed| listed == part.as_str() || listed == ALL)
        })
        .collect();
    let mut complete = Vec::new();
    if parsed.panel.users.is_some() {
        complete.push(KIND_USER);
    }
    if parsed.panel.domain.is_some() {
        complete.extend([KIND_ZONE, KIND_REPLICA]);
    }
    let mut out = Out {
        sender,
        batch: Vec::new(),
        bytes: 0,
    };
    out.send(Message::Head(Head {
        source_key: manifest.source.id.clone(),
        flavour: manifest.source.flavour.clone(),
        read_at: DateTime::parse_from_rfc3339(&manifest.created_at)
            .ok()
            .map(|at| at.with_timezone(&Utc)),
        held,
        sha256: read.sha256.clone(),
        size: read.size,
        complete,
        parents_read: parsed.panel.users.is_some(),
    }))?;
    let mut counts = Counts {
        members: count_of(parsed.members.len()),
        skipped: count_of(manifest.skipped.len()),
        unread: count_of(parsed.unread.len()),
        unreadable: parsed
            .unreadable
            .iter()
            .map(|unreadable| Unreadable {
                table: unreadable.table.to_owned(),
                column: unreadable.column.to_owned(),
            })
            .collect(),
        dropped: parsed.dropped.iter().map(Dropped::of).collect(),
        ..Counts::default()
    };
    let mut index = Index::of(parsed);
    users(parsed, &mut index, &mut out, &mut counts)?;
    zones(parsed, &mut index, &mut out, &mut counts)?;
    out.flush()?;
    out.send(Message::Done(counts))
}

fn count_of(length: usize) -> u64 {
    u64::try_from(length).unwrap_or(u64::MAX)
}

fn index_of(position: usize) -> u32 {
    u32::try_from(position).unwrap_or(u32::MAX)
}

pub(crate) struct Key {
    pub(crate) text: String,
    pub(crate) long: bool,
}

pub(crate) fn key_of(kind: &str, name: &str) -> Key {
    let text = format!("{kind}:{name}");
    if text.len() <= KEY_MAX {
        return Key { text, long: false };
    }
    let digest = hex(&Sha256::digest(text.as_bytes()));
    let mut cut = KEY_MAX - 1 - digest.len();
    while !text.is_char_boundary(cut) {
        cut -= 1;
    }
    Key {
        text: format!("{}~{digest}", text.get(..cut).unwrap_or_default()),
        long: true,
    }
}

struct Hashes(RandomState, RandomState);

impl Hashes {
    fn of(&self, kind: &str, name: &str) -> u128 {
        let high = self.0.hash_one((kind, name));
        let low = self.1.hash_one((kind, name));
        (u128::from(high) << 64) | u128::from(low)
    }
}

fn sorted<K: Ord + Copy>(mut pairs: Vec<(K, u32)>) -> Vec<(K, u32)> {
    pairs.sort_unstable();
    pairs.dedup_by_key(|pair| pair.0);
    pairs
}

fn found<K: Ord + Copy>(pairs: &[(K, u32)], key: K) -> Option<usize> {
    pairs
        .binary_search_by_key(&key, |pair| pair.0)
        .ok()
        .and_then(|at| pairs.get(at))
        .map(|pair| pair.1 as usize)
}

struct Index<'a> {
    hashes: Hashes,
    users: &'a [User],
    user_ids: Vec<(i64, u32)>,
    emails: Vec<(i64, u32)>,
    pdns: Vec<(u128, u32)>,
    records: Vec<(i64, u32)>,
    bind: Vec<(u128, u32)>,
    keys: Vec<(u128, u32)>,
    claimed: Vec<bool>,
    signed_ids: Vec<i64>,
    signed_names: Vec<u128>,
}

impl<'a> Index<'a> {
    fn of(parsed: &'a Snapshot) -> Self {
        let hashes = Hashes(RandomState::new(), RandomState::new());
        let users = parsed.panel.users.as_deref().unwrap_or_default();
        let user_ids = sorted(
            users
                .iter()
                .enumerate()
                .map(|(at, user)| (user.id, index_of(at)))
                .collect(),
        );
        let emails = sorted(
            parsed
                .panel
                .userprops
                .iter()
                .flatten()
                .enumerate()
                .filter(|(_, prop)| prop.name == "email" && prop.value.is_some())
                .map(|(at, prop)| (prop.user, index_of(at)))
                .collect(),
        );
        let pdns = sorted(
            parsed
                .pdns
                .domains
                .iter()
                .flatten()
                .enumerate()
                .map(|(at, domain)| (hashes.of(KIND_ZONE, &ascii_of(&domain.name)), index_of(at)))
                .collect(),
        );
        let mut records: Vec<(i64, u32)> = parsed
            .pdns
            .records
            .iter()
            .flatten()
            .enumerate()
            .map(|(at, record)| (record.domain_id, index_of(at)))
            .collect();
        records.sort_unstable();
        let bind = sorted(
            parsed
                .bind
                .iter()
                .flat_map(|bind| &bind.zones)
                .enumerate()
                .map(|(at, zone)| (hashes.of(KIND_ZONE, &ascii_of(&zone.zone)), index_of(at)))
                .collect(),
        );
        let mut signed_ids: Vec<i64> = parsed
            .pdns
            .signed
            .iter()
            .flatten()
            .filter(|row| row.cryptokeys.is_some_and(|count| count > 0))
            .map(|row| row.domain_id)
            .collect();
        signed_ids.sort_unstable();
        signed_ids.dedup();
        let mut signed_names: Vec<u128> = parsed
            .panel
            .dnssec
            .iter()
            .flatten()
            .map(|domain| hashes.of(KIND_ZONE, &ascii_of(&domain.name)))
            .collect();
        signed_names.sort_unstable();
        signed_names.dedup();
        let mut index = Self {
            hashes,
            users,
            user_ids,
            emails,
            pdns,
            records,
            bind,
            keys: Vec::new(),
            claimed: Vec::new(),
            signed_ids,
            signed_names,
        };
        index.count_keys(parsed);
        index
    }

    fn count_keys(&mut self, parsed: &Snapshot) {
        let mut keys: Vec<u128> = self
            .users
            .iter()
            .map(|user| self.hashes.of(KIND_USER, &user.name))
            .collect();
        for domain in parsed.panel.domain.iter().flatten() {
            let ascii = ascii_of(&domain.name);
            let kind = match self.kind_of(parsed, domain, &ascii) {
                DomainKind::Slave => KIND_REPLICA,
                DomainKind::Master | DomainKind::Unknown => KIND_ZONE,
            };
            keys.push(self.hashes.of(kind, &ascii));
        }
        keys.sort_unstable();
        let mut counted: Vec<(u128, u32)> = Vec::new();
        for key in keys {
            match counted.last_mut() {
                Some(last) if last.0 == key => last.1 = last.1.saturating_add(1),
                _ => counted.push((key, 1)),
            }
        }
        counted.shrink_to_fit();
        self.claimed = vec![false; counted.len()];
        self.keys = counted;
    }

    fn signed(&self, parsed: &Snapshot, ascii: &str) -> bool {
        self.signed_names
            .binary_search(&self.hashes.of(KIND_ZONE, ascii))
            .is_ok()
            || self
                .pdns(parsed, ascii)
                .is_some_and(|domain| self.signed_ids.binary_search(&domain.id).is_ok())
    }

    fn listed(&self, kind: &str, name: &str) -> u32 {
        let key = self.hashes.of(kind, name);
        self.keys
            .binary_search_by_key(&key, |pair| pair.0)
            .ok()
            .and_then(|at| self.keys.get(at))
            .map_or(0, |pair| pair.1)
    }

    fn claim(&mut self, kind: &str, name: &str) -> Option<u32> {
        let key = self.hashes.of(kind, name);
        let at = self.keys.binary_search_by_key(&key, |pair| pair.0).ok()?;
        let claimed = self.claimed.get_mut(at)?;
        if *claimed {
            return None;
        }
        *claimed = true;
        self.keys.get(at).map(|pair| pair.1.saturating_sub(1))
    }

    fn user(&self, id: i64) -> Option<(usize, &'a User)> {
        let at = found(&self.user_ids, id)?;
        self.users.get(at).map(|user| (at, user))
    }

    fn pdns<'p>(&self, parsed: &'p Snapshot, ascii: &str) -> Option<&'p PdnsDomain> {
        let at = found(&self.pdns, self.hashes.of(KIND_ZONE, ascii))?;
        parsed.pdns.domains.as_deref()?.get(at)
    }

    fn bind<'p>(&self, parsed: &'p Snapshot, ascii: &str) -> Option<&'p BindZone> {
        let at = found(&self.bind, self.hashes.of(KIND_ZONE, ascii))?;
        parsed.bind.as_ref()?.zones.get(at)
    }

    fn records<'p>(&self, parsed: &'p Snapshot, id: i64) -> impl Iterator<Item = &'p PdnsRecord> {
        let start = self.records.partition_point(|pair| pair.0 < id);
        let end = self.records.partition_point(|pair| pair.0 <= id);
        let all = parsed.pdns.records.as_deref().unwrap_or_default();
        self.records
            .get(start..end)
            .unwrap_or_default()
            .iter()
            .filter_map(move |pair| all.get(pair.1 as usize))
    }

    fn kind_of(&self, parsed: &Snapshot, domain: &Domain, ascii: &str) -> DomainKind {
        match domain
            .dtype
            .as_deref()
            .map(str::to_ascii_lowercase)
            .as_deref()
        {
            Some("master" | "primary") => DomainKind::Master,
            Some("slave" | "secondary") => DomainKind::Slave,
            None if self.slave(parsed, ascii) => DomainKind::Slave,
            None => DomainKind::Master,
            Some(_) => DomainKind::Unknown,
        }
    }

    fn slave(&self, parsed: &Snapshot, ascii: &str) -> bool {
        let slave = |kind: Option<&str>| {
            kind.is_some_and(|kind| {
                kind.eq_ignore_ascii_case("slave") || kind.eq_ignore_ascii_case("secondary")
            })
        };
        match self.pdns(parsed, ascii) {
            Some(domain) => slave(domain.kind.as_deref()),
            None => self
                .bind(parsed, ascii)
                .is_some_and(|zone| slave(zone.kind.as_deref())),
        }
    }

    fn masters(&self, parsed: &Snapshot, ascii: &str) -> Vec<String> {
        let mut masters: Vec<String> = match self.pdns(parsed, ascii) {
            Some(domain) => domain
                .master
                .as_deref()
                .unwrap_or_default()
                .split([',', ' ', ';'])
                .map(str::trim)
                .filter(|master| !master.is_empty())
                .map(str::to_owned)
                .collect(),
            None => self
                .bind(parsed, ascii)
                .map(|zone| zone.masters.kept.clone())
                .unwrap_or_default(),
        };
        let mut seen = std::collections::BTreeSet::new();
        masters.retain(|master| seen.insert(master.clone()));
        masters
    }

    fn masters_cut(&self, parsed: &Snapshot, ascii: &str) -> Option<(u64, usize)> {
        if self.pdns(parsed, ascii).is_some() {
            return None;
        }
        let masters = &self.bind(parsed, ascii)?.masters;
        let kept = masters.kept.len();
        let read = count_of(kept).saturating_add(masters.unreadable);
        (masters.listed > read).then_some((masters.listed, kept))
    }

    fn masters_unreadable(&self, parsed: &Snapshot, ascii: &str) -> u64 {
        if self.pdns(parsed, ascii).is_some() {
            return 0;
        }
        self.bind(parsed, ascii)
            .map_or(0, |zone| zone.masters.unreadable)
    }

    fn cycles(&self) -> Vec<bool> {
        let parents: Vec<Option<usize>> = self
            .users
            .iter()
            .map(|user| {
                parent_of(user)
                    .filter(|id| *id != user.id)
                    .and_then(|id| self.user(id))
                    .map(|(at, _)| at)
            })
            .collect();
        let mut state = vec![0_u8; parents.len()];
        let mut cycle = vec![false; parents.len()];
        let mut path = Vec::new();
        for start in 0..parents.len() {
            let mut at = Some(start);
            path.clear();
            while let Some(current) = at {
                match state.get(current).copied() {
                    Some(0) => {
                        if let Some(mark) = state.get_mut(current) {
                            *mark = 1;
                        }
                        path.push(current);
                        at = parents.get(current).copied().flatten();
                    }
                    Some(1) => {
                        if let Some(from) = path.iter().position(|seen| *seen == current) {
                            for member in path.get(from..).unwrap_or_default() {
                                if let Some(flag) = cycle.get_mut(*member) {
                                    *flag = true;
                                }
                            }
                        }
                        at = None;
                    }
                    _ => at = None,
                }
            }
            for member in &path {
                if let Some(mark) = state.get_mut(*member) {
                    *mark = 2;
                }
            }
        }
        cycle
    }
}

enum DomainKind {
    Master,
    Slave,
    Unknown,
}

fn parent_of(user: &User) -> Option<i64> {
    if user.damaged.has::<User>("parent") {
        return None;
    }
    match user.parent {
        Some(parent) => Some(parent),
        None if user.damaged.has::<User>("owner") => None,
        None => user.owner,
    }
}

fn ascii_of(name: &str) -> String {
    zone::names(name).map_or_else(|| name.to_ascii_lowercase(), |(ascii, _)| ascii)
}

pub(crate) fn shown(text: &str) -> String {
    text.chars()
        .take(SHOWN)
        .map(|c| {
            if c.is_control() || is_direction(c) {
                '?'
            } else {
                c
            }
        })
        .collect()
}

fn is_direction(c: char) -> bool {
    matches!(c, '\u{61c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

fn flag(text: Option<&str>) -> Option<bool> {
    match text?.trim().to_ascii_lowercase().as_str() {
        "1" | "on" | "true" | "yes" => Some(true),
        "0" | "off" | "false" | "no" => Some(false),
        _ => None,
    }
}

struct Digesting(Sha256);

impl Write for Digesting {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.update(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn digest_of(parent: Option<&str>, body: &impl Serialize) -> Result<String, Stop> {
    let mut digesting = Digesting(Sha256::new());
    serde_json::to_writer(&mut digesting, &(parent, body))?;
    Ok(hex(&digesting.0.finalize()))
}

#[derive(Serialize)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
struct UserPayload<'a> {
    name: &'a str,
    full_name: Option<&'a str>,
    level: Option<i64>,
    active: Option<bool>,
    email: Option<&'a str>,
}

fn users(
    parsed: &Snapshot,
    index: &mut Index<'_>,
    out: &mut Out<'_>,
    counts: &mut Counts,
) -> Result<(), Stop> {
    let Some(users) = parsed.panel.users.as_deref() else {
        return Ok(());
    };
    let props = parsed.panel.userprops.as_deref().unwrap_or_default();
    let cycles = index.cycles();
    for (at, user) in users.iter().enumerate() {
        let Some(more) = index.claim(KIND_USER, &user.name) else {
            continue;
        };
        let key = key_of(KIND_USER, &user.name);
        let mut problems = Vec::new();
        if more > 0 {
            problems
                .push(Stored::new(Severity::Warning, problem::USER_DUPLICATE).param("count", more));
        }
        if key.long {
            problems.push(
                Stored::new(Severity::Blocker, problem::USER_NAME_TOO_LONG).param("limit", KEY_MAX),
            );
        }
        let unreadable = user.damaged.columns::<User>();
        if !unreadable.is_empty() {
            let key = if unreadable.contains(&ACTIVE_COLUMN) {
                problem::CELLS_ACTIVE_UNREADABLE
            } else {
                problem::CELLS_UNREADABLE
            };
            problems
                .push(Stored::new(Severity::Warning, key).param("columns", unreadable.join(", ")));
        }
        let parent = if cycles.get(at).copied().unwrap_or(false) {
            problems.push(Stored::new(Severity::Warning, problem::PARENT_CYCLE));
            None
        } else {
            parent_of(user)
                .filter(|id| *id != user.id)
                .and_then(|id| index.user(id))
                .map(|(_, parent)| key_of(KIND_USER, &parent.name).text)
        };
        let payload = UserPayload {
            name: &user.name,
            full_name: user.fullname.as_deref(),
            level: user.level,
            active: if user.damaged.has::<User>("active") {
                Some(false)
            } else {
                flag(user.active.as_deref())
            },
            email: found(&index.emails, user.id)
                .and_then(|at| props.get(at))
                .and_then(|prop| prop.value.as_deref()),
        };
        counts.users += 1;
        out.push(Object {
            kind: KIND_USER,
            source_key: key.text,
            name: user.name.clone(),
            records: None,
            digest: digest_of(parent.as_deref(), &payload)?,
            parent_key: parent,
            payload: serde_json::to_string(&payload)?,
            problems: serde_json::to_string(&problems)?,
            payload_read: true,
        })?;
    }
    Ok(())
}

#[derive(Serialize)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
struct ZonePayload<'a> {
    name: &'a str,
    unicode: &'a str,
    soa: Soa,
    records: &'a [&'a PlannedRecord],
    serial: Option<u32>,
    nameservers: &'a [String],
    largest_ttl: Option<u32>,
}

#[derive(Serialize)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
struct ZoneDigest<'a> {
    name: &'a str,
    unicode: &'a str,
    soa: Soa,
    records: &'a [&'a PlannedRecord],
    nameservers: &'a [String],
    largest_ttl: Option<u32>,
}

#[derive(Serialize)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
struct ReplicaPayload<'a> {
    name: &'a str,
    unicode: &'a str,
    masters: &'a [String],
}

fn pdns_row(record: &PdnsRecord) -> PdnsRow {
    PdnsRow {
        name: record.name.clone(),
        kind: record.kind.clone(),
        content: record.content.clone(),
        ttl: record.ttl,
        prio: record.prio,
        disabled: record.disabled.is_some_and(|disabled| disabled != 0),
    }
}

struct Planned {
    zone: PlannedZone,
    missing: Option<&'static str>,
    damaged: Option<u64>,
}

fn plan(parsed: &Snapshot, index: &Index<'_>, raw: &str, ascii: &str) -> Planned {
    if let Some(domain) = index.pdns(parsed, ascii) {
        if parsed.pdns.records.is_none() {
            return Planned {
                zone: zone::from_pdns(raw, &[]),
                missing: Some(problem::RECORDS_UNREAD),
                damaged: None,
            };
        }
        return Planned {
            zone: zone::from_pdns_rows(raw, index.records(parsed, domain.id).map(pdns_row)),
            missing: None,
            damaged: parsed.records_damaged.get(&domain.id).copied(),
        };
    }
    if let Some(bind) = parsed.bind.as_ref()
        && let Some(file) = index.bind(parsed, ascii).and_then(|entry| bind.file(entry))
    {
        return Planned {
            zone: zone::from_master(raw, file),
            missing: None,
            damaged: None,
        };
    }
    Planned {
        zone: zone::from_pdns(raw, &[]),
        missing: Some(problem::SOURCE_ABSENT),
        damaged: None,
    }
}

struct Listing<'d> {
    domain: &'d Domain,
    ascii: String,
    owner: Option<String>,
    owner_unreadable: bool,
}

fn zones(
    parsed: &Snapshot,
    index: &mut Index<'_>,
    out: &mut Out<'_>,
    counts: &mut Counts,
) -> Result<(), Stop> {
    let Some(domains) = parsed.panel.domain.as_deref() else {
        return Ok(());
    };
    for domain in domains {
        let ascii = ascii_of(&domain.name);
        let owner = domain
            .user
            .and_then(|id| index.user(id))
            .map(|(_, user)| key_of(KIND_USER, &user.name).text);
        let kind = index.kind_of(parsed, domain, &ascii);
        let listing = Listing {
            domain,
            ascii,
            owner,
            owner_unreadable: domain.damaged.has::<Domain>("users"),
        };
        let object = match kind {
            DomainKind::Slave => replica(parsed, index, counts, listing)?,
            DomainKind::Master => master(parsed, index, counts, listing, false)?,
            DomainKind::Unknown => master(parsed, index, counts, listing, true)?,
        };
        if let Some(object) = object {
            out.push(object)?;
        }
    }
    Ok(())
}

fn replica(
    parsed: &Snapshot,
    index: &mut Index<'_>,
    counts: &mut Counts,
    listing: Listing<'_>,
) -> Result<Option<Object>, Stop> {
    let ascii = listing.ascii.as_str();
    let Some(more) = index.claim(KIND_REPLICA, ascii) else {
        return Ok(None);
    };
    let key = key_of(KIND_REPLICA, ascii);
    let mut problems = Vec::new();
    let (name, unicode) = match zone::names(&listing.domain.name) {
        Some(names) => names,
        None => {
            problems.push(
                Stored::new(Severity::Blocker, problem::ZONE_NAME_INVALID)
                    .param("name", shown(&listing.domain.name)),
            );
            (ascii.to_owned(), ascii.to_owned())
        }
    };
    if more > 0 {
        problems.push(Stored::new(Severity::Warning, problem::ZONE_DUPLICATE).param("count", more));
    }
    let as_master = index.listed(KIND_ZONE, ascii);
    if as_master > 0 {
        problems.push(Stored::new(Severity::Blocker, problem::BOTH_ROLES));
    }
    if key.long {
        problems.push(
            Stored::new(Severity::Blocker, problem::ZONE_NAME_TOO_LONG).param("limit", KEY_MAX),
        );
    }
    let masters = index.masters(parsed, ascii);
    let unreadable = index.masters_unreadable(parsed, ascii);
    if masters.is_empty() {
        problems.push(Stored::new(Severity::Blocker, problem::MASTERS_MISSING));
    } else if unreadable > 0 {
        problems.push(
            Stored::new(Severity::Warning, problem::MASTERS_UNREADABLE).param("count", unreadable),
        );
    }
    if let Some((listed, kept)) = index.masters_cut(parsed, ascii) {
        problems.push(
            Stored::new(Severity::Warning, problem::MASTERS_TRUNCATED)
                .param("listed", listed)
                .param("kept", kept),
        );
    }
    let mut sorted = masters.clone();
    sorted.sort();
    let digest = digest_of(
        listing.owner.as_deref(),
        &ReplicaPayload {
            name: &name,
            unicode: &unicode,
            masters: &sorted,
        },
    )?;
    counts.replicas += 1;
    Ok(Some(Object {
        kind: KIND_REPLICA,
        source_key: key.text,
        name: unicode.clone(),
        records: None,
        payload: serde_json::to_string(&ReplicaPayload {
            name: &name,
            unicode: &unicode,
            masters: &masters,
        })?,
        parent_key: listing.owner,
        digest,
        problems: serde_json::to_string(&problems)?,
        payload_read: true,
    }))
}

fn master(
    parsed: &Snapshot,
    index: &mut Index<'_>,
    counts: &mut Counts,
    listing: Listing<'_>,
    unknown: bool,
) -> Result<Option<Object>, Stop> {
    let ascii = listing.ascii.as_str();
    let Some(more) = index.claim(KIND_ZONE, ascii) else {
        return Ok(None);
    };
    let key = key_of(KIND_ZONE, ascii);
    let planned = plan(parsed, index, &listing.domain.name, ascii);
    let zone = planned.zone;
    let mut problems: Vec<Stored> = zone
        .problems
        .iter()
        .map(|found| Stored::of_zone(found, &zone.unicode))
        .collect();
    if let Some(missing) = planned.missing {
        problems.push(Stored::new(Severity::Blocker, missing));
    }
    if let Some(count) = planned.damaged {
        problems.push(
            Stored::new(Severity::Warning, problem::RECORDS_UNREADABLE).param("count", count),
        );
    }
    if unknown {
        problems.push(Stored::new(Severity::Blocker, problem::KIND_UNKNOWN));
    }
    if more > 0 {
        problems.push(Stored::new(Severity::Warning, problem::ZONE_DUPLICATE).param("count", more));
    }
    if key.long {
        problems.push(
            Stored::new(Severity::Blocker, problem::ZONE_NAME_TOO_LONG).param("limit", KEY_MAX),
        );
    }
    if index.signed(parsed, ascii) {
        problems.push(Stored::new(Severity::Warning, problem::ZONE_SIGNED));
    }
    if listing.owner_unreadable {
        problems.push(Stored::new(Severity::Warning, problem::OWNER_UNREADABLE));
    }
    counts.records += count_of(zone.records.len());
    let mut records: Vec<&PlannedRecord> = zone.records.iter().collect();
    records.sort_by(|a, b| {
        (
            &a.name,
            a.kind.as_str(),
            &a.value,
            a.ttl,
            a.priority,
            a.weight,
            a.port,
        )
            .cmp(&(
                &b.name,
                b.kind.as_str(),
                &b.value,
                b.ttl,
                b.priority,
                b.weight,
                b.port,
            ))
    });
    let mut nameservers = zone.nameservers.clone();
    nameservers.sort();
    let digest = digest_of(
        listing.owner.as_deref(),
        &ZoneDigest {
            name: &zone.name,
            unicode: &zone.unicode,
            soa: zone.soa,
            records: &records,
            nameservers: &nameservers,
            largest_ttl: zone.largest_ttl,
        },
    )?;
    let payload = serde_json::to_string(&ZonePayload {
        name: &zone.name,
        unicode: &zone.unicode,
        soa: zone.soa,
        records: &records,
        serial: zone.serial,
        nameservers: &zone.nameservers,
        largest_ttl: zone.largest_ttl,
    })?;
    counts.zones += 1;
    Ok(Some(Object {
        kind: KIND_ZONE,
        source_key: key.text,
        name: zone.unicode.clone(),
        records: Some(i32::try_from(zone.records.len()).unwrap_or(i32::MAX)),
        parent_key: listing.owner,
        payload,
        digest,
        problems: serde_json::to_string(&problems)?,
        payload_read: planned.missing.is_none(),
    }))
}

fn category(error: &ArchiveError) -> (&'static str, &'static str) {
    match error {
        ArchiveError::TooLarge { .. } => (ERROR_TOO_LARGE, "too_large"),
        ArchiveError::Header { .. } => (ERROR_DAMAGED, "header"),
        ArchiveError::Read { .. } => (ERROR_DAMAGED, "read"),
        ArchiveError::Truncated { .. } => (ERROR_DAMAGED, "truncated"),
        ArchiveError::NoEnd => (ERROR_DAMAGED, "no_end"),
        ArchiveError::Trailing => (ERROR_DAMAGED, "trailing"),
        ArchiveError::NoManifest => (ERROR_FORMAT, "no_manifest"),
        ArchiveError::Unlisted { .. } => (ERROR_MANIFEST, "unlisted"),
        ArchiveError::Absent { .. } => (ERROR_MANIFEST, "absent"),
        ArchiveError::KindDiffers { .. } => (ERROR_MANIFEST, "kind_differs"),
        ArchiveError::Size { .. } => (ERROR_MANIFEST, "size"),
        ArchiveError::Digest { .. } => (ERROR_MANIFEST, "digest"),
        ArchiveError::Json { .. } => (ERROR_JSON, "json"),
        ArchiveError::Refused { reason, .. } => refusal_of(*reason),
    }
}

fn refusal_of(reason: Refusal) -> (&'static str, &'static str) {
    match reason {
        Refusal::NameTooLong { .. } => (ERROR_UNSAFE, "name_too_long"),
        Refusal::Nul => (ERROR_UNSAFE, "nul"),
        Refusal::NotUtf8 => (ERROR_UNSAFE, "not_utf8"),
        Refusal::Absolute => (ERROR_UNSAFE, "absolute"),
        Refusal::Climbs => (ERROR_UNSAFE, "climbs"),
        Refusal::Empty => (ERROR_UNSAFE, "empty_component"),
        Refusal::Layout => (ERROR_UNSAFE, "layout"),
        Refusal::Kind(_) => (ERROR_UNSAFE, "kind"),
        Refusal::Target => (ERROR_UNSAFE, "target"),
        Refusal::Parent => (ERROR_UNSAFE, "parent"),
        Refusal::Duplicate => (ERROR_UNSAFE, "duplicate"),
        Refusal::Data => (ERROR_DAMAGED, "data"),
        Refusal::PastEnd => (ERROR_DAMAGED, "past_end"),
        Refusal::TooLarge { .. } => (ERROR_TOO_LARGE, "member_too_large"),
        Refusal::Sum { .. } => (ERROR_TOO_LARGE, "sum"),
        Refusal::Line { .. } => (ERROR_TOO_LARGE, "line"),
        Refusal::Count { .. } => (ERROR_TOO_LARGE, "count"),
        Refusal::Names { .. } => (ERROR_TOO_LARGE, "names"),
        Refusal::Typed { .. } => (ERROR_TOO_LARGE, "typed"),
        Refusal::AfterManifest => (ERROR_MANIFEST, "after_manifest"),
        Refusal::ListedTwice => (ERROR_MANIFEST, "listed_twice"),
        Refusal::ListsItself => (ERROR_MANIFEST, "lists_itself"),
        Refusal::Digest => (ERROR_MANIFEST, "manifest_digest"),
        Refusal::Format => (ERROR_FORMAT, "format"),
        Refusal::Version => (ERROR_FORMAT, "version"),
        Refusal::SourceId => (ERROR_FORMAT, "source_id"),
    }
}

pub(crate) fn refused(error: &ArchiveError, archive: &str, field: &str) -> KeelError {
    let (key, code) = category(error);
    KeelError::validation(key)
        .field(field)
        .param(
            "member",
            error.member().map_or_else(|| shown(archive), shown),
        )
        .param("code", code)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_over_the_limit_keeps_a_prefix_and_ends_with_the_hash_of_the_whole() {
        let fits = key_of(KIND_USER, &"a".repeat(KEY_MAX - 5));
        assert_eq!((fits.text.len(), fits.long), (KEY_MAX, false));
        let long = key_of(KIND_USER, &"\u{e9}".repeat(KEY_MAX));
        let other = key_of(KIND_USER, &format!("{}x", "\u{e9}".repeat(KEY_MAX)));
        assert!(
            long.long && long.text.len() <= KEY_MAX,
            "{}",
            long.text.len()
        );
        assert!(long.text.starts_with("user:\u{e9}"));
        assert_ne!(long.text, other.text);
    }
}
