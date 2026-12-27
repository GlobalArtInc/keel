use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, DirBuilder, File};
use std::io::{self, ErrorKind};
use std::mem;
use std::os::unix::fs::DirBuilderExt as _;
use std::panic;
use std::path::{Path, PathBuf};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use keel_age::{Identity, Opener, Recipient, description_key, sealed_size};
use keel_sdk::chrono::{DateTime, Utc};
use keel_sdk::prelude::*;
use keel_sdk::serde_json;
use keel_sdk::system::{
    FoundCopies, FoundCopy, PanelCopies, Sought, StorageAccess, UnreadCopy, Unreadable,
};
use keel_storage::{After, Client, Fault, Invalid, Keys, Place, Step, Style};
use tokio::task::{JoinSet, spawn_blocking};
use zeroize::Zeroizing;

use super::brief;
use super::describe::FORMAT;
use super::fetch::fetched;
use super::read::Held;
use super::room::within;
use super::service::CopyKind;
use crate::backup::list::{ARCHIVE_SUFFIX, is_archive_name};
use crate::backup::schedule::archive::Details;
use crate::backup::schedule::{Draft, LEFTOVER};
use crate::backup::storage::files::names;
use crate::backup::storage::given::place;
use crate::backup::storage::reason::{Reason, unfit};
use crate::backup::storage::seal::unwrapped;

const ROOT: &str = "v1/";
const DESCRIBED: &str = "json";
const SEALED: &str = "age";
const TURNS: usize = 200;
const PAGES: usize = 100;
const SERVERS_MAX: usize = 200;
const COPIES_MAX: usize = 10_000;
const KEYS_MAX: usize = 16;
const DESCRIPTION_MAX: u64 = 64 << 10;
const DESCRIPTIONS_MAX: u64 = 64 << 20;
const KEY_MAX: u64 = 4 << 10;
const NAME_MAX: usize = 255;
const DIGEST_LEN: usize = 64;
const AT_ONCE: usize = 16;
const TRIES: usize = 3;
const PRIVATE_DIR_MODE: u32 = 0o700;
const ERROR_CA: &str = "backup.found.error.ca";
const ERROR_NOTHING: &str = "backup.found.error.nothing";
const ERROR_MISSING: &str = "backup.found.error.missing";
const ERROR_SERVERS: &str = "backup.found.error.too_many_servers";
const ERROR_COPIES: &str = "backup.found.error.too_many_copies";
const ERROR_KEYS: &str = "backup.found.error.too_many_keys";
const ERROR_EXISTS: &str = "backup.found.error.exists";
const ERROR_UNPLACED: &str = "backup.found.error.unplaced";
const ERROR_HALTED: &str = "backup.copy.error.halted";

