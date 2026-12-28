use std::collections::{BTreeMap, BTreeSet};
use std::mem;
use std::time::Duration;

use keel_age::{Identity, Opener};
use keel_sdk::bytes::Bytes;
use keel_sdk::prelude::*;
use keel_sdk::sea_orm::sea_query::PgFunc;
use keel_sdk::sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QuerySelect};
use keel_sdk::system::SecretCipher;
use keel_storage::{Client, Edition, Fault, Object, PAUSES, Place, Step};
use ring::digest::{Context as Hash, SHA256};
use tokio::time::{Instant, sleep};

use super::STORED;
use super::archive::hex;
use super::entity::{Column, Entity};
use super::found::{Found, Now};
use super::service::{ERROR_ROW, Parts};
use crate::backup::storage::given::Reached;
use crate::backup::storage::reason::Reason;
use crate::backup::storage::{entity as storage, key, missing, seal, unsealed};

const ERROR_NOT_STORED: &str = "backup.copy.error.not_stored";
const ERROR_NO_KEY: &str = "backup.copy.error.no_key";
const ERROR_GONE: &str = "backup.copy.error.gone";
const ERROR_DAMAGED: &str = "backup.copy.error.damaged";

pub(super) struct Held {
    pub copy: String,
    pub size: u64,
    pub digest: String,
    object: String,
    bytes: u64,
    identity: Option<Identity>,
    client: Client,
    place: Place,
    clock: Arc<dyn Clock>,
}

impl Held {
    pub(super) async fn of(db: &Db, parts: &Parts, id: Id) -> Result<Self> {
        let row = Entity::find_by_id(id.to_string())
            .one(db)
            .await?
            .ok_or_else(missing)?;
        if row.state != STORED {
            return Err(KeelError::conflict(ERROR_NOT_STORED).param("state", row.state));
        }
        let storage = storage::Entity::find_by_id(row.storage_id.as_str())
            .one(db)
            .await?
            .ok_or_else(missing)?;
        let cipher = parts.cipher.as_ref();
        let identity = match &row.key_id {
            Some(key_id) => Some(identity_of(db, cipher, key_id).await?),
            None => None,
        };
        let Reached { place, client, .. } = Reached::kept(&storage, cipher)?;
        Ok(Self {
            copy: row.id,
            size: row.size.unsigned_abs(),
            digest: row.digest,
            object: row.object,
            bytes: row.bytes.unsigned_abs(),
            identity,
            client,
            place,
            clock: parts.clock.clone(),
        })
    }

    pub(super) fn found(found: &Found, identity: Identity, client: Client, place: Place) -> Self {
        Self {
            copy: found.copy.id.to_string(),
            size: found.copy.size,
            digest: found.digest.clone(),
            object: found.object.clone(),
            bytes: found.bytes,
            identity: Some(identity),
            client,
            place,
            clock: Arc::new(Now),
        }
    }

    pub(super) async fn begun(&self) -> Result<Source, Fault> {
        self.source(self.client.get(&self.object).await?)
    }

    pub(super) async fn begun_at_once(&self) -> Result<Source, Fault> {
        self.source(self.client.get_once(&self.object).await?)
    }

    fn source(&self, object: Object) -> Result<Source, Fault> {
        let (client, name) = (self.client.clone(), self.object.clone());
        Source::of(client, name, object, self.bytes, PAUSES)
    }

    pub(super) fn reading(self, begun: Result<Source, Fault>) -> Result<Reading> {
        match begun {
            Ok(source) => Ok(Reading {
                source,
                opener: self.identity.as_ref().map(Opener::with),
                hash: Hash::new(&SHA256),
                read: 0,
                held: self,
            }),
            Err(fault) => Err(self.refused(&fault)),
        }
    }

    fn refused(&self, fault: &Fault) -> KeelError {
        match fault {
            Fault::Missing => KeelError::not_found(ERROR_GONE),
            Fault::Replaced => self.damaged("the object is another one"),
            fault => Reason::of(Step::Read, fault, &self.place, self.clock.now()).error(),
        }
    }

    fn damaged(&self, why: &str) -> KeelError {
        tracing::warn!(copy = %self.copy, why, "a copy did not come back as it was sent");
        KeelError::conflict(ERROR_DAMAGED)
    }
}

