mod bech32;
mod crypto;
mod description;
mod header;
mod keys;
mod open;
mod pipe;
mod seal;
mod stanza;
mod stream;

pub use description::{DescriptionKey, description_key};
pub use keys::{Identity, Recipient};
pub use open::{Opener, open_with_passphrase};
pub use pipe::{OpenReader, SealWriter};
pub use seal::{Sealer, seal_with_passphrase, sealed_size};

pub const CHUNK_SIZE: usize = 64 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    #[error("this is not an age file")]
    NotAge,
    #[error("the age file is of a version other than v1")]
    Version,
    #[error("the header of the age file is damaged")]
    Header,
    #[error("the key or the passphrase does not open the age file")]
    NoMatch,
    #[error("the passphrase of the age file costs more to try than is allowed here")]
    TooCostly,
    #[error("a chunk of the age file is damaged, or the file is cut in the middle of it")]
    Chunk,
    #[error("the age file ends too early")]
    Truncated,
    #[error("the age file goes on after its last chunk")]
    Trailing,
    #[error("the age file has more chunks than can be counted")]
    TooLong,
    #[error("the text is not an X25519 key of age")]
    KeyText,
    #[error("the X25519 recipient is a point no key belongs to")]
    Recipient,
    #[error("the passphrase is empty")]
    EmptyPassphrase,
    #[error("the signature does not belong to the description")]
    Signature,
    #[error("the system gave no random bytes")]
    Random,
}