#[derive(Debug, thiserror::Error)]
enum Refusal {
    #[error("the file of the authority holds no certificate in PEM")]
    Ca,
    #[error("there is no copy of a panel under {0}")]
    Nothing(String),
    #[error("there is no copy of a panel with the id {0}")]
    Missing(Id),
    #[error("the storage holds copies of more servers than are looked through")]
    Servers,
    #[error("the storage holds more copies of panels than are read at once")]
    Copies,
    #[error("the copies are under more keys than one password is tried on")]
    Keys,
    #[error("there is already a file at {0}, and it is not overwritten")]
    Exists(PathBuf),
    #[error("the archive could not be put into its place: {0}")]
    Unplaced(#[source] io::Error),
}

impl Refusal {
    fn error(self) -> KeelError {
        let error = match &self {
            Self::Ca => KeelError::validation(ERROR_CA),
            Self::Nothing(place) => {
                KeelError::not_found(ERROR_NOTHING).param("place", place.as_str())
            }
            Self::Missing(id) => KeelError::not_found(ERROR_MISSING).param("id", id.to_string()),
            Self::Servers => KeelError::limit_exceeded(ERROR_SERVERS).param("limit", SERVERS_MAX),
            Self::Copies => KeelError::limit_exceeded(ERROR_COPIES),
            Self::Keys => KeelError::limit_exceeded(ERROR_KEYS).param("limit", KEYS_MAX),
            Self::Exists(path) => {
                KeelError::conflict(ERROR_EXISTS).param("path", path.display().to_string())
            }
            Self::Unplaced(reason) => {
                KeelError::unavailable(ERROR_UNPLACED).param("reason", reason.to_string())
            }
        };
        error.source(self)
    }
}

pub(super) struct Now;

impl Clock for Now {
    fn now(&self) -> DateTime<Utc> {
        Utc::now()
    }
}

pub(super) struct Finder;

#[async_trait]
impl PanelCopies for Finder {
    async fn look(&self, access: StorageAccess, sought: Sought) -> Result<Box<dyn FoundCopies>> {
        let place = place(
            &access.endpoint,
            &access.bucket,
            &access.folder,
            access.region.as_deref(),
            Style::default(),
        )
        .map_err(unfit)?;
        let client = Keys::new(access.access_key.trim(), &access.secret_key)
            .and_then(|keys| Client::new(place.clone(), keys, access.ca.as_deref()))
            .map_err(|invalid| match invalid {
                Invalid::Ca => Refusal::Ca.error(),
                invalid => unfit(invalid),
            })?
            .reached()
            .await
            .map_err(|(step, fault)| told(step, &fault, &place))?;
        let shelf = Shelf { client, place };
        Ok(Box::new(shelf.seen(sought).await?))
    }
}

struct Shelf {
    client: Client,
    place: Place,
}

impl Shelf {
    async fn seen(self, sought: Sought) -> Result<Search> {
        let (instances, only) = match sought {
            Sought::All => (self.instances().await?, None),
            Sought::Server(instance) => (BTreeSet::from([instance]), None),
            Sought::Copy(id) => (self.instances().await?, Some(id)),
        };
        let Lying { copies, mut unread } = lying(&self.client, instances, only)
            .await
            .map_err(|fault| told(Step::List, &fault, &self.place))?;
        if copies.is_empty() && unread.is_empty() {
            return Err(match sought {
                Sought::All => Refusal::Nothing(address(&self.place, ROOT)),
                Sought::Server(instance) => {
                    Refusal::Nothing(address(&self.place, &folder(instance)))
                }
                Sought::Copy(id) => Refusal::Missing(id),
            }
            .error());
        }
        let descriptions: u64 = copies.iter().map(|copy| copy.described).sum();
        if copies.len() + unread.len() > COPIES_MAX || descriptions > DESCRIPTIONS_MAX {
            return Err(Refusal::Copies.error());
        }
        let client = &self.client;
        let read = each(copies, |copy| {
            let client = client.clone();
            async move {
                let text = small(&client, &copy.name(DESCRIBED), DESCRIPTION_MAX).await?;
                Ok(text
                    .and_then(|text| copy.enveloped(&text))
                    .map_err(|why| copy.unread(why)))
            }
        })
        .await
        .map_err(|fault| told(Step::Read, &fault, &self.place))?;
        let mut waiting = Vec::new();
        for described in read {
            match described {
                Ok(described) => waiting.push(described),
                Err(copy) => unread.push(copy),
            }
        }
        let wanted = waiting.iter().map(|copy| copy.key).collect();
        let keys = self.keys(wanted, 0).await?;
        Ok(Search {
            shelf: self,
            keys,
            waiting,
            found: Vec::new(),
            unread,
        })
    }

    async fn instances(&self) -> Result<BTreeSet<Id>> {
        instances(&self.client).await.map_err(|fault| match fault {
            Fault::TooMany => Refusal::Servers.error(),
            fault => told(Step::List, &fault, &self.place),
        })
    }

