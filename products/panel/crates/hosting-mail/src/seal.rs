use std::os::unix::fs::MetadataExt;
use std::path::Path;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use keel::prelude::*;
use ring::aead::{Aad, CHACHA20_POLY1305, LessSafeKey, NONCE_LEN, Nonce, UnboundKey};
use ring::rand::{SecureRandom, SystemRandom};
use rustix::process::geteuid;
use zeroize::Zeroizing;

use crate::keys::{Name, failed, own_file, under};
use crate::ops::{ERROR_IO, ERROR_POLICY};
use crate::wiring::{SEAL, SEAL_LENGTH};

const PURPOSE: &str = "keel mail key v1";
const OPEN_TO_OTHERS: u32 = 0o077;
const SEALED_MAX: usize = 8 * 1024;

pub(crate) struct Seal(LessSafeKey);

impl Seal {
    pub(crate) fn read(base: &Path) -> Result<Self, AgentOpError> {
        let path = under(base, SEAL);
        let (meta, text) = own_file(&path).map_err(|error| failed(&path, &error))?;
        let is_shut = meta.uid() == geteuid().as_raw() && meta.mode() & OPEN_TO_OTHERS == 0;
        unhex(&text)
            .filter(|_| is_shut)
            .and_then(|key| UnboundKey::new(&CHACHA20_POLY1305, &key[..]).ok())
            .map(|key| Self(LessSafeKey::new(key)))
            .ok_or_else(|| {
                AgentOpError::new(
                    ERROR_IO,
                    format!(
                        "{} is not a file of root alone with a key of {SEAL_LENGTH} bytes in hexadecimal",
                        path.display()
                    ),
                )
            })
    }

    pub(crate) fn close(&self, name: &Name, secret: &[u8]) -> Result<String, AgentOpError> {
        let unsealed = |_| AgentOpError::new(ERROR_IO, "the key was not sealed");
        let mut nonce = [0; NONCE_LEN];
        SystemRandom::new().fill(&mut nonce).map_err(unsealed)?;
        let mut body = Zeroizing::new(secret.to_vec());
        let tag = self
            .0
            .seal_in_place_separate_tag(
                Nonce::assume_unique_for_key(nonce),
                Aad::from(bound(name)),
                &mut body,
            )
            .map_err(unsealed)?;
        Ok(STANDARD.encode([&nonce[..], &body[..], tag.as_ref()].concat()))
    }

    pub(crate) fn open(
        &self,
        name: &Name,
        sealed: &str,
    ) -> Result<Zeroizing<Vec<u8>>, AgentOpError> {
        self.opened(name, sealed).ok_or_else(|| {
            AgentOpError::new(
                ERROR_POLICY,
                "the sealed key does not open: it is damaged, of another domain or selector, or of a server with another sealing key",
            )
        })
    }

    fn opened(&self, name: &Name, sealed: &str) -> Option<Zeroizing<Vec<u8>>> {
        if sealed.len() > SEALED_MAX {
            return None;
        }
        let mut bytes = Zeroizing::new(STANDARD.decode(sealed).ok()?);
        let (nonce, body) = bytes.split_first_chunk_mut::<NONCE_LEN>()?;
        let nonce = Nonce::assume_unique_for_key(*nonce);
        let secret = self.0.open_in_place(nonce, Aad::from(bound(name)), body);
        Some(Zeroizing::new(secret.ok()?.to_vec()))
    }
}

fn bound(name: &Name) -> String {
    format!("{PURPOSE}\n{}\n{}", name.domain(), name.selector())
}

fn unhex(text: &[u8]) -> Option<Zeroizing<[u8; SEAL_LENGTH]>> {
    let text = text.strip_suffix(b"\n").unwrap_or(text);
    if text.len() != 2 * SEAL_LENGTH {
        return None;
    }
    let digit = |sign: u8| u8::try_from(char::from(sign).to_digit(16)?).ok();
    let mut key = Zeroizing::new([0; SEAL_LENGTH]);
    let (pairs, _) = text.as_chunks::<2>();
    for (byte, [high, low]) in key.iter_mut().zip(pairs) {
        *byte = digit(*high)? * 16 + digit(*low)?;
    }
    Some(key)
}
