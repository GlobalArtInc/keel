use zeroize::Zeroizing;

use crate::crypto::{FileKey, TAG_LEN};
use crate::stanza::{self, Secret};
use crate::stream::{SALT_LEN, SEALED_CHUNK, Stream};
use crate::{Error, Identity, header};

pub struct Opener {
    state: State,
}

enum State {
    Header {
        secret: Secret,
        header: header::Reader,
    },
    Salt {
        file_key: FileKey,
        salt: [u8; SALT_LEN],
        len: usize,
    },
    Payload(Box<Payload>),
    Failed(Error),
}

struct Payload {
    stream: Stream,
    chunk: Vec<u8>,
    work: Zeroizing<Vec<u8>>,
}

impl Opener {
    pub fn with(identity: &Identity) -> Self {
        Self::start(Secret::Identity(identity.clone()))
    }

    pub fn update(&mut self, sealed: &[u8], text: &mut Vec<u8>) -> Result<(), Error> {
        let result = self.take(sealed, text);
        self.remember(result)
    }

    pub fn finish(mut self, text: &mut Vec<u8>) -> Result<(), Error> {
        self.end(text)
    }

    pub(crate) fn end(&mut self, text: &mut Vec<u8>) -> Result<(), Error> {
        let result = match &mut self.state {
            State::Header { .. } | State::Salt { .. } => Err(Error::Truncated),
            State::Payload(payload) => payload.end(text),
            State::Failed(error) => Err(*error),
        };
        self.remember(result)
    }

    fn start(secret: Secret) -> Self {
        Self {
            state: State::Header {
                secret,
                header: header::Reader::default(),
            },
        }
    }

    fn remember(&mut self, result: Result<(), Error>) -> Result<(), Error> {
        if let Err(error) = result {
            self.state = State::Failed(error);
        }
        result
    }

    fn take(&mut self, mut sealed: &[u8], text: &mut Vec<u8>) -> Result<(), Error> {
        loop {
            self.state = match &mut self.state {
                State::Header { secret, header } => {
                    let Some(header) = header.take(&mut sealed)? else {
                        return Ok(());
                    };
                    let file_key = stanza::file_key(secret, &header.stanzas)?;
                    header.verify(&file_key)?;
                    State::Salt {
                        file_key,
                        salt: [0; SALT_LEN],
                        len: 0,
                    }
                }
                State::Salt {
                    file_key,
                    salt,
                    len,
                } => {
                    let taken = sealed.len().min(SALT_LEN - *len);
                    salt[*len..*len + taken].copy_from_slice(&sealed[..taken]);
                    *len += taken;
                    sealed = &sealed[taken..];
                    if *len < SALT_LEN {
                        return Ok(());
                    }
                    State::Payload(Box::new(Payload::new(Stream::new(file_key, salt))))
                }
                State::Payload(payload) => return payload.take(sealed, text),
                State::Failed(error) => return Err(*error),
            };
        }
    }
}

impl Payload {
    fn new(stream: Stream) -> Self {
        Self {
            stream,
            chunk: Vec::with_capacity(SEALED_CHUNK),
            work: Zeroizing::new(Vec::with_capacity(SEALED_CHUNK)),
        }
    }

    fn take(&mut self, mut sealed: &[u8], text: &mut Vec<u8>) -> Result<(), Error> {
        while !sealed.is_empty() {
            if self.chunk.len() == SEALED_CHUNK {
                if !self.open(false, text) {
                    let ended = self.open(true, text);
                    return Err(if ended { Error::Trailing } else { Error::Chunk });
                }
                self.stream.advance()?;
                self.chunk.clear();
            }
            let room = SEALED_CHUNK - self.chunk.len();
            let (taken, rest) = sealed.split_at(room.min(sealed.len()));
            self.chunk.extend_from_slice(taken);
            sealed = rest;
        }
        Ok(())
    }

    fn end(&mut self, text: &mut Vec<u8>) -> Result<(), Error> {
        if self.chunk.len() < TAG_LEN {
            return Err(Error::Truncated);
        }
        if self.chunk.len() == TAG_LEN && !self.stream.is_at_start() {
            return Err(Error::Chunk);
        }
        if self.open(true, text) {
            return Ok(());
        }
        if self.chunk.len() == SEALED_CHUNK && self.open(false, text) {
            return Err(Error::Truncated);
        }
        Err(Error::Chunk)
    }

    fn open(&mut self, last: bool, text: &mut Vec<u8>) -> bool {
        self.work.clear();
        self.work.extend_from_slice(&self.chunk);
        let Some(opened) = self.stream.open(last, &mut self.work) else {
            return false;
        };
        text.extend_from_slice(opened);
        true
    }
}

pub fn open_with_passphrase(sealed: &[u8], passphrase: &str) -> Result<Zeroizing<Vec<u8>>, Error> {
    if passphrase.is_empty() {
        return Err(Error::EmptyPassphrase);
    }
    let mut opener = Opener::start(Secret::Passphrase(Zeroizing::new(passphrase.to_owned())));
    let mut text = Zeroizing::new(Vec::with_capacity(sealed.len()));
    opener.update(sealed, &mut text)?;
    opener.finish(&mut text)?;
    Ok(text)
}
