use std::fmt;
use std::path::PathBuf;
use std::time::Duration;

use rustix::io::Errno;
use thiserror::Error;

use crate::packet::MAX_STRING;
use crate::types::Domain;
use crate::xdr::{Decoder, XdrError};

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Delivery {
    NotSent,
    Unknown,
}

impl fmt::Display for Delivery {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::NotSent => "the request was not sent",
            Self::Unknown => "the daemon may have carried the request out",
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum CloseReason {
    #[error("closed by this side")]
    Requested,
    #[error("the daemon closed the connection")]
    PeerClosed,
    #[error("the daemon did not answer {pings} keepalive requests, {interval:?} apart")]
    PeerSilent { pings: u32, interval: Duration },
    #[error("socket failure: {0}")]
    Socket(Errno),
    #[error("protocol violation: {0}")]
    Protocol(String),
    #[error("the thread that serves the connection stopped")]
    Crashed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ErrorCode(pub i32);

impl ErrorCode {
    pub const INTERNAL_ERROR: Self = Self(1);
    pub const INVALID_ARG: Self = Self(8);
    pub const OPERATION_FAILED: Self = Self(9);
    pub const XML_ERROR: Self = Self(27);
    pub const DOMAIN_EXISTS: Self = Self(28);
    pub const NO_DOMAIN: Self = Self(42);
    pub const OPERATION_INVALID: Self = Self(55);
    pub const CONFIG_UNSUPPORTED: Self = Self(67);
    pub const OPERATION_TIMEOUT: Self = Self(68);
    pub const ARGUMENT_UNSUPPORTED: Self = Self(74);
    pub const AGENT_UNRESPONSIVE: Self = Self(86);
    pub const RESOURCE_BUSY: Self = Self(87);
    pub const ACCESS_DENIED: Self = Self(88);
    pub const XML_INVALID_SCHEMA: Self = Self(92);
    pub const AGENT_UNSYNCED: Self = Self(97);
    pub const AGENT_COMMAND_TIMEOUT: Self = Self(112);
    pub const AGENT_COMMAND_FAILED: Self = Self(113);
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("libvirt error {}: {message}", code.0)]
pub struct RemoteError {
    pub code: ErrorCode,
    pub message: String,
}

impl RemoteError {
    pub(crate) fn decode(payload: &[u8]) -> std::result::Result<Self, XdrError> {
        let mut decoder = Decoder::new(payload);
        let code = ErrorCode(decoder.i32()?);
        decoder.i32()?;
        let message = decoder.optional(|d| d.opaque(MAX_STRING))?;
        decoder.i32()?;
        decoder.optional(Domain::decode)?;
        for _ in 0..3 {
            decoder.optional(|d| d.opaque(MAX_STRING))?;
        }
        decoder.i32()?;
        decoder.i32()?;
        decoder.optional(|d| {
            d.opaque(MAX_STRING)?;
            d.fixed::<16>()
        })?;
        decoder.finish()?;
        Ok(Self {
            code,
            message: String::from_utf8_lossy(message.unwrap_or_default()).into_owned(),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum Error {
    #[error("{operation} did not finish in {limit:?}: {delivery}")]
    TimedOut {
        operation: &'static str,
        limit: Duration,
        delivery: Delivery,
    },
    #[error("{operation} lost its connection, {reason}: {delivery}")]
    ConnectionLost {
        operation: &'static str,
        reason: CloseReason,
        delivery: Delivery,
    },
    #[error("{operation}: {error}")]
    Remote {
        operation: &'static str,
        error: RemoteError,
    },
    #[error("{operation} cannot be encoded: {cause}")]
    InvalidRequest {
        operation: &'static str,
        cause: XdrError,
    },
    #[error("{operation} got an answer that cannot be read: {cause}")]
    InvalidReply {
        operation: &'static str,
        cause: XdrError,
    },
}

impl Error {
    pub fn code(&self) -> Option<ErrorCode> {
        match self {
            Self::Remote { error, .. } => Some(error.code),
            _ => None,
        }
    }

    pub fn delivery(&self) -> Option<Delivery> {
        match self {
            Self::TimedOut { delivery, .. } | Self::ConnectionLost { delivery, .. } => {
                Some(*delivery)
            }
            Self::InvalidRequest { .. } => Some(Delivery::NotSent),
            Self::InvalidReply { .. } => Some(Delivery::Unknown),
            Self::Remote { .. } => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum OpenError {
    #[error("cannot connect to {path}: {cause}", path = path.display())]
    Connect { path: PathBuf, cause: Errno },
    #[error("cannot prepare the connection: {0}")]
    Setup(Errno),
    #[error("the daemon did not open the connection in {0:?}")]
    TimedOut(Duration),
    #[error("the connection was lost while it was being opened, {0}")]
    Lost(CloseReason),
    #[error(
        "the daemon wants authentication of kinds {0:?}, only root without a password is supported"
    )]
    AuthenticationRequired(Vec<i32>),
    #[error("the daemon does not support keepalive")]
    NoKeepAlive,
    #[error("the daemon refused to open the connection: {0}")]
    Refused(RemoteError),
    #[error("the daemon answered the opening with what cannot be read: {0}")]
    Malformed(XdrError),
}

impl From<Error> for OpenError {
    fn from(error: Error) -> Self {
        match error {
            Error::TimedOut { limit, .. } => Self::TimedOut(limit),
            Error::ConnectionLost { reason, .. } => Self::Lost(reason),
            Error::Remote { error, .. } => Self::Refused(error),
            Error::InvalidRequest { cause, .. } | Error::InvalidReply { cause, .. } => {
                Self::Malformed(cause)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::xdr::Encoder;

    #[test]
    fn a_remote_error_is_read_with_all_its_fields() {
        let mut encoder = Encoder::new();
        encoder.i32(42).i32(10);
        encoder.optional_string(Some("no domain"), 64).unwrap();
        encoder.i32(2).boolean(true);
        encoder.string("guest", 64).unwrap().fixed(&[7; 16]).i32(-1);
        for text in [Some("a"), None, Some("b")] {
            encoder.optional_string(text, 64).unwrap();
        }
        encoder.i32(0).i32(0).boolean(false);
        let payload = encoder.finish();
        let error = RemoteError::decode(&payload).unwrap();
        assert_eq!(error.code, ErrorCode::NO_DOMAIN);
        assert_eq!(error.message, "no domain");
        for length in 0..payload.len() {
            assert!(RemoteError::decode(&payload[..length]).is_err());
        }
    }

    #[test]
    fn every_error_says_whether_the_request_may_have_been_carried_out() {
        let operation = "domain start";
        let cause = XdrError::Truncated;
        let error = RemoteError {
            code: ErrorCode::OPERATION_INVALID,
            message: String::new(),
        };
        for (error, delivery) in [
            (
                Error::InvalidRequest { operation, cause },
                Some(Delivery::NotSent),
            ),
            (
                Error::InvalidReply { operation, cause },
                Some(Delivery::Unknown),
            ),
            (Error::Remote { operation, error }, None),
        ] {
            assert_eq!(error.delivery(), delivery, "{error}");
        }
    }
}
