use std::fs::File;
use std::io::Read;

use hmac::{Hmac, KeyInit, Mac};
use keel_containers_rules::names::Digest;
use serde::{Deserialize, Serialize};
use sha2::Sha256;

use crate::dir::{Dir, STATE_MODE};
use crate::error::Error;

pub(crate) const FILE: &str = "key";

const RANDOM: &str = "/dev/random";
const LENGTH: usize = 32;
const BLOCK: usize = 64;

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Mark(Digest);

impl Mark {
    pub fn as_str(&self) -> &str {
        self.0.hex()
    }

    pub(crate) fn digest(&self) -> &Digest {
        &self.0
    }
}

pub(crate) struct Key([u8; LENGTH]);

impl Key {
    pub(crate) fn make(root: &Dir) -> Result<(), Error> {
        let mut key = [0; LENGTH];
        File::open(RANDOM)
            .and_then(|mut random| random.read_exact(&mut key))
            .map_err(|error| Error::io(RANDOM, error))?;
        root.write(FILE, &key, STATE_MODE)
    }

    pub(crate) fn load(root: &Dir) -> Result<Self, Error> {
        let path = root.path_of(FILE)?;
        let Some(bytes) = root.read(FILE, STATE_MODE, LENGTH as u64)? else {
            return Err(Error::Missing { path });
        };
        let key = <[u8; LENGTH]>::try_from(bytes).map_err(|_| Error::BadKey { path })?;
        Ok(Self(key))
    }

    pub(crate) fn mark(&self, content: &[u8]) -> Result<Mark, Error> {
        let mut block = [0; BLOCK];
        block[..LENGTH].copy_from_slice(&self.0);
        let mut code = Hmac::<Sha256>::new(&block.into());
        code.update(content);
        let digits: String = code
            .finalize()
            .into_bytes()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        Digest::new(format!("sha256:{digits}"))
            .map(Mark)
            .map_err(|_| Error::NotPlain)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mark_is_the_code_of_rfc_4231() {
        let mut key = [0; LENGTH];
        key[..20].fill(0x0b);
        assert_eq!(
            Key(key).mark(b"Hi There").unwrap().as_str(),
            "b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7"
        );
    }
}