    async fn keys(&self, wanted: BTreeSet<Id>, held: usize) -> Result<BTreeMap<Id, Key>> {
        if held + wanted.len() > KEYS_MAX {
            return Err(Refusal::Keys.error());
        }
        let client = &self.client;
        let keys = each(wanted, |id| {
            let client = client.clone();
            async move {
                let mut files = Vec::new();
                for name in names(&id.to_string()).iter().rev() {
                    match small(&client, name, KEY_MAX).await? {
                        Ok(file) if !files.contains(&file) => files.push(file),
                        Ok(_) => {}
                        Err(why) => {
                            tracing::warn!(object = %name, why = %why, "a key file is not read");
                        }
                    }
                }
                Ok((
                    id,
                    if files.is_empty() {
                        Key::Lost
                    } else {
                        Key::Locked(files)
                    },
                ))
            }
        })
        .await
        .map_err(|fault| told(Step::Read, &fault, &self.place))?;
        Ok(keys.into_iter().collect())
    }
}

enum Key {
    Locked(Vec<Vec<u8>>),
    Open(Identity),
    Lost,
}

impl Key {
    async fn tried(&mut self, password: &Zeroizing<String>) -> Result<()> {
        let Self::Locked(files) = self else {
            return Ok(());
        };
        let mut is_wrong = false;
        for file in files.iter() {
            match unwrapped(file.clone(), password.clone()).await? {
                Ok(identity) => {
                    *self = Self::Open(identity);
                    return Ok(());
                }
                Err(keel_age::Error::NoMatch | keel_age::Error::EmptyPassphrase) => {
                    is_wrong = true;
                }
                Err(error) => tracing::warn!(error = %error, "a key file is damaged"),
            }
        }
        if !is_wrong {
            *self = Self::Lost;
        }
        Ok(())
    }
}

struct Search {
    shelf: Shelf,
    keys: BTreeMap<Id, Key>,
    waiting: Vec<Described>,
    found: Vec<Found>,
    unread: Vec<UnreadCopy>,
}

#[async_trait]
impl FoundCopies for Search {
    fn is_locked(&self) -> bool {
        !self.waiting.is_empty()
    }

    async fn unlock(&mut self, password: &Zeroizing<String>) -> Result<bool> {
        for key in self.keys.values_mut() {
            key.tried(password).await?;
        }
        let is_locked = self.keys.values().any(|key| matches!(key, Key::Locked(_)));
        let is_open = self.keys.values().any(|key| matches!(key, Key::Open(_)));
        if is_locked && !is_open {
            return Ok(false);
        }
        for described in mem::take(&mut self.waiting) {
            let read = match self.keys.get(&described.key) {
                Some(Key::Open(identity)) => described.read(identity),
                Some(Key::Locked(_)) => Err(Unreadable::Password),
                Some(Key::Lost) | None => Err(Unreadable::Key),
            };
            match read {
                Ok(found) => self.found.push(found),
                Err(why) => self.unread.push(described.lain.unread(why)),
            }
        }
        self.found
            .sort_by_key(|found| Reverse((found.copy.at, found.copy.id)));
        numbered(&mut self.found, &self.keys);
        let further = self
            .found
            .iter()
            .filter_map(|found| found.phrase)
            .filter(|id| !self.keys.contains_key(id))
            .collect();
        let mut further = self.shelf.keys(further, self.keys.len()).await?;
        for key in further.values_mut() {
            key.tried(password).await?;
        }
        self.keys.append(&mut further);
        Ok(true)
    }

    fn copies(&self) -> Vec<FoundCopy> {
        self.found.iter().map(|found| found.copy.clone()).collect()
    }

    fn unread(&self) -> Vec<UnreadCopy> {
        self.unread.clone()
    }

    fn passphrase(&self, id: Id) -> Option<Zeroizing<String>> {
        let found = self.found.iter().find(|found| found.copy.id == id)?;
        match self.keys.get(&found.phrase?)? {
            Key::Open(identity) => Some(identity.to_text()),
            Key::Locked(_) | Key::Lost => None,
        }
    }