pub(super) async fn locked(db: &Db, cipher: &dyn SecretCipher, ids: &[Id]) -> Result<BTreeSet<Id>> {
    if ids.is_empty() {
        return Ok(BTreeSet::new());
    }
    let ids: Vec<String> = ids.iter().map(ToString::to_string).collect();
    let copies: Vec<(String, String, Option<String>)> = Entity::find()
        .select_only()
        .column(Column::Id)
        .column(Column::StorageId)
        .column(Column::KeyId)
        .filter(Column::Id.into_expr().eq(PgFunc::any(ids)))
        .into_tuple()
        .all(db)
        .await?;
    let readable: BTreeSet<String> = storage::Entity::find()
        .all(db)
        .await?
        .into_iter()
        .filter(|storage| unsealed(cipher, &storage.secret_sealed).is_ok())
        .map(|storage| storage.id)
        .collect();
    let mut opens: BTreeMap<String, bool> = BTreeMap::new();
    let mut locked = BTreeSet::new();
    for (id, storage, key) in copies {
        let is_open = match key {
            None => true,
            Some(key) => match opens.get(&key) {
                Some(is_open) => *is_open,
                None => {
                    let is_open = match identity_of(db, cipher, &key).await {
                        Ok(_) => true,
                        Err(error) if error.key() == ERROR_NO_KEY => false,
                        Err(error) => return Err(error),
                    };
                    opens.insert(key, is_open);
                    is_open
                }
            },
        };
        if !is_open || !readable.contains(&storage) {
            locked.insert(
                id.parse()
                    .map_err(|_| KeelError::internal(ERROR_ROW).param("id", id.as_str()))?,
            );
        }
    }
    Ok(locked)
}

async fn identity_of(db: &Db, cipher: &dyn SecretCipher, key_id: &str) -> Result<Identity> {
    let key = key::found(db, key_id)
        .await?
        .ok_or_else(|| KeelError::unavailable(ERROR_NO_KEY))?;
    seal::opened(cipher, &key.identity_sealed)
        .map_err(|error| KeelError::unavailable(ERROR_NO_KEY).source(error))
}

pub(super) struct Reading {
    pub held: Held,
    source: Source,
    opener: Option<Opener>,
    hash: Hash,
    read: u64,
}

impl Reading {
    pub(super) async fn next(&mut self, text: &mut Vec<u8>) -> Result<bool> {
        let before = text.len();
        let sealed = match self.source.next().await {
            Ok(sealed) => sealed,
            Err(fault) => return Err(self.held.refused(&fault)),
        };
        let is_over = sealed.is_none();
        let opened = match (sealed, &mut self.opener) {
            (Some(sealed), Some(opener)) => opener.update(&sealed, text),
            (Some(open), None) => {
                text.extend_from_slice(&open);
                Ok(())
            }
            (None, opener) => opener.take().map_or(Ok(()), |opener| opener.finish(text)),
        };
        if let Err(error) = opened {
            return Err(self.held.damaged(&error.to_string()));
        }
        let read = &text[before..];
        self.read += read.len() as u64;
        self.hash.update(read);
        if self.read > self.held.size {
            return Err(self.held.damaged("it is longer than the archive"));
        }
        if !is_over {
            return Ok(true);
        }
        if self.read != self.held.size {
            return Err(self.held.damaged("it is shorter than the archive"));
        }
        if hex(self.hash.clone().finish().as_ref()) != self.held.digest {
            return Err(self.held.damaged("it has another SHA-256"));
        }
        Ok(false)
    }
}

pub(super) struct Source {
    client: Client,
    name: String,
    bytes: u64,
    taken: u64,
    object: Option<Object>,
    mark: Option<Edition>,
    patience: Duration,
    pauses: &'static [Duration],
    has_moved: bool,
    stalled: usize,
}

impl Source {
    fn of(
        client: Client,
        name: String,
        object: Object,
        bytes: u64,
        pauses: &'static [Duration],
    ) -> Result<Self, Fault> {
        if object.size() != bytes {
            return Err(Fault::Replaced);
        }
        Ok(Self {
            client,
            name,
            bytes,
            taken: 0,
            mark: object.mark().cloned(),
            patience: object.patience(),
            object: Some(object),
            pauses,
            has_moved: false,
            stalled: 0,
        })
    }

    async fn next(&mut self) -> Result<Option<Bytes>, Fault> {
        while self.taken < self.bytes {
            let asked = Instant::now();
            let taken = self.taken_up().await;
            self.patience = self.patience.saturating_sub(asked.elapsed());
            let fault = match taken {
                Ok(chunk) => return Ok(Some(chunk)),
                Err(fault) => fault,
            };
            if !fault.is_passing() {
                return Err(fault);
            }
            self.stalled = if mem::take(&mut self.has_moved) {
                0
            } else {
                self.stalled + 1
            };
            let Some(pause) = self.pauses.get(self.stalled) else {
                return Err(fault);
            };
            self.patience = self.patience.checked_sub(*pause).ok_or(Fault::Slow)?;
            tracing::warn!(
                object = %self.name,
                taken = self.taken,
                error = %fault,
                "the reading of a copy broke off and goes on from there"
            );
            sleep(*pause).await;
        }
        Ok(None)
    }

