use base64::engine::general_purpose::{GeneralPurpose, STANDARD_NO_PAD};
use ring::aead::{Aad, CHACHA20_POLY1305, LessSafeKey, NONCE_LEN, Nonce, UnboundKey};
use ring::hkdf::{HKDF_SHA256, Salt};
use ring::rand::{SecureRandom, SystemRandom};
use zeroize::Zeroizing;

use crate::Error;

pub(crate) const BASE64: GeneralPurpose = STANDARD_NO_PAD;
pub(crate) const KEY_LEN: usize = 32;
pub(crate) const FILE_KEY_LEN: usize = 16;
pub(crate) const TAG_LEN: usize = 16;
pub(crate) const WRAPPED_LEN: usize = FILE_KEY_LEN + TAG_LEN;

pub(crate) type Key = Zeroizing<[u8; KEY_LEN]>;
pub(crate) type FileKey = Zeroizing<[u8; FILE_KEY_LEN]>;

pub(crate) fn random<const N: usize>() -> Result<Zeroizing<[u8; N]>, Error> {
    let mut bytes = Zeroizing::new([0; N]);
    SystemRandom::new()
        .fill(&mut bytes[..])
        .map_err(|_| Error::Random)?;
    Ok(bytes)
}

pub(crate) fn derive(secret: &[u8], salt: &[u8], info: &[u8]) -> Key {
    let mut key = Key::new([0; KEY_LEN]);
    Salt::new(HKDF_SHA256, salt)
        .extract(secret)
        .expand(&[info], HKDF_SHA256)
        .and_then(|output| output.fill(&mut key[..]))
        .expect("HKDF-SHA-256 gives 32 bytes");
    key
}

pub(crate) fn cipher(key: &Key) -> LessSafeKey {
    let key = UnboundKey::new(&CHACHA20_POLY1305, &key[..])
        .expect("a key of ChaCha20-Poly1305 is 32 bytes");
    LessSafeKey::new(key)
}

pub(crate) fn wrap(key: &Key, file_key: &FileKey) -> [u8; WRAPPED_LEN] {
    let mut wrapped = [0; WRAPPED_LEN];
    let (body, tag) = wrapped.split_at_mut(FILE_KEY_LEN);
    body.copy_from_slice(&file_key[..]);
    let sealed = cipher(key)
        .seal_in_place_separate_tag(wrap_nonce(), Aad::empty(), body)
        .expect("16 bytes are within the limit of ChaCha20-Poly1305");
    tag.copy_from_slice(sealed.as_ref());
    wrapped
}

pub(crate) fn unwrap(key: &Key, wrapped: &[u8; WRAPPED_LEN]) -> Option<FileKey> {
    let mut work = Zeroizing::new(*wrapped);
    let opened = cipher(key)
        .open_in_place(wrap_nonce(), Aad::empty(), &mut work[..])
        .ok()?;
    let mut file_key = FileKey::new([0; FILE_KEY_LEN]);
    file_key.copy_from_slice(opened);
    Some(file_key)
}

fn wrap_nonce() -> Nonce {
    Nonce::assume_unique_for_key([0; NONCE_LEN])
}
