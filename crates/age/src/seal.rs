use zeroize::Zeroizing;

use crate::crypto::{FileKey, TAG_LEN, random, wrap};
use crate::stanza::{self, Wrapping};
use crate::stream::{SALT_LEN, Stream};
use crate::{CHUNK_SIZE, Error, Recipient, header};

const X25519_HEAD: u64 = 184;

pub struct Sealer {
    stream: Stream,
    chunk: Zeroizing<Vec<u8>>,
}

impl Sealer {
    pub fn to(recipient: &Recipient) -> Result<(Vec<u8>, Self), Error> {
        Self::start(&stanza::to_recipient(recipient)?)
    }

    pub fn update(&mut self, mut text: &[u8], sealed: &mut Vec<u8>) -> Result<(), Error> {
        while !text.is_empty() {
            if self.chunk.len() == CHUNK_SIZE {
                self.seal(false, sealed)?;
            }
            let room = CHUNK_SIZE - self.chunk.len();
            let (taken, rest) = text.split_at(room.min(text.len()));
            self.chunk.extend_from_slice(taken);
            text = rest;
        }
        Ok(())
    }

    pub fn finish(mut self, sealed: &mut Vec<u8>) -> Result<(), Error> {
        self.seal(true, sealed)
    }

    fn start(wrapping: &Wrapping) -> Result<(Vec<u8>, Self), Error> {
        let file_key: FileKey = random()?;
        let salt = random::<SALT_LEN>()?;
        let wrapped = wrap(&wrapping.key, &file_key);
        let mut head = header::write(&wrapping.arguments, &wrapped, &file_key);
        head.extend_from_slice(&salt[..]);
        let sealer = Self {
            stream: Stream::new(&file_key, &salt),
            chunk: Zeroizing::new(Vec::with_capacity(CHUNK_SIZE)),
        };
        Ok((head, sealer))
    }

    fn seal(&mut self, last: bool, sealed: &mut Vec<u8>) -> Result<(), Error> {
        let tag = self.stream.seal(last, &mut self.chunk)?;
        sealed.extend_from_slice(&self.chunk);
        sealed.extend_from_slice(tag.as_ref());
        self.chunk.clear();
        Ok(())
    }
}

pub fn sealed_size(text: u64) -> u64 {
    let chunks = text.div_ceil(CHUNK_SIZE as u64).max(1);
    X25519_HEAD
        .saturating_add(text)
        .saturating_add(chunks * TAG_LEN as u64)
}

pub fn seal_with_passphrase(bytes: &[u8], passphrase: &str) -> Result<Vec<u8>, Error> {
    let (mut sealed, mut sealer) = Sealer::start(&stanza::to_passphrase(passphrase)?)?;
    sealer.update(bytes, &mut sealed)?;
    sealer.finish(&mut sealed)?;
    Ok(sealed)
}
