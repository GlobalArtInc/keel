use crate::auth::Secrets;

const MESSAGE_CHARS: usize = 500;

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    #[error("{0} cannot be put into a request to the container engine")]
    Invalid(&'static str),
    #[error("this container engine does not support {0}")]
    Unsupported(&'static str),
    #[error("the container engine is not running")]
    NotRunning,
    #[error("the container engine did not answer in time")]
    Timeout { sent: bool },
    #[error("the container engine does not have it: {message}")]
    NotFound { message: String },
    #[error("the container engine reports a conflict: {message}")]
    Conflict { message: String },
    #[error("the container engine denies access: {message}")]
    Denied { message: String },
    #[error("the container engine refused with status {status}: {message}")]
    Refused { status: u16, message: String },
    #[error("the container engine is too old: {version}")]
    TooOld { version: String },
    #[error("the container engine sent more than {limit} bytes")]
    TooLarge { limit: usize },
    #[error("the exchange with the container engine broke: {reason}")]
    Broken { sent: bool, reason: &'static str },
}

impl Error {
    pub fn outcome_unknown(&self) -> bool {
        matches!(
            self,
            Self::Timeout { sent: true } | Self::Broken { sent: true, .. } | Self::TooLarge { .. }
        )
    }

    pub(crate) fn unread(reason: &'static str) -> Self {
        Self::Broken { sent: true, reason }
    }

    pub(crate) fn from_status(status: u16, body: &[u8], secrets: &Secrets) -> Self {
        let message = message_of(body, secrets);
        match status {
            401 | 403 => Self::Denied { message },
            404 => Self::NotFound { message },
            409 => Self::Conflict { message },
            _ => Self::Refused { status, message },
        }
    }
}

fn message_of(body: &[u8], secrets: &Secrets) -> String {
    #[derive(serde::Deserialize)]
    struct Said {
        message: String,
    }
    match serde_json::from_slice::<Said>(body) {
        Ok(said) => tidy(&said.message, secrets),
        Err(_) => tidy(&String::from_utf8_lossy(body), secrets),
    }
}

pub(crate) fn tidy(text: &str, secrets: &Secrets) -> String {
    secrets
        .remove_from(text)
        .trim()
        .chars()
        .take(MESSAGE_CHARS)
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

pub(crate) fn plain(text: &str) -> String {
    tidy(text, &Secrets::default())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_text_of_the_engine_is_cut_and_carries_no_control_characters() {
        let body = serde_json::json!({ "message": format!("a\u{1b}[31m\n{}", "я".repeat(600)) });
        let Error::Conflict { message } =
            Error::from_status(409, body.to_string().as_bytes(), &Secrets::default())
        else {
            panic!("409 is a conflict");
        };
        assert_eq!(message.chars().count(), 500);
        assert!(message.starts_with("a [31m я"));
    }

    #[test]
    fn only_a_request_that_left_has_an_unknown_outcome() {
        assert!(Error::Timeout { sent: true }.outcome_unknown());
        assert!(Error::TooLarge { limit: 1 }.outcome_unknown());
        assert!(!Error::Timeout { sent: false }.outcome_unknown());
        assert!(!Error::NotRunning.outcome_unknown());
        assert!(!Error::Unsupported("x").outcome_unknown());
    }
}