    async fn taken_up(&mut self) -> Result<Bytes, Fault> {
        let mut object = match self.object.take() {
            Some(object) => object,
            None => {
                let mark = self.mark.as_ref().ok_or(Fault::NoRange)?;
                self.client
                    .get_from(&self.name, self.taken, mark, self.patience)
                    .await?
            }
        };
        let chunk = object.chunk().await?.ok_or(Fault::NotStorage)?;
        self.taken += chunk.len() as u64;
        self.has_moved |= !chunk.is_empty();
        self.object = Some(object);
        Ok(chunk)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Mutex, PoisonError};

    use keel_storage::{Keys, Style};
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    use tokio::net::{TcpListener, TcpStream};

    use super::*;

    const TEXT: &[u8] = b"the archive of a shop";
    const TAG: &str = "ETag: \"one\"\r\n";
    const PAUSE: Duration = Duration::from_millis(1);
    const SHORT: &[Duration] = &[PAUSE; 5];
    const LONG: Duration = Duration::from_secs(60);

    type Asked = Arc<Mutex<Vec<String>>>;

    async fn asked_for(socket: &mut TcpStream) -> String {
        let mut head = Vec::new();
        while !head.ends_with(b"\r\n\r\n") {
            head.push(socket.read_u8().await.expect("a request"));
        }
        String::from_utf8(head)
            .expect("a text")
            .lines()
            .find_map(|line| line.strip_prefix("range: "))
            .unwrap_or_default()
            .to_owned()
    }

    async fn told(
        tag: &'static str,
        lengths: &'static [usize],
        patience: Duration,
    ) -> (Vec<u8>, Fault, Vec<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("a port");
        let address = listener.local_addr().expect("an address");
        let asked = Asked::default();
        let log = asked.clone();
        tokio::spawn(async move {
            for length in lengths {
                let (mut socket, _) = listener.accept().await.expect("a caller");
                let range = asked_for(&mut socket).await;
                let from: usize = range
                    .trim_start_matches("bytes=")
                    .trim_end_matches('-')
                    .parse()
                    .unwrap_or_default();
                let size = TEXT.len();
                let status = if range.is_empty() { 200 } else { 206 };
                let head = format!(
                    "HTTP/1.1 {status} Answer\r\nConnection: close\r\n{tag}Content-Length: {}\r\nContent-Range: bytes {from}-{}/{size}\r\n\r\n",
                    size - from,
                    size - 1,
                );
                log.lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push(range);
                let answer = [head.as_bytes(), &TEXT[from..from + length]].concat();
                socket.write_all(&answer).await.expect("answers");
            }
        });
        let endpoint = format!("http://{address}");
        let place = Place::new(&endpoint, "copies", "", None, Style::Path).expect("a place");
        let keys = Keys::new("ACCESS1", "hunter2-hunter2").expect("keys");
        let client = Client::new(place, keys, None).expect("a client");
        let (name, size) = ("a".to_owned(), TEXT.len() as u64);
        let object = client.get(&name).await.expect("an object");
        let mut source = Source::of(client, name, object, size, SHORT).expect("begins");
        source.patience = patience;
        let mut read = Vec::new();
        let fault = loop {
            match source.next().await {
                Ok(chunk) => read.extend_from_slice(&chunk.expect("never ends")),
                Err(fault) => break fault,
            }
        };
        let asked = asked.lock().unwrap_or_else(PoisonError::into_inner).clone();
        (read, fault, asked)
    }

    #[tokio::test]
    async fn the_fifth_break_in_a_row_without_a_byte_is_the_last() {
        let lengths = &[4, 0, 0, 0, 0, 3, 0, 0, 0, 0, 0];
        let (read, fault, asked) = told(TAG, lengths, LONG).await;
        assert_eq!((&read[..], fault), (&TEXT[..7], Fault::Unreachable));
        let ranges = [&[""][..], &["bytes=4-"; 5], &["bytes=7-"; 5]].concat();
        assert_eq!(asked, ranges);
    }

    #[tokio::test]
    async fn an_object_without_a_tag_is_not_gone_on_with() {
        let (read, fault, asked) = told("", &[4], LONG).await;
        assert_eq!((&read[..], fault), (&TEXT[..4], Fault::NoRange));
        assert_eq!(asked, [""]);
    }

    #[tokio::test]
    async fn a_byte_for_every_connection_ends_with_the_time_for_the_whole_copy() {
        let (read, fault, asked) = told(TAG, &[1; 20], PAUSE * 10).await;
        assert_eq!(fault, Fault::Slow);
        assert!(read.len() <= 11 && TEXT.starts_with(&read), "{asked:?}");
    }
}