    async fn fetch(
        &self,
        id: Id,
        into: &Path,
        stopped: &(dyn Fn() -> bool + Send + Sync),
    ) -> Result<()> {
        let found = self
            .found
            .iter()
            .find(|found| found.copy.id == id)
            .ok_or_else(|| Refusal::Missing(id).error())?;
        let Some(Key::Open(identity)) = self.keys.get(&found.key) else {
            return Err(Refusal::Missing(id).error());
        };
        let Shelf { client, place } = &self.shelf;
        let held = Held::found(found, identity.clone(), client.clone(), place.clone());
        let directory = match into.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => parent.to_owned(),
            _ => PathBuf::from("."),
        };
        let (made, taken) = (directory.clone(), into.to_owned());
        on_disk(move || {
            DirBuilder::new()
                .recursive(true)
                .mode(PRIVATE_DIR_MODE)
                .create(&made)
                .map_err(Refusal::Unplaced)?;
            match fs::symlink_metadata(&taken) {
                Ok(_) => Err(Refusal::Exists(taken)),
                Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
                Err(error) => Err(Refusal::Unplaced(error)),
            }
        })
        .await?;
        let hidden = directory.join(format!("{LEFTOVER}{}{ARCHIVE_SUFFIX}", Id::generate()));
        fetched(held, &hidden, stopped).await?;
        let draft = Draft(hidden);
        let written = draft.0.clone();
        on_disk(move || {
            File::open(&written)
                .and_then(|file| file.sync_all())
                .map_err(Refusal::Unplaced)
        })
        .await?;
        if stopped() {
            return Err(KeelError::unavailable(ERROR_HALTED));
        }
        let into = into.to_owned();
        on_disk(move || {
            fs::hard_link(&draft.0, &into).map_err(|error| match error.kind() {
                ErrorKind::AlreadyExists => Refusal::Exists(into.clone()),
                _ => Refusal::Unplaced(error),
            })?;
            drop(draft);
            File::open(&directory)
                .and_then(|directory| directory.sync_all())
                .map_err(Refusal::Unplaced)
        })
        .await
    }
}

async fn on_disk(work: impl FnOnce() -> Result<(), Refusal> + Send + 'static) -> Result<()> {
    spawn_blocking(work)
        .await
        .unwrap_or_else(|error| Err(Refusal::Unplaced(io::Error::other(error))))
        .map_err(Refusal::error)
}

fn numbered(found: &mut [Found], keys: &BTreeMap<Id, Key>) {
    let recipients: BTreeMap<Id, Recipient> = keys
        .iter()
        .filter_map(|(id, key)| match key {
            Key::Open(identity) => Some((*id, identity.recipient())),
            Key::Locked(_) | Key::Lost => None,
        })
        .collect();
    let mut seen = Vec::new();
    for found in found {
        let recipient = recipients.get(&found.key);
        let place = seen.iter().position(|earlier| *earlier == recipient);
        found.copy.key = 1 + place.unwrap_or_else(|| {
            seen.push(recipient);
            seen.len() - 1
        });
    }
}

pub(super) struct Found {
    pub copy: FoundCopy,
    pub object: String,
    pub bytes: u64,
    pub digest: String,
    key: Id,
    phrase: Option<Id>,
}

#[derive(Clone, Copy)]
struct Lain {
    instance: Id,
    id: Id,
    described: u64,
    bytes: u64,
}

impl Lain {
    fn name(&self, ending: &str) -> String {
        format!("{}{}.{ending}", folder(self.instance), self.id)
    }

    fn unread(&self, why: Unreadable) -> UnreadCopy {
        UnreadCopy {
            instance: self.instance,
            object: self.name(SEALED),
            why,
        }
    }

