use std::io;

use chrono::{DateTime, Utc};

const PASSING: [&str; 4] = [
    "InternalError",
    "RequestTimeout",
    "ServiceUnavailable",
    "SlowDown",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum Invalid {
    #[error("this is not an http or https address, or it holds a login, a query or a fragment")]
    Endpoint,
    #[error("this is not the name of a bucket")]
    Bucket,
    #[error("the prefix is too long, or one of its parts is empty, a dot or holds foreign signs")]
    Prefix,
    #[error("this is not the name of a region")]
    Region,
    #[error("a bucket cannot be a part of an address without a name")]
    Style,
    #[error("the access key is empty, too long or holds foreign signs")]
    Access,
    #[error("the secret key is empty, too long or holds foreign signs")]
    Secret,
    #[error("this is not a certificate in PEM")]
    Ca,
    #[error("this is not the name of a storage class")]
    Class,
    #[error("this server has no list of trusted certificates")]
    Trust,
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum Fault {
    #[error("the address of the storage is not allowed")]
    Forbidden,
    #[error("an address outside the own network is reached over https only")]
    Plain,
    #[error("the name of the storage has no address")]
    Unknown,
    #[error("the storage does not answer or breaks off")]
    Unreachable,
    #[error("the storage did not answer in time")]
    Slow,
    #[error("the certificate of the storage is not trusted")]
    Certificate,
    #[error("no secure connection to the storage comes about")]
    Handshake,
    #[error("the storage does not know the access key")]
    AccessKey,
    #[error("the storage does not accept the secret key")]
    SecretKey,
    #[error("the storage has no such bucket")]
    Bucket,
    #[error("the bucket is in another region")]
    Region { found: Option<String> },
    #[error("the clocks of the storage and of this server differ too much")]
    Clock {
        server: Option<DateTime<Utc>>,
        date: Option<DateTime<Utc>>,
    },
    #[error("the keys do not have the right")]
    Denied,
    #[error("the storage has no room left")]
    NoRoom,
    #[error("the storage does not take the storage class or does not read from it")]
    Class,
    #[error("the storage has no such object")]
    Missing,
    #[error("this is not the name of an object")]
    Name,
    #[error("the storage gives back something else than was written")]
    Mismatch,
    #[error("the object is another one than the one that was being read")]
    Replaced,
    #[error("the storage does not give the rest of an object that was read in part")]
    NoRange,
    #[error("the address answers with something else than a storage does")]
    NotStorage,
    #[error("the storage holds more than is listed at once")]
    TooMany,
    #[error("the storage refuses with the status {status}")]
    Refused { status: u16, code: Option<String> },
}

impl Fault {
    pub fn is_passing(&self) -> bool {
        match self {
            Self::Unknown | Self::Unreachable | Self::Slow | Self::Handshake => true,
            Self::Refused { status, code } => {
                code.as_deref().is_some_and(|code| PASSING.contains(&code))
                    || matches!(*status, 408 | 429)
                    || (*status >= 500 && !matches!(*status, 501 | 505 | 507))
            }
            _ => false,
        }
    }

    pub(crate) fn is_unsure(&self) -> bool {
        match self {
            Self::Unreachable | Self::Slow | Self::NotStorage => true,
            Self::Refused { status: 200, .. } => self.is_passing(),
            Self::Refused { status, .. } => *status >= 500,
            _ => false,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Failed {
    pub fault: Fault,
    pub unsure: bool,
}

impl From<Fault> for Failed {
    fn from(fault: Fault) -> Self {
        Self {
            unsure: fault.is_unsure(),
            fault,
        }
    }
}

impl From<Failed> for Fault {
    fn from(failed: Failed) -> Self {
        failed.fault
    }
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum Why {
    #[error(transparent)]
    Storage(#[from] Fault),
    #[error("the sending was stopped")]
    Stopped,
    #[error("the source could not be read: {0}")]
    Source(io::ErrorKind),
    #[error("the source is shorter or longer than was said")]
    Length,
    #[error("the caller did not confirm the sending")]
    Rejected,
    #[error("the stored object has another size")]
    Size { found: Option<u64> },
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{why}")]
pub struct Unsent {
    pub why: Why,
    pub stored: bool,
    pub left: Option<String>,
}
