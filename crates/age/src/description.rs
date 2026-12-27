use std::fmt;

use ring::hmac;

use crate::crypto::{KEY_LEN, derive};
use crate::{Error, Identity};

const INFO: &[u8] = b"keel backup description v1";

pub struct DescriptionKey(hmac::Key);

pub fn description_key(identity: &Identity) -> DescriptionKey {
    let key = derive(&identity.secret()[..], &[], INFO);
    DescriptionKey(hmac::Key::new(hmac::HMAC_SHA256, &key[..]))
}

impl DescriptionKey {
    pub fn sign(&self, description: &[u8]) -> [u8; KEY_LEN] {
        let mut signature = [0; KEY_LEN];
        signature.copy_from_slice(hmac::sign(&self.0, description).as_ref());
        signature
    }

    pub fn verify(&self, description: &[u8], signature: &[u8]) -> Result<(), Error> {
        hmac::verify(&self.0, description, signature).map_err(|_| Error::Signature)
    }
}

impl fmt::Debug for DescriptionKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("DescriptionKey(***)")
    }
}