    fn enveloped(self, text: &[u8]) -> Result<Described, Unreadable> {
        let fields = |_| Unreadable::Fields;
        let Version { format } = serde_json::from_slice(text).map_err(fields)?;
        if format != FORMAT {
            return Err(Unreadable::Format);
        }
        let Envelope { body, mac } = serde_json::from_slice(text).map_err(fields)?;
        let named: Named = serde_json::from_str(&body).map_err(fields)?;
        let (Some(mac), Some(key)) = (mac, named.key_id) else {
            return Err(Unreadable::Open);
        };
        Ok(Described {
            lain: self,
            key,
            mac: unhexed(&mac).ok_or(Unreadable::Fields)?,
            body,
        })
    }
}

struct Described {
    lain: Lain,
    key: Id,
    mac: Vec<u8>,
    body: String,
}

impl Described {
    fn read(&self, identity: &Identity) -> Result<Found, Unreadable> {
        description_key(identity)
            .verify(self.body.as_bytes(), &self.mac)
            .map_err(|_| Unreadable::Signature)?;
        let body: Body = serde_json::from_str(&self.body).map_err(|_| Unreadable::Fields)?;
        let is_here = body.id == self.lain.id
            && body.instance == self.lain.instance
            && body.kind == CopyKind::Panel.as_str()
            && body.key_id == self.key;
        if !is_here {
            return Err(Unreadable::Place);
        }
        if body.bytes != self.lain.bytes {
            return Err(Unreadable::Length);
        }
        let contents = unsealed(identity, &body.sealed).ok_or(Unreadable::Fields)?;
        let Contents {
            server,
            label,
            digest,
            size,
            details,
        } = contents;
        if !is_plain_name(&label) || !is_digest(&digest) {
            return Err(Unreadable::Fields);
        }
        if sealed_size(size) != body.bytes {
            return Err(Unreadable::Length);
        }
        let phrase = match details.key_id.filter(|_| details.secret_key) {
            Some(id) => Some(id.parse::<Id>().map_err(|_| Unreadable::Fields)?),
            None => None,
        };
        Ok(Found {
            object: self.lain.name(SEALED),
            bytes: body.bytes,
            digest,
            key: self.key,
            phrase,
            copy: FoundCopy {
                id: body.id,
                instance: body.instance,
                server: shown(&server),
                at: body.at,
                taken_at: details.taken_at,
                keel: shown(&details.keel),
                products: details
                    .products
                    .iter()
                    .map(|product| shown(&format!("{} {}", product.id, product.version)))
                    .collect(),
                file: label,
                size,
                customer_data: details.customer_data,
                secret_key: details.secret_key,
                key: 0,
            },
        })
    }
}

#[derive(Deserialize)]
#[serde(crate = "keel_sdk::serde")]
struct Version {
    format: u32,
}

#[derive(Deserialize)]
#[serde(crate = "keel_sdk::serde")]
struct Envelope {
    body: String,
    mac: Option<String>,
}

#[derive(Deserialize)]
#[serde(crate = "keel_sdk::serde", rename_all = "camelCase")]
struct Named {
    key_id: Option<Id>,
}

#[derive(Deserialize)]
#[serde(crate = "keel_sdk::serde", rename_all = "camelCase")]
struct Body {
    id: Id,
    kind: String,
    at: DateTime<Utc>,
    bytes: u64,
    key_id: Id,
    instance: Id,
    sealed: String,
}

#[derive(Deserialize)]
#[serde(crate = "keel_sdk::serde")]
struct Contents {
    server: String,
    label: String,
    digest: String,
    size: u64,
    details: Details,
}

struct Lying {
    copies: Vec<Lain>,
    unread: Vec<UnreadCopy>,
}

