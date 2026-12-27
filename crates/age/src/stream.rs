use ring::aead::{Aad, LessSafeKey, NONCE_LEN, Nonce, Tag};

use crate::crypto::{FileKey, TAG_LEN, cipher, derive};
use crate::{CHUNK_SIZE, Error};

pub(crate) const SEALED_CHUNK: usize = CHUNK_SIZE + TAG_LEN;
pub(crate) const SALT_LEN: usize = 16;

// https://c2sp.org/age#payload
pub(crate) struct Stream {
    key: LessSafeKey,
    chunk: u64,
}

impl Stream {
    pub(crate) fn new(file_key: &FileKey, salt: &[u8; SALT_LEN]) -> Self {
        Self {
            key: cipher(&derive(&file_key[..], salt, b"payload")),
            chunk: 0,
        }
    }

    pub(crate) fn is_at_start(&self) -> bool {
        self.chunk == 0
    }

    pub(crate) fn seal(&mut self, last: bool, chunk: &mut [u8]) -> Result<Tag, Error> {
        let nonce = self.nonce(last);
        self.advance()?;
        let tag = self
            .key
            .seal_in_place_separate_tag(nonce, Aad::empty(), chunk)
            .expect("a chunk is within the limit of ChaCha20-Poly1305");
        Ok(tag)
    }

    pub(crate) fn open<'a>(&self, last: bool, chunk: &'a mut [u8]) -> Option<&'a [u8]> {
        self.key
            .open_in_place(self.nonce(last), Aad::empty(), chunk)
            .ok()
            .map(|text| &*text)
    }

    pub(crate) fn advance(&mut self) -> Result<(), Error> {
        self.chunk = self.chunk.checked_add(1).ok_or(Error::TooLong)?;
        Ok(())
    }

    fn nonce(&self, last: bool) -> Nonce {
        let mut nonce = [0; NONCE_LEN];
        nonce[3..11].copy_from_slice(&self.chunk.to_be_bytes());
        nonce[11] = u8::from(last);
        Nonce::assume_unique_for_key(nonce)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crypto::FILE_KEY_LEN;

    #[test]
    fn the_counter_stops_instead_of_starting_again() {
        let mut stream = Stream::new(&FileKey::new([7; FILE_KEY_LEN]), &[7; SALT_LEN]);
        stream.chunk = u64::MAX - 1;
        assert!(stream.seal(false, &mut [0; 4]).is_ok());
        for _ in 0..2 {
            let mut text = [0; 4];
            assert_eq!(stream.seal(true, &mut text).err(), Some(Error::TooLong));
            assert_eq!(text, [0; 4]);
            assert_eq!(stream.advance(), Err(Error::TooLong));
        }
    }
}
