use reqwest::StatusCode;
use serde::Deserialize;

use crate::tls::CertificateFault;

const TEXT_CAP: usize = 500;
const CAUSE_CAP: usize = 100;
const OWNER_CONFLICT: &str = "FieldManagerConflict";
const OWNER_PREFIX: &str = "conflict with \"";
const UNTYPED: &str = "failed to create typed patch object";

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    #[error("the cluster cannot be reached: {text}")]
    Unreachable { sent: bool, text: String },
    #[error("the cluster did not answer in time")]
    Timeout { sent: bool },
    #[error("the certificates do not match: {0}")]
    Certificate(CertificateFault),
    #[error("the cluster does not accept the key")]
    Unauthorized { text: String },
    #[error("the key has no right to {verb} {resource}{}", place(.namespace.as_deref()))]
    Forbidden {
        verb: &'static str,
        resource: String,
        namespace: Option<String>,
        text: String,
    },
    #[error("the cluster has no such object: {text}")]
    NotFound { text: String },
    #[error("the object was changed or belongs to another manager: {text}")]
    Conflict {
        managers: Vec<FieldOwner>,
        text: String,
    },
    #[error("the request is not valid: {text}")]
    Invalid { fields: Vec<Field>, text: String },
    #[error("the answer of the cluster is too large")]
    TooLarge,
    #[error("the answer of the cluster is not understood: {text}")]
    Broken { status: Option<u16>, text: String },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FieldOwner {
    pub manager: String,
    pub field: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Field {
    pub path: String,
    pub text: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    NotSent,
    Refused,
    Lost,
}

impl Error {
    pub fn outcome(&self) -> Outcome {
        match self {
            Self::Unreachable { sent: false, .. }
            | Self::Timeout { sent: false }
            | Self::Certificate(_) => Outcome::NotSent,
            Self::Unauthorized { .. }
            | Self::Forbidden { .. }
            | Self::NotFound { .. }
            | Self::Conflict { .. }
            | Self::Invalid { .. } => Outcome::Refused,
            Self::Broken {
                status: Some(300..=499),
                ..
            } => Outcome::Refused,
            Self::Unreachable { sent: true, .. }
            | Self::Timeout { sent: true }
            | Self::TooLarge
            | Self::Broken { .. } => Outcome::Lost,
        }
    }

    pub(crate) fn invalid(path: &str, text: &str) -> Self {
        Self::Invalid {
            fields: vec![Field {
                path: path.to_owned(),
                text: text.to_owned(),
            }],
            text: text.to_owned(),
        }
    }

    pub(crate) fn broken(text: &str) -> Self {
        Self::Broken {
            status: None,
            text: text.to_owned(),
        }
    }
}

fn place(namespace: Option<&str>) -> String {
    namespace
        .map(|namespace| format!(" in the namespace {namespace}"))
        .unwrap_or_default()
}

pub(crate) fn clip(text: &str) -> String {
    text.trim()
        .chars()
        .take(TEXT_CAP)
        .map(|sign| if sign.is_control() { ' ' } else { sign })
        .collect()
}

pub(crate) struct Asked {
    pub verb: &'static str,
    pub resource: String,
    pub namespace: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Refusal {
    message: Option<String>,
    details: Option<Details>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Details {
    causes: Option<Vec<Cause>>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Cause {
    reason: Option<String>,
    message: Option<String>,
    field: Option<String>,
}

pub(crate) fn refused(
    status: StatusCode,
    body: &[u8],
    asked: Asked,
    say: impl Fn(&str) -> String,
) -> Error {
    if status.is_redirection() {
        return Error::Broken {
            status: Some(status.as_u16()),
            text: "the cluster sent the request elsewhere, and redirects are not followed"
                .to_owned(),
        };
    }
    let refusal: Refusal = serde_json::from_slice(body).unwrap_or_else(|_| Refusal {
        message: Some(String::from_utf8_lossy(body).into_owned()),
        details: None,
    });
    let say = |text: &Option<String>| say(text.as_deref().unwrap_or_default());
    let text = say(&refusal.message);
    let causes = refusal
        .details
        .and_then(|details| details.causes)
        .unwrap_or_default();
    match status {
        StatusCode::UNAUTHORIZED => Error::Unauthorized { text },
        StatusCode::FORBIDDEN => Error::Forbidden {
            verb: asked.verb,
            resource: asked.resource,
            namespace: asked.namespace,
            text,
        },
        StatusCode::NOT_FOUND => Error::NotFound { text },
        StatusCode::CONFLICT => Error::Conflict {
            managers: causes
                .iter()
                .take(CAUSE_CAP)
                .filter_map(|cause| owner(cause, say))
                .collect(),
            text,
        },
        StatusCode::BAD_REQUEST
        | StatusCode::UNPROCESSABLE_ENTITY
        | StatusCode::PAYLOAD_TOO_LARGE => Error::Invalid {
            fields: fields(&causes, say),
            text,
        },
        StatusCode::INTERNAL_SERVER_ERROR if text.starts_with(UNTYPED) => Error::Invalid {
            fields: fields(&causes, say),
            text,
        },
        StatusCode::GATEWAY_TIMEOUT => Error::Timeout { sent: true },
        _ => Error::Broken {
            status: Some(status.as_u16()),
            text,
        },
    }
}

fn owner(cause: &Cause, say: impl Fn(&Option<String>) -> String) -> Option<FieldOwner> {
    if cause.reason.as_deref() != Some(OWNER_CONFLICT) {
        return None;
    }
    let message = say(&cause.message);
    let manager = message.strip_prefix(OWNER_PREFIX)?.split('"').next()?;
    Some(FieldOwner {
        manager: manager.to_owned(),
        field: say(&cause.field),
    })
}

fn fields(causes: &[Cause], say: impl Fn(&Option<String>) -> String) -> Vec<Field> {
    causes
        .iter()
        .take(CAUSE_CAP)
        .map(|cause| Field {
            path: say(&cause.field),
            text: say(&cause.message),
        })
        .collect()
}