async fn lying(client: &Client, instances: BTreeSet<Id>, only: Option<Id>) -> Result<Lying, Fault> {
    let mut lying = Lying {
        copies: Vec::new(),
        unread: Vec::new(),
    };
    for instance in instances {
        let folder = folder(instance);
        let within = match only {
            Some(id) => format!("{folder}{id}."),
            None => folder.clone(),
        };
        let mut pairs = BTreeMap::<Id, (Option<u64>, Option<u64>)>::new();
        for object in client.list_all(&within, PAGES).await?.objects {
            let named = object
                .key
                .strip_prefix(&folder)
                .and_then(|name| name.split_once('.'))
                .and_then(|(id, ending)| Some((id.parse::<Id>().ok()?, ending)));
            match named {
                Some((id, DESCRIBED)) => pairs.entry(id).or_default().0 = Some(object.size),
                Some((id, SEALED)) => pairs.entry(id).or_default().1 = Some(object.size),
                _ => lying.unread.push(UnreadCopy {
                    instance,
                    object: shown(&object.key),
                    why: Unreadable::Name,
                }),
            }
        }
        for (id, (described, bytes)) in pairs {
            let lain = Lain {
                instance,
                id,
                described: described.unwrap_or_default(),
                bytes: bytes.unwrap_or_default(),
            };
            let why = match (described, bytes) {
                (None, _) => Unreadable::NotDescribed,
                (_, None) => Unreadable::Gone,
                (Some(described), _) if described > DESCRIPTION_MAX => Unreadable::Long,
                _ => {
                    lying.copies.push(lain);
                    continue;
                }
            };
            lying.unread.push(lain.unread(why));
        }
        if lying.copies.len() + lying.unread.len() > COPIES_MAX {
            return Err(Fault::TooMany);
        }
    }
    Ok(lying)
}

async fn instances(client: &Client) -> Result<BTreeSet<Id>, Fault> {
    let mut found = BTreeSet::new();
    let mut passed = String::new();
    let mut after = None;
    for _ in 0..TURNS {
        let page = client.list(ROOT, after.as_ref()).await?;
        found.extend(page.objects.iter().filter_map(|object| {
            let (name, _) = object.key.strip_prefix(ROOT)?.split_once('/')?;
            name.parse::<Id>().ok()
        }));
        if found.len() > SERVERS_MAX {
            return Err(Fault::TooMany);
        }
        let Some(next) = page.next else {
            return Ok(found);
        };
        let Some(last) = page.objects.last() else {
            after = Some(next);
            continue;
        };
        let past = match last
            .key
            .strip_prefix(ROOT)
            .and_then(|name| name.split_once('/'))
        {
            Some((name, _)) => format!("{ROOT}{name}0"),
            None => last.key.clone(),
        };
        if past <= passed {
            return Err(Fault::NotStorage);
        }
        after = Some(After::key(&past));
        passed = past;
    }
    Err(Fault::TooMany)
}

async fn each<T, R, F>(
    items: impl IntoIterator<Item = T>,
    work: impl Fn(T) -> F,
) -> Result<Vec<R>, Fault>
where
    R: Send + 'static,
    F: Future<Output = Result<R, Fault>> + Send + 'static,
{
    let mut items = items.into_iter();
    let mut running = JoinSet::new();
    let mut done = Vec::new();
    loop {
        while running.len() < AT_ONCE
            && let Some(item) = items.next()
        {
            running.spawn(work(item));
        }
        match running.join_next().await {
            None => return Ok(done),
            Some(Ok(ended)) => done.push(ended?),
            Some(Err(error)) if error.is_panic() => panic::resume_unwind(error.into_panic()),
            Some(Err(_)) => return Err(Fault::Unreachable),
        }
    }
}

async fn small(
    client: &Client,
    name: &str,
    most: u64,
) -> Result<Result<Vec<u8>, Unreadable>, Fault> {
    let mut tries = 1;
    loop {
        let fault = match brief(whole(client, name, most)).await {
            Ok(text) => return Ok(text.ok_or(Unreadable::Long)),
            Err(Fault::Missing) => return Ok(Err(Unreadable::Gone)),
            Err(Fault::Class) => return Ok(Err(Unreadable::Archived)),
            Err(fault) => fault,
        };
        if tries == TRIES || !fault.is_passing() {
            return Err(fault);
        }
        tries += 1;
    }
}

