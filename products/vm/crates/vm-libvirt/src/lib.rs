#![forbid(unsafe_code)]

mod calls;
mod connection;
mod error;
mod packet;
mod procedure;
mod session;
mod socket;
#[cfg(test)]
mod tests;
mod types;
mod xdr;

pub use connection::{Connection, LIBVIRTD_SOCKET, Options};
pub use error::{CloseReason, Delivery, Error, ErrorCode, OpenError, RemoteError, Result};
pub use rustix::io::Errno;
pub use types::{
    DestroyFlags, DiskError, DiskErrorCode, Domain, DomainState, DomainStatus, RebootFlags,
    ShutdownFlags, StartFlags, UndefineFlags, Uuid, Version, XmlFlags,
};
pub use xdr::XdrError;
