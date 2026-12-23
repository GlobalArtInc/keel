use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::io::{self, Read};
use std::mem::size_of;

use sha2::{Digest as _, Sha256};
use tar::Header;

use crate::snapshot::Manifest;

pub const MANIFEST: &str = "keel-import/manifest.json";
pub const BIND_INDEX: &str = "dns/bind/index.json";

const BLOCK: u64 = 512;
const CHUNK: usize = 64 * 1024;
const KIB: u64 = 1024;
const MIB: u64 = 1024 * KIB;
const GIB: u64 = 1024 * MIB;
const CONTENT: &str = "content";
const DIRECTORIES: [&str; 9] = [
    "panel",
    "dns",
    "dns/pdns",
    "dns/bind",
    "mail",
    "mysql",
    "certs",
    "cron",
    "keel-import",
];
const FIXED: [&str; 7] = [
    "dns/pdns/domains.json",
    "dns/pdns/records.json",
    "dns/pdns/signed.json",
    BIND_INDEX,
    "mail/passwd.json",
    "mysql/users.json",
    "cron/index.json",
];
const TABLE_NAME: usize = 64;
const FILE_NAME: usize = 200;
const ID: usize = 20;
const SHOWN: usize = 256;
const CHECKSUM_FIELD: std::ops::Range<usize> = 148..156;
const BASE_256: [u8; 4] = [0x80, 0, 0, 0];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    pub archive: u64,
    pub members: usize,
    pub metadata_member: u64,
    pub metadata_sum: u64,
    pub zone_file: u64,
    pub zone_line: u64,
    pub extension: u64,
    pub name: usize,
    pub rows: usize,
    pub typed: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            archive: 64 * GIB,
            members: 200_000,
            metadata_member: 64 * MIB,
            metadata_sum: 256 * MIB,
            zone_file: 16 * MIB,
            zone_line: 64 * KIB,
            extension: 64 * KIB,
            name: 4096,
            rows: 500_000,
            typed: 256 * MIB,
        }
    }
}

pub(crate) struct Budget {
    used: Cell<u64>,
    limit: u64,
    exceeded: Cell<bool>,
}

impl Budget {
    pub(crate) fn new(limit: u64, used: u64) -> Self {
        Self {
            used: Cell::new(used),
            limit,
            exceeded: Cell::new(false),
        }
    }

    pub(crate) fn charge(&self, bytes: u64) -> bool {
        match self.used.get().checked_add(bytes) {
            Some(used) if used <= self.limit => {
                self.used.set(used);
                true
            }
            _ => {
                self.exceeded.set(true);
                false
            }
        }
    }

    pub(crate) fn used(&self) -> u64 {
        self.used.get()
    }

    pub(crate) fn exceeded(&self) -> bool {
        self.exceeded.get()
    }

    pub(crate) fn refusal(&self, member: &str) -> ArchiveError {
        refused(member, Refusal::Typed { limit: self.limit })
    }
}