async fn whole(client: &Client, name: &str, most: u64) -> Result<Option<Vec<u8>>, Fault> {
    let mut object = client.get(name).await?;
    if object.size() > most {
        return Ok(None);
    }
    let mut text = Vec::new();
    while let Some(chunk) = object.chunk().await? {
        text.extend_from_slice(&chunk);
    }
    Ok(Some(text))
}

fn unsealed(identity: &Identity, sealed: &str) -> Option<Contents> {
    let sealed = STANDARD.decode(sealed).ok()?;
    let mut text = Vec::new();
    let mut opener = Opener::with(identity);
    opener.update(&sealed, &mut text).ok()?;
    opener.finish(&mut text).ok()?;
    serde_json::from_slice(&text).ok()
}

fn folder(instance: Id) -> String {
    within(instance, Some(CopyKind::Panel))
}

fn address(place: &Place, within: &str) -> String {
    let parts: Vec<&str> = [place.bucket(), place.prefix(), within]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect();
    parts.join("/")
}

fn is_plain_name(name: &str) -> bool {
    is_archive_name(name) && name.len() <= NAME_MAX && !name.contains(is_unseen)
}

fn is_digest(text: &str) -> bool {
    text.len() == DIGEST_LEN
        && text
            .bytes()
            .all(|digit| matches!(digit, b'0'..=b'9' | b'a'..=b'f'))
}

fn shown(text: &str) -> String {
    text.replace(is_unseen, " ")
}

fn is_unseen(sign: char) -> bool {
    sign.is_control()
        || matches!(
            sign,
            '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'
        )
}

fn unhexed(text: &str) -> Option<Vec<u8>> {
    text.as_bytes()
        .chunks(2)
        .map(|pair| match pair {
            [high, low] => Some((digit(*high)? << 4) | digit(*low)?),
            _ => None,
        })
        .collect()
}

fn digit(byte: u8) -> Option<u8> {
    char::from(byte)
        .to_digit(16)
        .and_then(|digit| u8::try_from(digit).ok())
}

fn told(step: Step, fault: &Fault, place: &Place) -> KeelError {
    match fault {
        Fault::TooMany => Refusal::Copies.error(),
        fault => Reason::of(step, fault, place, Utc::now()).error(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_refusal_has_its_words_with_the_reason_in_both_dictionaries() {
        let refusals = [
            Refusal::Ca,
            Refusal::Nothing("copies/server1/v1/".to_owned()),
            Refusal::Missing(Id::generate()),
            Refusal::Servers,
            Refusal::Copies,
            Refusal::Keys,
            Refusal::Exists(PathBuf::from("/tmp/a.tar.zst")),
            Refusal::Unplaced(io::Error::other("no such device")),
        ]
        .map(Refusal::error);
        for text in [
            include_str!("../../../../i18n/backup/en.json"),
            include_str!("../../../../i18n/backup/ru.json"),
        ] {
            let words: Value = serde_json::from_str(text).expect("a dictionary");
            for error in &refusals {
                let key = error.key();
                let said = words
                    .pointer(&format!("/{}", key.replace('.', "/")))
                    .and_then(Value::as_str)
                    .unwrap_or_else(|| panic!("{key} has no words"));
                assert_eq!(said.matches('{').count(), error.params().len(), "{said}");
                for name in error.params().keys() {
                    assert!(said.contains(&format!("{{{name}}}")), "{key}: {said}");
                }
            }
        }
    }

    #[test]
    fn a_name_is_shown_without_signs_nobody_sees() {
        assert_eq!(shown("a\u{1b}[2J\nb"), "a [2J b");
        for sign in "\u{200e}\u{200f}\u{202a}\u{202e}\u{2066}\u{2069}".chars() {
            assert_eq!(shown(&format!("a{sign}b")), "a b");
            assert!(!is_plain_name(&format!("a{sign}b.tar.zst")));
        }
        assert_eq!(shown("münchen.example.com"), "münchen.example.com");
        assert!(is_plain_name("a-b.tar.zst"));
    }
}
