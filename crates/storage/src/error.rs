use std::io;

use rustix::io::Errno;

const CODE_MAX: usize = 64;

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error("the storage refuses this key, or the key lacks the right")]
    Denied,
    #[error("the storage has no such object, bucket or folder")]
    Missing,
    #[error("the storage is full")]
    Full,
    #[error("the storage does not answer")]
    Unreachable,
    #[error("the object is locked in the storage")]
    Locked,
    #[error("the clock of this server is too far from the clock of the storage")]
    Clock,
    #[error("the {0} is not valid")]
    Invalid(&'static str),
    #[error("the storage answers {0}")]
    Other(String),
}

impl Error {
    pub(crate) fn other(code: &str) -> Self {
        Self::Other(code.to_owned())
    }

    pub(crate) fn answered(status: u16, code: &str, message: &str) -> Self {
        let locked = message.to_ascii_lowercase().contains("by object lock");
        match (status, code) {
            (_, "RequestTimeTooSkewed") => Self::Clock,
            (_, "ObjectLocked") => Self::Locked,
            (403, _) if locked => Self::Locked,
            (507, _) | (_, "QuotaExceeded") => Self::Full,
            (401 | 403, _) => Self::Denied,
            (404, _) => Self::Missing,
            (409, code) if code != "OperationAborted" => Self::Locked,
            (status, "") => Self::Other(format!("http_{status}")),
            (_, code) => Self::other(code),
        }
    }
}

pub(crate) fn code_of(text: &str) -> &str {
    let plain = text.len() <= CODE_MAX && text.bytes().all(|byte| byte.is_ascii_alphanumeric());
    if plain { text } else { "" }
}

impl From<Errno> for Error {
    fn from(errno: Errno) -> Self {
        match errno {
            Errno::NOENT => Self::Missing,
            Errno::ACCESS | Errno::PERM | Errno::ROFS => Self::Denied,
            Errno::NOSPC | Errno::DQUOT => Self::Full,
            Errno::IO | Errno::STALE | Errno::TIMEDOUT | Errno::HOSTDOWN | Errno::NOTCONN => {
                Self::Unreachable
            }
            Errno::LOOP | Errno::NOTDIR => Self::other("not_a_plain_path"),
            other => Self::Other(format!("os_{}", other.raw_os_error())),
        }
    }
}

impl From<io::Error> for Error {
    fn from(error: io::Error) -> Self {
        Errno::from_io_error(&error).map_or_else(|| Self::other("io"), Self::from)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_answer_of_the_storage_becomes_one_of_the_closed_list() {
        let locked = "Access Denied because object protected by object lock.";
        for (status, code, message, expected) in [
            (401, "", "", Error::Denied),
            (403, "AccessDenied", "Access Denied", Error::Denied),
            (403, "AccessDenied", locked, Error::Locked),
            (403, "RequestTimeTooSkewed", "", Error::Clock),
            (403, "QuotaExceeded", "", Error::Full),
            (404, "NoSuchBucket", "", Error::Missing),
            (409, "", "", Error::Locked),
            (
                409,
                "OperationAborted",
                "",
                Error::other("OperationAborted"),
            ),
            (400, "ObjectLocked", "", Error::Locked),
            (507, "", "", Error::Full),
            (
                301,
                "PermanentRedirect",
                "",
                Error::other("PermanentRedirect"),
            ),
            (502, "", "", Error::other("http_502")),
        ] {
            assert_eq!(Error::answered(status, code, message), expected, "{code}");
        }
    }

    #[test]
    fn a_code_that_is_not_one_word_is_not_repeated() {
        assert_eq!(code_of("SlowDown"), "SlowDown");
        for text in ["<b>x</b>", "two words", "a\nb", &"a".repeat(65)] {
            assert_eq!(code_of(text), "", "{text}");
        }
    }
}