pub(crate) fn bytes(length: usize) -> u64 {
    u64::try_from(length).unwrap_or(u64::MAX)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    File,
    Directory,
    Symlink,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Member {
    pub name: String,
    pub kind: Kind,
    pub size: u64,
    pub sha256: [u8; 32],
    pub link: Option<String>,
}

impl Member {
    #[cfg(test)]
    pub(crate) fn weight(&self) -> u64 {
        member_weight(&self.name, self.link.as_ref())
    }
}

fn member_weight(name: &str, link: Option<&String>) -> u64 {
    bytes(size_of::<Member>())
        .saturating_add(bytes(name.len()))
        .saturating_add(bytes(link.map_or(0, String::len)))
}

pub struct Archive {
    pub(crate) manifest: Manifest,
    pub(crate) members: Vec<Member>,
    pub(crate) metadata: BTreeMap<String, Vec<u8>>,
    pub(crate) typed: u64,
}

impl Archive {
    pub fn manifest(&self) -> &Manifest {
        &self.manifest
    }

    pub fn members(&self) -> &[Member] {
        &self.members
    }

    pub fn metadata(&self, name: &str) -> Option<&[u8]> {
        self.metadata.get(name).map(Vec::as_slice)
    }

    pub fn kept(&self) -> u64 {
        let raw: usize = self.metadata.values().map(Vec::len).sum();
        bytes(raw)
    }

    pub fn typed(&self) -> u64 {
        self.typed
    }
}

impl fmt::Debug for Archive {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Archive")
            .field("manifest", &self.manifest)
            .field("members", &self.members.len())
            .field(
                "metadata",
                &self
                    .metadata
                    .iter()
                    .map(|(name, bytes)| (name.as_str(), bytes.len()))
                    .collect::<Vec<_>>(),
            )
            .field("typed", &self.typed)
            .finish()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Forbidden {
    HardLink,
    Symlink,
    Character,
    Block,
    Fifo,
    Contiguous,
    Sparse,
    Unknown(u8),
}

impl fmt::Display for Forbidden {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::HardLink => f.write_str("a hard link"),
            Self::Symlink => f.write_str("a symbolic link here"),
            Self::Character => f.write_str("a character device"),
            Self::Block => f.write_str("a block device"),
            Self::Fifo => f.write_str("a fifo"),
            Self::Contiguous => f.write_str("a contiguous file"),
            Self::Sparse => f.write_str("a sparse file"),
            Self::Unknown(byte) => write!(f, "an entry of type {byte:#04x}"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum Refusal {
    #[error("its name is longer than {limit} bytes")]
    NameTooLong { limit: usize },
    #[error("its name holds a NUL byte")]
    Nul,
    #[error("its name is not UTF-8")]
    NotUtf8,
    #[error("its name is absolute")]
    Absolute,
    #[error("its name climbs with . or ..")]
    Climbs,
    #[error("its name has an empty component")]
    Empty,
    #[error("its name is outside the layout of the archive")]
    Layout,
    #[error("{0} is not allowed")]
    Kind(Forbidden),
    #[error("a directory or a link carries data")]
    Data,
    #[error("its link target is empty, longer than the name limit, not UTF-8 or holds a NUL byte")]
    Target,
    #[error("a parent of it is a file or a symbolic link")]
    Parent,
    #[error("it is {size} bytes, over the limit of {limit}")]
    TooLarge { size: u64, limit: u64 },
    #[error("the metadata members exceed {limit} bytes in sum")]
    Sum { limit: u64 },
    #[error("a line is longer than {limit} bytes")]
    Line { limit: u64 },
    #[error("it runs past the end of the archive")]
    PastEnd,
    #[error("the archive holds more than {limit} members")]
    Count { limit: usize },
    #[error("the names and link targets of the members exceed {limit} bytes in sum")]
    Names { limit: u64 },
    #[error("the parsed rows exceed {limit} bytes")]
    Typed { limit: u64 },
    #[error("it appears twice")]
    Duplicate,
    #[error("it follows the manifest, which must be the last member")]
    AfterManifest,
    #[error("the manifest lists it twice")]
    ListedTwice,
    #[error("the manifest lists itself")]
    ListsItself,
    #[error("its sha256 in the manifest is not 64 lowercase hex digits")]
    Digest,
    #[error("its format is not keel-import-mgr5")]
    Format,
    #[error("its version is not 1")]
    Version,
    #[error("its source id is not 16 lowercase hex digits")]
    SourceId,
}

#[derive(Debug, thiserror::Error)]
pub enum ArchiveError {
    #[error("the archive is {size} bytes, over the limit of {limit}")]
    TooLarge { size: u64, limit: u64 },
    #[error("the header at byte {offset} is refused: {reason}")]
    Header { offset: u64, reason: &'static str },
    #[error("{}: {reason}", shown(.member))]
    Refused { member: String, reason: Refusal },
    #[error("{}: the archive cannot be read: {source}", shown_place(.member.as_deref()))]
    Read {
        member: Option<String>,
        #[source]
        source: io::Error,
    },
    #[error("{}: the archive ends before its declared size", shown_place(.member.as_deref()))]
    Truncated { member: Option<String> },
    #[error("the archive ends without its two zero blocks")]
    NoEnd,
    #[error("the archive carries data after its end")]
    Trailing,
    #[error("the archive carries no manifest")]
    NoManifest,
    #[error("{}: the manifest does not list it", shown(.member))]
    Unlisted { member: String },
    #[error("{}: the manifest lists it but the archive does not carry it", shown(.member))]
    Absent { member: String },
    #[error("{}: the manifest lists it as another kind", shown(.member))]
    KindDiffers { member: String },
    #[error("{}: it is {actual} bytes, the manifest says {listed}", shown(.member))]
    Size {
        member: String,
        actual: u64,
        listed: u64,
    },
    #[error("{}: its sha256 differs from the manifest", shown(.member))]
    Digest { member: String },
    #[error("{}: {reason}", shown(.member))]
    Json { member: String, reason: String },
}

impl ArchiveError {
    pub fn member(&self) -> Option<&str> {
        match self {
            Self::Refused { member, .. }
            | Self::Unlisted { member }
            | Self::Absent { member }
            | Self::KindDiffers { member }
            | Self::Size { member, .. }
            | Self::Digest { member }
            | Self::Json { member, .. } => Some(member),
            Self::Read { member, .. } | Self::Truncated { member } => member.as_deref(),
            Self::TooLarge { .. }
            | Self::Header { .. }
            | Self::NoEnd
            | Self::Trailing
            | Self::NoManifest => None,
        }
    }
}

pub(crate) fn shown(raw: impl AsRef<[u8]>) -> String {
    let raw = raw.as_ref();
    let end = raw.len().min(SHOWN);
    let text: String = String::from_utf8_lossy(raw.get(..end).unwrap_or_default())
        .chars()
        .map(|c| if c.is_control() { '?' } else { c })
        .collect();
    if end < raw.len() {
        format!("{text}…")
    } else {
        text
    }
}

fn shown_place(member: Option<&str>) -> String {
    member.map_or_else(|| "the archive".to_owned(), shown)
}

fn refused(member: impl Into<String>, reason: Refusal) -> ArchiveError {
    ArchiveError::Refused {
        member: member.into(),
        reason,
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Area {
    Metadata { zone: bool },
    Manifest,
    Content,
}

pub fn read<R: Read>(reader: R, size: u64, limits: &Limits) -> Result<Archive, ArchiveError> {
    if size > limits.archive {
        return Err(ArchiveError::TooLarge {
            size,
            limit: limits.archive,
        });
    }
    let walk = Walk {
        source: Source {
            reader,
            offset: 0,
            size,
        },
        limits,
        buffer: vec![0; CHUNK],
        seen: BTreeMap::new(),
        metadata: BTreeMap::new(),
        manifest: None,
        names: 0,
        sum: 0,
        budget: Budget::new(limits.typed, 0),
    };
    walk.run()
}

struct Source<R> {
    reader: R,
    offset: u64,
    size: u64,
}

impl<R: Read> Source<R> {
    fn fill(&mut self, buf: &mut [u8], member: Option<&str>) -> Result<(), ArchiveError> {
        let wanted = bytes(buf.len());
        if self
            .offset
            .checked_add(wanted)
            .is_none_or(|end| end > self.size)
        {
            return Err(ArchiveError::Truncated {
                member: member.map(str::to_owned),
            });
        }
        let mut filled = 0;
        while let Some(rest) = buf.get_mut(filled..).filter(|rest| !rest.is_empty()) {
            match self.reader.read(rest) {
                Ok(0) => {
                    return Err(ArchiveError::Truncated {
                        member: member.map(str::to_owned),
                    });
                }
                Ok(read) => filled += read.min(rest.len()),
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(source) => {
                    return Err(ArchiveError::Read {
                        member: member.map(str::to_owned),
                        source,
                    });
                }
            }
        }
        self.offset += wanted;
        Ok(())
    }

    fn at_end(&mut self) -> Result<bool, ArchiveError> {
        let mut probe = [0u8; 1];
        loop {
            match self.reader.read(&mut probe) {
                Ok(read) => return Ok(read == 0),
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(source) => {
                    return Err(ArchiveError::Read {
                        member: None,
                        source,
                    });
                }
            }
        }
    }

    fn exhausted(&self) -> bool {
        self.offset >= self.size
    }
}

#[derive(Default)]
struct Pax {
    path: Option<Vec<u8>>,
    link: Option<Vec<u8>>,
    size: Option<u64>,
    sparse: bool,
}

#[derive(Default)]
struct Pending {
    pax: Option<Pax>,
    long_name: Option<Vec<u8>>,
    long_link: Option<Vec<u8>>,
}

impl Pending {
    fn is_empty(&self) -> bool {
        self.pax.is_none() && self.long_name.is_none() && self.long_link.is_none()
    }
}

struct Seen {
    kind: Kind,
    size: u64,
    sha256: [u8; 32],
    link: Option<String>,
}

struct Walk<'l, R> {
    source: Source<R>,
    limits: &'l Limits,
    buffer: Vec<u8>,
    seen: BTreeMap<String, Seen>,
    metadata: BTreeMap<String, Vec<u8>>,
    manifest: Option<Vec<u8>>,
    names: u64,
    sum: u64,
    budget: Budget,
}

impl<R: Read> Walk<'_, R> {
    fn run(mut self) -> Result<Archive, ArchiveError> {
        let mut pending = Pending::default();
        loop {
            if self.source.exhausted() {
                return Err(ArchiveError::NoEnd);
            }
            let offset = self.source.offset;
            let mut header = Header::new_old();
            self.source.fill(header.as_mut_bytes(), None)?;
            if header.as_bytes().iter().all(|byte| *byte == 0) {
                if !pending.is_empty() {
                    return Err(header_error(
                        offset,
                        "an extension header is not followed by a member",
                    ));
                }
                if self.source.exhausted() {
                    return Err(ArchiveError::NoEnd);
                }
                let mut second = [0u8; BLOCK as usize];
                self.source.fill(&mut second, None)?;
                if second.iter().any(|byte| *byte != 0) {
                    return Err(header_error(
                        offset,
                        "a single zero block does not end the archive",
                    ));
                }
                break;
            }
            checked(&header, offset)?;
            let declared = entry_size(&header, offset)?;
            match header.entry_type().as_byte() {
                b'x' => {
                    if pending.pax.is_some() {
                        return Err(header_error(offset, "two pax headers precede one member"));
                    }
                    let bytes = self.extension(declared, offset)?;
                    pending.pax = Some(pax(&bytes).map_err(|reason| header_error(offset, reason))?);
                }
                b'L' => {
                    if pending.long_name.is_some() {
                        return Err(header_error(offset, "two long names precede one member"));
                    }
                    pending.long_name = Some(self.long(declared, offset)?);
                }
                b'K' => {
                    if pending.long_link.is_some() {
                        return Err(header_error(offset, "two long links precede one member"));
                    }
                    pending.long_link = Some(self.long(declared, offset)?);
                }
                b'g' => {
                    return Err(header_error(offset, "a global pax header is not allowed"));
                }
                byte => {
                    let pending = std::mem::take(&mut pending);
                    self.member(&header, byte, declared, pending, offset)?;
                }
            }
        }
        self.trailer()?;
        parents(&self.seen)?;
        let bytes = self.manifest.take().ok_or(ArchiveError::NoManifest)?;
        let manifest = Manifest::parse(&bytes, self.limits, &self.budget)?;
        drop(bytes);
        listed(&manifest, &self.seen)?;
        let members = self
            .seen
            .into_iter()
            .map(|(name, seen)| Member {
                name,
                kind: seen.kind,
                size: seen.size,
                sha256: seen.sha256,
                link: seen.link,
            })
            .collect();
        Ok(Archive {
            manifest,
            members,
            metadata: self.metadata,
            typed: self.budget.used(),
        })
    }

    fn member(
        &mut self,
        header: &Header,
        byte: u8,
        declared: u64,
        pending: Pending,
        offset: u64,
    ) -> Result<(), ArchiveError> {
        let Pending {
            pax,
            long_name,
            long_link,
        } = pending;
        let pax = pax.unwrap_or_default();
        let raw = match (pax.path, long_name) {
            (Some(_), Some(_)) => {
                return Err(header_error(
                    offset,
                    "a pax path and a long name name one member",
                ));
            }
            (Some(path), None) | (None, Some(path)) => path,
            (None, None) => header.path_bytes().into_owned(),
        };
        let target = match (pax.link, long_link) {
            (Some(_), Some(_)) => {
                return Err(header_error(
                    offset,
                    "a pax link path and a long link name one member",
                ));
            }
            (Some(target), None) | (None, Some(target)) => Some(target),
            (None, None) => header.link_name_bytes().map(|target| target.into_owned()),
        };
        let directory = byte == b'5';
        let (name, area) = classify(&raw, directory, self.limits)
            .map_err(|reason| refused(shown(&raw), reason))?;
        let kind =
            entry_kind(byte, area, pax.sparse).map_err(|reason| refused(name.clone(), reason))?;
        if kind == Kind::Symlink && name.starts_with("content/db/") {
            return Err(refused(name, Refusal::Kind(Forbidden::Symlink)));
        }
        if self.manifest.is_some() {
            return Err(refused(name, Refusal::AfterManifest));
        }
        if area != Area::Manifest && self.seen.len() >= self.limits.members {
            return Err(refused(
                name,
                Refusal::Count {
                    limit: self.limits.members,
                },
            ));
        }
        let link = match kind {
            Kind::Symlink => Some(
                link_target(target, self.limits).ok_or_else(|| refused(&name, Refusal::Target))?,
            ),
            Kind::File | Kind::Directory => None,
        };
        let size = pax.size.unwrap_or(declared);
        if kind != Kind::File && size != 0 {
            return Err(refused(name, Refusal::Data));
        }
        let keeps = kind == Kind::File && area != Area::Content;
        if keeps {
            let limit = match area {
                Area::Metadata { zone: true } => self.limits.zone_file,
                _ => self.limits.metadata_member,
            };
            if size > limit {
                return Err(refused(name, Refusal::TooLarge { size, limit }));
            }
            if self
                .sum
                .checked_add(size)
                .is_none_or(|sum| sum > self.limits.metadata_sum)
            {
                return Err(refused(
                    name,
                    Refusal::Sum {
                        limit: self.limits.metadata_sum,
                    },
                ));
            }
        }
        if padded(size)
            .and_then(|padded| self.source.offset.checked_add(padded))
            .is_none_or(|end| end > self.source.size)
        {
            return Err(refused(name, Refusal::PastEnd));
        }
        let names = self
            .names
            .saturating_add(bytes(name.len()))
            .saturating_add(bytes(link.as_ref().map_or(0, String::len)));
        if names > self.limits.metadata_member {
            return Err(refused(
                name,
                Refusal::Names {
                    limit: self.limits.metadata_member,
                },
            ));
        }
        if self.seen.contains_key(&name) {
            return Err(refused(name, Refusal::Duplicate));
        }
        if area != Area::Manifest && !self.budget.charge(member_weight(&name, link.as_ref())) {
            return Err(self.budget.refusal(&name));
        }
        self.names = names;
        let line = match area {
            Area::Metadata { zone: true } => Some(self.limits.zone_line),
            _ => None,
        };
        let mut kept = if keeps {
            self.sum += size;
            let capacity = usize::try_from(size).map_err(|_| {
                refused(
                    name.clone(),
                    Refusal::TooLarge {
                        size,
                        limit: self.limits.metadata_member,
                    },
                )
            })?;
            Some(Vec::with_capacity(capacity))
        } else {
            None
        };
        let sha256 = self.data(&name, size, kept.as_mut(), line)?;
        match (area, kept) {
            (Area::Manifest, Some(bytes)) => self.manifest = Some(bytes),
            (_, kept) => {
                if let Some(bytes) = kept {
                    self.metadata.insert(name.clone(), bytes);
                }
                self.seen.insert(
                    name,
                    Seen {
                        kind,
                        size,
                        sha256,
                        link,
                    },
                );
            }
        }
        Ok(())
    }

    fn data(
        &mut self,
        name: &str,
        size: u64,
        mut kept: Option<&mut Vec<u8>>,
        line_limit: Option<u64>,
    ) -> Result<[u8; 32], ArchiveError> {
        let mut hasher = Sha256::new();
        let mut left = size;
        let mut line = 0u64;
        while left > 0 {
            let take = usize::try_from(left.min(bytes(CHUNK))).unwrap_or(CHUNK);
            let chunk = self
                .buffer
                .get_mut(..take)
                .ok_or_else(|| refused(name, Refusal::PastEnd))?;
            self.source.fill(chunk, Some(name))?;
            if let Some(limit) = line_limit {
                for byte in chunk.iter() {
                    if *byte == b'\n' {
                        line = 0;
                    } else {
                        line += 1;
                        if line > limit {
                            return Err(refused(name, Refusal::Line { limit }));
                        }
                    }
                }
            }
            hasher.update(&*chunk);
            if let Some(kept) = kept.as_deref_mut() {
                kept.extend_from_slice(chunk);
            }
            left -= bytes(take).min(left);
        }
        self.padding(size, Some(name))?;
        Ok(hasher.finalize().into())
    }

    fn long(&mut self, declared: u64, offset: u64) -> Result<Vec<u8>, ArchiveError> {
        let mut bytes = self.extension(declared, offset)?;
        while bytes.last() == Some(&0) {
            bytes.pop();
        }
        Ok(bytes)
    }

    fn extension(&mut self, declared: u64, offset: u64) -> Result<Vec<u8>, ArchiveError> {
        if declared > self.limits.extension {
            return Err(header_error(
                offset,
                "an extension header is over its limit",
            ));
        }
        if padded(declared)
            .and_then(|padded| self.source.offset.checked_add(padded))
            .is_none_or(|end| end > self.source.size)
        {
            return Err(header_error(
                offset,
                "an extension header runs past the end of the archive",
            ));
        }
        let mut bytes = vec![0; usize::try_from(declared).unwrap_or(0)];
        self.source.fill(&mut bytes, None)?;
        self.padding(declared, None)?;
        Ok(bytes)
    }

    fn padding(&mut self, size: u64, member: Option<&str>) -> Result<(), ArchiveError> {
        let rest = usize::try_from((BLOCK - size % BLOCK) % BLOCK).unwrap_or(0);
        let mut pad = [0u8; BLOCK as usize];
        match pad.get_mut(..rest) {
            Some(pad) => self.source.fill(pad, member),
            None => Ok(()),
        }
    }

    fn trailer(&mut self) -> Result<(), ArchiveError> {
        while !self.source.exhausted() {
            let left = self.source.size - self.source.offset;
            let take = usize::try_from(left.min(bytes(CHUNK))).unwrap_or(CHUNK);
            let Some(chunk) = self.buffer.get_mut(..take) else {
                return Err(ArchiveError::Trailing);
            };
            self.source.fill(chunk, None)?;
            if chunk.iter().any(|byte| *byte != 0) {
                return Err(ArchiveError::Trailing);
            }
        }
        if self.source.at_end()? {
            Ok(())
        } else {
            Err(ArchiveError::Trailing)
        }
    }
}

fn header_error(offset: u64, reason: &'static str) -> ArchiveError {
    ArchiveError::Header { offset, reason }
}

fn padded(size: u64) -> Option<u64> {
    size.checked_add(BLOCK - 1).map(|size| size & !(BLOCK - 1))
}

fn entry_size(header: &Header, offset: u64) -> Result<u64, ArchiveError> {
    let field = &header.as_old().size;
    let not_a_number = || header_error(offset, "its size field is not a number");
    if field[0] & 0x80 == 0 {
        return header.entry_size().map_err(|_| not_a_number());
    }
    let (high, low) = field.split_at(BASE_256.len());
    if high != BASE_256 {
        return Err(not_a_number());
    }
    let low: [u8; 8] = low.try_into().map_err(|_| not_a_number())?;
    Ok(u64::from_be_bytes(low))
}

fn checked(header: &Header, offset: u64) -> Result<(), ArchiveError> {
    if header.as_ustar().is_none() && header.as_gnu().is_none() {
        return Err(header_error(
            offset,
            "it is neither a ustar nor a gnu header",
        ));
    }
    let stored = header
        .cksum()
        .map_err(|_| header_error(offset, "its checksum field is not a number"))?;
    let sum: u32 = header
        .as_bytes()
        .iter()
        .enumerate()
        .map(|(index, byte)| {
            if CHECKSUM_FIELD.contains(&index) {
                u32::from(b' ')
            } else {
                u32::from(*byte)
            }
        })
        .sum();
    if sum != stored {
        return Err(header_error(offset, "its checksum does not match"));
    }
    Ok(())
}

fn pax(mut bytes: &[u8]) -> Result<Pax, &'static str> {
    const MALFORMED: &str = "a pax record is malformed";
    let mut pax = Pax::default();
    let mut keys = BTreeSet::new();
    while !bytes.is_empty() {
        let space = bytes
            .iter()
            .position(|byte| *byte == b' ')
            .ok_or(MALFORMED)?;
        let digits = bytes.get(..space).ok_or(MALFORMED)?;
        let length = decimal(digits).ok_or(MALFORMED)?;
        let length = usize::try_from(length).map_err(|_| MALFORMED)?;
        if length <= space + 1 || length > bytes.len() {
            return Err(MALFORMED);
        }
        let (record, rest) = bytes.split_at(length);
        if record.last() != Some(&b'\n') {
            return Err(MALFORMED);
        }
        let body = record.get(space + 1..length - 1).ok_or(MALFORMED)?;
        let equals = body
            .iter()
            .position(|byte| *byte == b'=')
            .ok_or(MALFORMED)?;
        let (key, value) = body.split_at(equals);
        let value = value.get(1..).ok_or(MALFORMED)?;
        if !keys.insert(key) {
            return Err("a pax key appears twice");
        }
        match key {
            b"path" => pax.path = Some(value.to_vec()),
            b"linkpath" => pax.link = Some(value.to_vec()),
            b"size" => pax.size = Some(decimal(value).ok_or(MALFORMED)?),
            key if key.starts_with(b"GNU.sparse.") => pax.sparse = true,
            _ => {}
        }
        bytes = rest;
    }
    Ok(pax)
}

fn decimal(digits: &[u8]) -> Option<u64> {
    if digits.is_empty() || digits.len() > 20 || !digits.iter().all(u8::is_ascii_digit) {
        return None;
    }
    std::str::from_utf8(digits).ok()?.parse().ok()
}

fn link_target(target: Option<Vec<u8>>, limits: &Limits) -> Option<String> {
    let target = target.filter(|target| {
        !target.is_empty() && target.len() <= limits.name && !target.contains(&0)
    })?;
    String::from_utf8(target).ok()
}

fn entry_kind(byte: u8, area: Area, sparse: bool) -> Result<Kind, Refusal> {
    let kind = match byte {
        b'0' | 0 => Kind::File,
        b'5' => Kind::Directory,
        b'2' if area == Area::Content => Kind::Symlink,
        b'2' => return Err(Refusal::Kind(Forbidden::Symlink)),
        b'1' => return Err(Refusal::Kind(Forbidden::HardLink)),
        b'3' => return Err(Refusal::Kind(Forbidden::Character)),
        b'4' => return Err(Refusal::Kind(Forbidden::Block)),
        b'6' => return Err(Refusal::Kind(Forbidden::Fifo)),
        b'7' => return Err(Refusal::Kind(Forbidden::Contiguous)),
        b'S' => return Err(Refusal::Kind(Forbidden::Sparse)),
        other => return Err(Refusal::Kind(Forbidden::Unknown(other))),
    };
    if sparse {
        return Err(Refusal::Kind(Forbidden::Sparse));
    }
    Ok(kind)
}

fn classify(raw: &[u8], directory: bool, limits: &Limits) -> Result<(String, Area), Refusal> {
    if raw.len() > limits.name {
        return Err(Refusal::NameTooLong { limit: limits.name });
    }
    if raw.contains(&0) {
        return Err(Refusal::Nul);
    }
    let text = std::str::from_utf8(raw).map_err(|_| Refusal::NotUtf8)?;
    let name = if directory {
        text.strip_suffix('/').unwrap_or(text)
    } else {
        text
    };
    if name.starts_with('/') {
        return Err(Refusal::Absolute);
    }
    if name.is_empty() {
        return Err(Refusal::Empty);
    }
    for component in name.split('/') {
        match component {
            "" => return Err(Refusal::Empty),
            "." | ".." => return Err(Refusal::Climbs),
            _ => {}
        }
    }
    let area = if name == CONTENT || name.starts_with("content/") {
        content(name, directory)?;
        Area::Content
    } else if directory {
        if !DIRECTORIES.contains(&name) {
            return Err(Refusal::Layout);
        }
        Area::Metadata { zone: false }
    } else if name == MANIFEST {
        Area::Manifest
    } else {
        Area::Metadata {
            zone: metadata_file(name).ok_or(Refusal::Layout)?,
        }
    };
    Ok((name.to_owned(), area))
}

fn content(name: &str, directory: bool) -> Result<(), Refusal> {
    let mut components = name.split('/').skip(1);
    let (Some(part), id) = (components.next(), components.next()) else {
        return if directory {
            Ok(())
        } else {
            Err(Refusal::Layout)
        };
    };
    let deeper = components.next().is_some();
    let fits = match (part, id) {
        ("site" | "mail", None) => directory,
        ("site" | "mail", Some(id)) => digits(id) && (deeper || directory),
        ("db", None) => directory,
        ("db", Some(file)) => {
            !deeper && !directory && file.strip_suffix(".sql").is_some_and(digits)
        }
        _ => false,
    };
    if fits { Ok(()) } else { Err(Refusal::Layout) }
}

fn digits(text: &str) -> bool {
    !text.is_empty() && text.len() <= ID && text.bytes().all(|byte| byte.is_ascii_digit())
}

fn metadata_file(name: &str) -> Option<bool> {
    if FIXED.contains(&name) {
        return Some(false);
    }
    if let Some(table) = name
        .strip_prefix("panel/")
        .and_then(|rest| rest.strip_suffix(".json"))
    {
        let fits = !table.is_empty()
            && table.len() <= TABLE_NAME
            && table
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_');
        return fits.then_some(false);
    }
    if let Some(file) = name
        .strip_prefix("dns/bind/")
        .and_then(|rest| rest.strip_suffix(".zone"))
    {
        return file_name(file).then_some(true);
    }
    if let Some(rest) = name.strip_prefix("certs/") {
        let file = rest
            .strip_suffix(".crt")
            .or_else(|| rest.strip_suffix(".key"))
            .or_else(|| rest.strip_suffix(".ca"));
        return file.is_some_and(file_name).then_some(false);
    }
    name.strip_prefix("cron/")
        .and_then(|rest| rest.strip_suffix(".txt"))
        .is_some_and(file_name)
        .then_some(false)
}

fn file_name(text: &str) -> bool {
    let mut bytes = text.bytes();
    bytes
        .next()
        .is_some_and(|first| first.is_ascii_alphanumeric())
        && text.len() <= FILE_NAME
        && bytes.all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
}

pub(crate) fn zone_file(name: &str) -> bool {
    metadata_file(name) == Some(true)
}

fn parents(seen: &BTreeMap<String, Seen>) -> Result<(), ArchiveError> {
    for (name, entry) in seen {
        if entry.kind == Kind::Directory {
            continue;
        }
        let prefix = format!("{name}/");
        if let Some((child, _)) = seen.range(prefix.clone()..).next()
            && child.starts_with(&prefix)
        {
            return Err(refused(child.clone(), Refusal::Parent));
        }
    }
    Ok(())
}

fn listed(manifest: &Manifest, seen: &BTreeMap<String, Seen>) -> Result<(), ArchiveError> {
    let mut listing = BTreeMap::new();
    for entry in &manifest.members {
        let (name, directory) = match entry.name.strip_suffix('/') {
            Some(name) => (name, true),
            None => (entry.name.as_str(), false),
        };
        if name == MANIFEST {
            return Err(refused(MANIFEST, Refusal::ListsItself));
        }
        if listing.insert(name, (entry, directory)).is_some() {
            return Err(refused(name, Refusal::ListedTwice));
        }
    }
    for (name, seen) in seen {
        let Some((entry, directory)) = listing.remove(name.as_str()) else {
            if seen.kind == Kind::Directory {
                continue;
            }
            return Err(ArchiveError::Unlisted {
                member: name.clone(),
            });
        };
        if directory != (seen.kind == Kind::Directory) {
            return Err(ArchiveError::KindDiffers {
                member: name.clone(),
            });
        }
        if entry.size != seen.size {
            return Err(ArchiveError::Size {
                member: name.clone(),
                actual: seen.size,
                listed: entry.size,
            });
        }
        let digest = hex32(&entry.sha256).ok_or_else(|| refused(name.clone(), Refusal::Digest))?;
        if digest != seen.sha256 {
            return Err(ArchiveError::Digest {
                member: name.clone(),
            });
        }
    }
    match listing.into_keys().next() {
        Some(name) => Err(ArchiveError::Absent {
            member: name.to_owned(),
        }),
        None => Ok(()),
    }
}

pub(crate) fn hex32(text: &str) -> Option<[u8; 32]> {
    let bytes = text.as_bytes();
    if bytes.len() != 64 {
        return None;
    }
    let mut out = [0u8; 32];
    let (pairs, _) = bytes.as_chunks::<2>();
    for (slot, [high, low]) in out.iter_mut().zip(pairs) {
        *slot = (nibble(*high)? << 4) | nibble(*low)?;
    }
    Some(out)
}

fn nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use tar::EntryType;

    use super::*;
    use crate::testing::{Counting, Tar, header, long_header, pax_header};

    type Case<T> = (&'static str, Vec<u8>, Limits, fn(&T) -> bool);

    fn default_read(bytes: &[u8]) -> Result<Archive, ArchiveError> {
        read(bytes, bytes.len() as u64, &Limits::default())
    }

    fn refusal(bytes: &[u8]) -> (Option<String>, Refusal) {
        match default_read(bytes).unwrap_err() {
            ArchiveError::Refused { member, reason } => (Some(member), reason),
            other => panic!("not a refusal: {other}"),
        }
    }

    fn prefixed(prefix: &[u8], tar: Tar) -> Vec<u8> {
        let mut bytes = prefix.to_vec();
        bytes.extend_from_slice(&tar.finish());
        bytes
    }

    fn with_pax(records: &[(&str, &[u8])], name: &[u8], kind: EntryType, data: &[u8]) -> Tar {
        let mut tar = Tar::new();
        tar.push(&pax_header(records));
        tar.raw(name, kind, data, false)
    }

    #[test]
    fn an_archive_with_a_climbing_name_a_link_or_a_device_is_refused() {
        let climbing = Tar::new().raw(b"panel/../users.json", EntryType::Regular, b"{}", false);
        assert_eq!(refusal(&climbing.finish()).1, Refusal::Climbs);
        let absolute = Tar::new().raw(b"/etc/passwd", EntryType::Regular, b"x", false);
        assert_eq!(refusal(&absolute.finish()).1, Refusal::Absolute);
        let symlink = Tar::new().link(b"panel/users.json", b"x", false);
        assert_eq!(
            refusal(&symlink.finish()),
            (
                Some("panel/users.json".to_owned()),
                Refusal::Kind(Forbidden::Symlink)
            )
        );
        let hard = Tar::new().raw(b"content/site/1/a", EntryType::Link, b"", false);
        assert_eq!(
            refusal(&hard.finish()).1,
            Refusal::Kind(Forbidden::HardLink)
        );
        let device = Tar::new().raw(b"content/site/1/tty", EntryType::Char, b"", false);
        assert_eq!(
            refusal(&device.finish()).1,
            Refusal::Kind(Forbidden::Character)
        );
        let allowed = Tar::new()
            .raw(b"content/site/1/", EntryType::Directory, b"", false)
            .link(b"content/site/1/link", b"../1/index.html", true)
            .finish();
        let archive = default_read(&allowed).unwrap();
        assert_eq!(
            archive
                .members()
                .iter()
                .map(|member| (member.name.as_str(), member.kind, member.link.as_deref()))
                .collect::<Vec<_>>(),
            [
                ("content/site/1", Kind::Directory, None),
                (
                    "content/site/1/link",
                    Kind::Symlink,
                    Some("../1/index.html")
                )
            ]
        );
    }

    #[test]
    fn a_member_over_its_limit_is_refused_before_it_is_read() {
        let limits = Limits::default();
        let huge = limits.archive;
        let (reader, count) = Counting::new(Vec::new());
        assert!(matches!(
            read(reader, limits.archive + 1, &limits).unwrap_err(),
            ArchiveError::TooLarge { .. }
        ));
        assert_eq!(count.get(), 0);

        let cases = [
            ("dns/bind/1.zone", limits.zone_file + 1, limits.zone_file),
            (
                "panel/users.json",
                limits.metadata_member + 1,
                limits.metadata_member,
            ),
            (MANIFEST, limits.metadata_member + 1, limits.metadata_member),
        ];
        for (name, size, limit) in cases {
            let bytes = header(name.as_bytes(), EntryType::Regular, size).to_vec();
            let (reader, count) = Counting::new(bytes);
            let error = read(reader, huge, &limits).unwrap_err();
            assert!(
                matches!(&error, ArchiveError::Refused { member, reason: Refusal::TooLarge { limit: l, .. } } if member == name && *l == limit),
                "{error}"
            );
            assert_eq!(count.get(), BLOCK);
        }

        let small = Limits {
            metadata_sum: 1024,
            members: 1,
            ..limits
        };
        let mut bytes = Tar::new().file("panel/users.json", &[b' '; 1000]).bytes();
        bytes.extend_from_slice(&header(b"panel/domain.json", EntryType::Regular, 100));
        let (reader, count) = Counting::new(bytes);
        let error = read(
            reader,
            huge,
            &Limits {
                members: 2,
                ..small
            },
        )
        .unwrap_err();
        assert!(
            matches!(
                error,
                ArchiveError::Refused {
                    reason: Refusal::Sum { .. },
                    ..
                }
            ),
            "{error}"
        );
        assert_eq!(count.get(), 4 * BLOCK);
        let mut bytes = Tar::new().file("panel/users.json", b"{}").bytes();
        bytes.extend_from_slice(&header(b"panel/domain.json", EntryType::Regular, 2));
        let (reader, count) = Counting::new(bytes);
        let error = read(reader, huge, &small).unwrap_err();
        assert!(
            matches!(
                error,
                ArchiveError::Refused {
                    reason: Refusal::Count { limit: 1 },
                    ..
                }
            ),
            "{error}"
        );
        assert_eq!(count.get(), 3 * BLOCK);

        let bytes = header(b"././@PaxHeader", EntryType::XHeader, limits.extension + 1).to_vec();
        let (reader, count) = Counting::new(bytes);
        let error = read(reader, huge, &limits).unwrap_err();
        assert!(
            matches!(error, ArchiveError::Header { offset: 0, .. }),
            "{error}"
        );
        assert_eq!(count.get(), BLOCK);

        let bytes = header(b"panel/users.json", EntryType::Regular, 4096).to_vec();
        let error = read(bytes.as_slice(), 2048, &limits).unwrap_err();
        assert!(
            matches!(
                error,
                ArchiveError::Refused {
                    reason: Refusal::PastEnd,
                    ..
                }
            ),
            "{error}"
        );
    }

    #[test]
    fn a_digest_mismatch_names_the_member() {
        let mut tar = Tar::new()
            .file("panel/users.json", b"{}")
            .file("panel/domain.json", b"{}");
        tar.listing_mut()[1]["sha256"] = serde_json::json!("0".repeat(64));
        let error = default_read(&tar.finish()).unwrap_err();
        assert!(
            matches!(&error, ArchiveError::Digest { member } if member == "panel/domain.json"),
            "{error}"
        );
        assert_eq!(error.member(), Some("panel/domain.json"));
    }

    #[test]
    fn a_member_missing_from_the_manifest_or_from_the_archive_is_refused() {
        let unlisted = Tar::new()
            .file("panel/users.json", b"{}")
            .raw(b"panel/domain.json", EntryType::Regular, b"{}", false)
            .finish();
        let error = default_read(&unlisted).unwrap_err();
        assert!(
            matches!(&error, ArchiveError::Unlisted { member } if member == "panel/domain.json"),
            "{error}"
        );
        let mut absent = Tar::new().file("panel/users.json", b"{}");
        absent.list("dns/bind/1.zone", b"");
        let error = default_read(&absent.finish()).unwrap_err();
        assert!(
            matches!(&error, ArchiveError::Absent { member } if member == "dns/bind/1.zone"),
            "{error}"
        );
    }

    #[test]
    fn each_rule_of_the_walk_refuses_its_archive() {
        let mut base_256 = header(b"content/db/1.sql", EntryType::Regular, 0);
        base_256[124..136].copy_from_slice(&[0x81, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        let mut checksummed = Header::new_old();
        checksummed.as_mut_bytes().copy_from_slice(&base_256);
        checksummed.set_cksum();
        let mut lone_zero = Tar::new()
            .file("panel/users.json", b"{}")
            .bytes_with_manifest();
        lone_zero.extend_from_slice(&[0; 512]);
        lone_zero.extend_from_slice(&header(b"panel/x.json", EntryType::Regular, 0));
        lone_zero.extend_from_slice(&[0; 1024]);
        let mut half_end = Tar::new()
            .file("panel/users.json", b"{}")
            .bytes_with_manifest();
        half_end.extend_from_slice(&[0; 512]);
        let mut after = Tar::new()
            .file("panel/users.json", b"{}")
            .bytes_with_manifest();
        after.extend_from_slice(&Tar::new().file("panel/domain.json", b"{}").bytes());
        after.extend_from_slice(&[0; 1024]);
        let mut trailing = Tar::new().file("panel/users.json", b"{}").finish();
        trailing.push(1);
        let mut two_long_links = long_header(EntryType::GNULongLink, b"a");
        two_long_links.extend_from_slice(&long_header(EntryType::GNULongLink, b"b"));
        let mut listed_dir = Tar::new().raw(b"content/site/1/", EntryType::Directory, b"", false);
        listed_dir.list("content/site/1", b"");
        let mut listed_file = Tar::new().file("content/site/1/f", b"x");
        listed_file.listing_mut()[0]["name"] = serde_json::json!("content/site/1/f/");
        let mut sized_dir = Tar::new().raw(b"content/site/1/", EntryType::Directory, b"", false);
        sized_dir.list("content/site/1/", b"x");
        let long_target = vec![b'a'; 4097];

        let cases: Vec<Case<ArchiveError>> = vec![
            (
                "duplicate member",
                Tar::new()
                    .file("panel/users.json", b"{}")
                    .file("panel/users.json", b"{}")
                    .finish(),
                Limits::default(),
                |e| matches!(e, ArchiveError::Refused { reason: Refusal::Duplicate, .. }),
            ),
            (
                "NUL in a name",
                with_pax(&[("path", b"content/site/1/a\0b")], b"x", EntryType::Regular, b"")
                    .finish(),
                Limits::default(),
                |e| matches!(e, ArchiveError::Refused { reason: Refusal::Nul, .. }),
            ),
            (
                "sum of names",
                Tar::new()
                    .file("content/site/1/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", b"")
                    .file("content/site/1/bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb", b"")
                    .finish(),
                Limits { metadata_member: 100, ..Limits::default() },
                |e| matches!(e, ArchiveError::Refused { reason: Refusal::Names { .. }, .. }),
            ),
            (
                "a single zero block",
                lone_zero,
                Limits::default(),
                |e| matches!(e, ArchiveError::Header { reason, .. } if reason.contains("single zero block")),
            ),
            (
                "one zero block and the end",
                half_end,
                Limits::default(),
                |e| matches!(e, ArchiveError::NoEnd),
            ),
            (
                "no zero blocks",
                Tar::new().file("panel/users.json", b"{}").bytes_with_manifest(),
                Limits::default(),
                |e| matches!(e, ArchiveError::NoEnd) && e.to_string().contains("two zero blocks"),
            ),
            (
                "a member after the manifest",
                after,
                Limits::default(),
                |e| matches!(e, ArchiveError::Refused { member, reason: Refusal::AfterManifest } if member == "panel/domain.json"),
            ),
            ("data after the end", trailing, Limits::default(), |e| {
                matches!(e, ArchiveError::Trailing)
            }),
            (
                "a base-256 size above 64 bits",
                prefixed(checksummed.as_bytes(), Tar::new()),
                Limits::default(),
                |e| matches!(e, ArchiveError::Header { reason, .. } if reason.contains("not a number")),
            ),
            (
                "two GNU long links",
                prefixed(&two_long_links, Tar::new().link(b"content/site/1/l", b"", false)),
                Limits::default(),
                |e| matches!(e, ArchiveError::Header { reason, .. } if reason.contains("two long links")),
            ),
            (
                "a GNU long link over the name limit",
                prefixed(
                    &long_header(EntryType::GNULongLink, &long_target),
                    Tar::new().link(b"content/site/1/l", b"", false),
                ),
                Limits::default(),
                |e| matches!(e, ArchiveError::Refused { reason: Refusal::Target, .. }),
            ),
            (
                "a link target with NUL",
                with_pax(&[("linkpath", b"a\0b")], b"content/site/1/l", EntryType::Symlink, b"")
                    .finish(),
                Limits::default(),
                |e| matches!(e, ArchiveError::Refused { reason: Refusal::Target, .. }),
            ),
            (
                "a global pax header",
                {
                    let mut block = pax_header(&[("comment", b"x")]);
                    let mut first = Header::new_old();
                    first.as_mut_bytes().copy_from_slice(&block[..512]);
                    first.set_entry_type(EntryType::XGlobalHeader);
                    first.set_cksum();
                    block[..512].copy_from_slice(first.as_bytes());
                    prefixed(&block, Tar::new().file("content/site/1/x", b""))
                },
                Limits::default(),
                |e| matches!(e, ArchiveError::Header { offset: 0, .. }),
            ),
            (
                "a pax key twice",
                with_pax(&[("path", b"a"), ("path", b"b")], b"x", EntryType::Regular, b"")
                    .finish(),
                Limits::default(),
                |e| matches!(e, ArchiveError::Header { offset: 0, .. }),
            ),
            (
                "a pax sparse file",
                with_pax(&[("GNU.sparse.major", b"1")], b"content/site/1/h", EntryType::Regular, b"")
                    .finish(),
                Limits::default(),
                |e| matches!(e, ArchiveError::Refused { reason: Refusal::Kind(Forbidden::Sparse), .. }),
            ),
            (
                "a gnu sparse file",
                Tar::new()
                    .raw(b"content/site/1/h", EntryType::GNUSparse, b"", false)
                    .finish(),
                Limits::default(),
                |e| matches!(e, ArchiveError::Refused { reason: Refusal::Kind(Forbidden::Sparse), .. }),
            ),
            (
                "a symlink as an earlier parent",
                Tar::new()
                    .link(b"content/site/1/l", b"x", true)
                    .file("content/site/1/l/x", b"")
                    .finish(),
                Limits::default(),
                |e| matches!(e, ArchiveError::Refused { member, reason: Refusal::Parent } if member == "content/site/1/l/x"),
            ),
            (
                "a file as a later parent",
                Tar::new()
                    .file("content/site/1/f/x", b"")
                    .file("content/site/1/f", b"")
                    .finish(),
                Limits::default(),
                |e| matches!(e, ArchiveError::Refused { member, reason: Refusal::Parent } if member == "content/site/1/f/x"),
            ),
            (
                "a dump that is a symlink",
                Tar::new().link(b"content/db/1.sql", b"x", true).finish(),
                Limits::default(),
                |e| matches!(e, ArchiveError::Refused { reason: Refusal::Kind(Forbidden::Symlink), .. }),
            ),
            (
                "a listed directory without its slash",
                listed_dir.finish(),
                Limits::default(),
                |e| matches!(e, ArchiveError::KindDiffers { .. }),
            ),
            (
                "a file listed as a directory",
                listed_file.finish(),
                Limits::default(),
                |e| matches!(e, ArchiveError::KindDiffers { .. }),
            ),
            (
                "a listed directory with a size",
                sized_dir.finish(),
                Limits::default(),
                |e| matches!(e, ArchiveError::Size { listed: 1, .. }),
            ),
            (
                "a manifest listing more members than the limit",
                {
                    let mut tar = Tar::new().file("panel/users.json", b"{}");
                    tar.list("panel/domain.json", b"{}");
                    tar.finish()
                },
                Limits { members: 1, ..Limits::default() },
                |e| matches!(e, ArchiveError::Json { member, reason } if member == MANIFEST && reason.contains("more than 1")),
            ),
            (
                "a manifest text over its limit",
                {
                    let mut tar = Tar::new().file("panel/users.json", b"{}");
                    tar.listing_mut()[0]["name"] = serde_json::json!("a".repeat(4097));
                    tar.finish()
                },
                Limits::default(),
                |e| matches!(e, ArchiveError::Json { reason, .. } if reason.contains("member 1")),
            ),
            (
                "a typed budget too small for the members",
                Tar::new().file("content/site/1/a", b"").finish(),
                Limits { typed: 10, ..Limits::default() },
                |e| matches!(e, ArchiveError::Refused { reason: Refusal::Typed { limit: 10 }, .. }),
            ),
        ];
        for (rule, bytes, limits, expected) in cases {
            match read(bytes.as_slice(), bytes.len() as u64, &limits) {
                Ok(_) => panic!("{rule}: the archive was accepted"),
                Err(error) => assert!(expected(&error), "{rule}: {error}"),
            }
        }
    }

    #[test]
    fn each_rule_of_the_walk_accepts_its_archive() {
        let mut pax_size = Tar::new();
        let mut sized = header(b"content/db/1.sql", EntryType::Regular, 0).to_vec();
        sized.extend_from_slice(b"abc");
        sized.resize(1024, 0);
        pax_size.push(&pax_header(&[("size", b"3")]));
        pax_size.push(&sized);
        pax_size.list("content/db/1.sql", b"abc");
        let mut base_256 = Tar::new();
        let mut block = header(b"content/db/2.sql", EntryType::Regular, 0);
        block[124..136].copy_from_slice(&[0x80, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 3]);
        let mut checksummed = Header::new_old();
        checksummed.as_mut_bytes().copy_from_slice(&block);
        checksummed.set_cksum();
        base_256.push(checksummed.as_bytes());
        base_256.push(&{
            let mut data = b"abc".to_vec();
            data.resize(512, 0);
            data
        });
        base_256.list("content/db/2.sql", b"abc");
        let mut long_link = Tar::new();
        long_link.push(&long_header(EntryType::GNULongLink, &[b'a'; 300]));
        let mut long_link = long_link.link(b"content/site/1/l", b"", false);
        long_link.list("content/site/1/l", b"");
        let mut long_name = Tar::new();
        let name = format!("content/site/7/{}file", "d/".repeat(60));
        long_name.push(&pax_header(&[("path", name.as_bytes())]));
        let mut long_name = long_name.raw(b"short", EntryType::Regular, b"abc", false);
        long_name.list(&name, b"abc");
        let mut listed_dir = Tar::new().raw(b"content/site/1/", EntryType::Directory, b"", false);
        listed_dir.list("content/site/1/", b"");

        let cases: Vec<Case<Archive>> = vec![
            (
                "a pax size over the header size",
                pax_size.finish(),
                Limits::default(),
                |a| a.members()[0].size == 3,
            ),
            (
                "a base-256 size",
                base_256.finish(),
                Limits::default(),
                |a| a.members()[0].size == 3,
            ),
            (
                "a GNU long link",
                long_link.finish(),
                Limits::default(),
                |a| a.members()[0].link.as_deref() == Some("a".repeat(300).as_str()),
            ),
            ("a pax path", long_name.finish(), Limits::default(), |a| {
                a.members()[0].name.ends_with("d/file")
            }),
            (
                "an unlisted directory",
                Tar::new()
                    .raw(b"panel/", EntryType::Directory, b"", false)
                    .file("panel/users.json", b"{}")
                    .finish(),
                Limits::default(),
                |a| a.members().len() == 2 && a.metadata("panel").is_none(),
            ),
            (
                "a listed directory",
                listed_dir.finish(),
                Limits::default(),
                |a| a.members()[0].kind == Kind::Directory,
            ),
            (
                "the manifest outside the member limit",
                Tar::new().file("panel/users.json", b"{}").finish(),
                Limits {
                    members: 1,
                    ..Limits::default()
                },
                |a| a.members().len() == 1,
            ),
        ];
        for (rule, bytes, limits, expected) in cases {
            match read(bytes.as_slice(), bytes.len() as u64, &limits) {
                Ok(archive) => assert!(expected(&archive), "{rule}: {archive:?}"),
                Err(error) => panic!("{rule}: {error}"),
            }
        }
    }

    #[test]
    fn a_zone_line_over_its_limit_is_refused() {
        let limits = Limits {
            zone_line: 8,
            ..Limits::default()
        };
        let fine = Tar::new()
            .file("dns/bind/a.zone", b"12345678\n12345678")
            .finish();
        read(fine.as_slice(), fine.len() as u64, &limits).unwrap();
        let long = Tar::new()
            .file("dns/bind/a.zone", b"1234\n123456789")
            .finish();
        let error = read(long.as_slice(), long.len() as u64, &limits).unwrap_err();
        assert!(
            matches!(&error, ArchiveError::Refused { member, reason: Refusal::Line { limit: 8 } } if member == "dns/bind/a.zone"),
            "{error}"
        );
    }

    #[test]
    fn errors_show_names_without_control_characters() {
        let bytes = Tar::new()
            .raw(b"content/site/1/a\x1b[2J", EntryType::Regular, b"", false)
            .finish();
        let error = default_read(&bytes).unwrap_err();
        assert!(matches!(error, ArchiveError::Unlisted { .. }), "{error}");
        assert_eq!(
            error.to_string(),
            "content/site/1/a?[2J: the manifest does not list it"
        );
        let long = ArchiveError::Absent {
            member: "a".repeat(5000),
        };
        assert!(long.to_string().len() < 400, "{long}");
    }
}
