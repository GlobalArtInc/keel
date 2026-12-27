use reqwest::StatusCode;
use serde::{Deserialize, Deserializer};
use zeroize::Zeroizing;

use crate::tls::CertificateFault;

const TEXT_CAP: usize = 500;
const CAUSE_CAP: usize = 100;
const EXISTS: &str = "AlreadyExists";
const LEFT_OUT: &str = "the words of the cluster are left out";
const REHEARSED_BY: &str = "admission webhook ";
const NOT_REHEARSED: &str = "does not support dry run";
const CREATE: &str = "create";
const OF_ADMISSION: [&str; 2] = ["denied the request", "denied request"];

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
    #[error("the cluster holds another state of the object: {text}")]
    Conflict { text: String },
    #[error("the cluster already has such an object: {text}")]
    Exists { text: String },
    #[error("the request is not valid: {text}")]
    Invalid {
        status: Option<u16>,
        fields: Vec<Field>,
        text: String,
    },
    #[error("the answer of the cluster is too large")]
    TooLarge,
    #[error("objects of this kind are not read")]
    Closed,
    #[error("the answer of the cluster is not understood: {text}")]
    Broken { status: Option<u16>, text: String },
    #[error("a WebSocket does not get through to the cluster: {0}")]
    NoWebSocket(Box<Error>),
    #[error(transparent)]
    Unsent(Box<Error>),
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
            | Self::Invalid { status: None, .. }
            | Self::Certificate(_)
            | Self::Closed
            | Self::Unsent(_) => Outcome::NotSent,
            Self::Unauthorized { .. }
            | Self::Forbidden { .. }
            | Self::NotFound { .. }
            | Self::Conflict { .. }
            | Self::Exists { .. }
            | Self::Invalid {
                status: Some(_), ..
            } => Outcome::Refused,
            Self::Broken {
                status: Some(300..=499),
                ..
            } => Outcome::Refused,
            Self::Unreachable { sent: true, .. }
            | Self::Timeout { sent: true }
            | Self::TooLarge
            | Self::Broken { .. } => Outcome::Lost,
            Self::NoWebSocket(cause) => cause.outcome(),
        }
    }

    pub fn cause(&self) -> &Self {
        match self {
            Self::Unsent(cause) => cause.cause(),
            cause => cause,
        }
    }

    pub fn status(&self) -> Option<u16> {
        match self {
            Self::Unauthorized { .. } => Some(401),
            Self::Forbidden { .. } => Some(403),
            Self::NotFound { .. } => Some(404),
            Self::Conflict { .. } | Self::Exists { .. } => Some(409),
            Self::Invalid { status, .. } | Self::Broken { status, .. } => *status,
            Self::NoWebSocket(cause) | Self::Unsent(cause) => cause.status(),
            Self::Unreachable { .. }
            | Self::Timeout { .. }
            | Self::Certificate(_)
            | Self::TooLarge
            | Self::Closed => None,
        }
    }

    pub fn is_unrehearsed(&self) -> bool {
        match self.cause() {
            Self::Invalid {
                status: Some(400),
                text,
                ..
            } => is_unrehearsed(text),
            _ => false,
        }
    }

    pub fn is_withheld_for(&self, verbs: &[&str]) -> bool {
        match self {
            Self::Forbidden { text, .. } => is_withheld(text, verbs),
            _ => false,
        }
    }

    pub(crate) fn unsent(self) -> Self {
        match self.outcome() {
            Outcome::NotSent => self,
            Outcome::Refused | Outcome::Lost => Self::Unsent(Box::new(self)),
        }
    }

    pub(crate) fn wordless(self) -> Self {
        let text = LEFT_OUT.to_owned();
        match self {
            Self::Unauthorized { .. } => Self::Unauthorized { text },
            Self::Forbidden {
                verb,
                resource,
                namespace,
                text: said,
            } => Self::Forbidden {
                verb,
                resource,
                namespace,
                text: left_out(&said),
            },
            Self::NotFound { .. } => Self::NotFound { text },
            Self::Conflict { .. } => Self::Conflict { text },
            Self::Exists { .. } => Self::Exists { text },
            Self::Invalid {
                status: Some(status),
                text: said,
                ..
            } => Self::Invalid {
                status: Some(status),
                fields: Vec::new(),
                text: left_out(&said),
            },
            Self::Broken {
                status: Some(status),
                ..
            } => Self::Broken {
                status: Some(status),
                text,
            },
            Self::NoWebSocket(cause) => Self::NoWebSocket(Box::new(cause.wordless())),
            Self::Unsent(cause) => Self::Unsent(Box::new(cause.wordless())),
            own @ (Self::Unreachable { .. }
            | Self::Timeout { .. }
            | Self::Certificate(_)
            | Self::Invalid { status: None, .. }
            | Self::TooLarge
            | Self::Closed
            | Self::Broken { status: None, .. }) => own,
        }
    }

    pub(crate) fn invalid(path: &str, text: &str) -> Self {
        Self::Invalid {
            status: None,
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

fn is_unrehearsed(text: &str) -> bool {
    text.starts_with(REHEARSED_BY) && text.ends_with(NOT_REHEARSED)
}

fn is_withheld(text: &str, verbs: &[&str]) -> bool {
    verbs.iter().any(|verb| text.contains(&withheld(verb)))
        && !OF_ADMISSION.iter().any(|words| text.contains(words))
}

fn withheld(verb: &str) -> String {
    format!("cannot {verb} resource")
}

pub(crate) fn left_out(text: &str) -> String {
    if is_unrehearsed(text) {
        format!("{REHEARSED_BY}{NOT_REHEARSED}")
    } else if is_withheld(text, &[CREATE]) {
        withheld(CREATE)
    } else {
        LEFT_OUT.to_owned()
    }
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

struct Said(Zeroizing<String>);

impl<'de> Deserialize<'de> for Said {
    fn deserialize<D: Deserializer<'de>>(from: D) -> Result<Self, D::Error> {
        String::deserialize(from).map(|text| Self(Zeroizing::new(text)))
    }
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Refusal {
    message: Option<Said>,
    reason: Option<String>,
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
    message: Option<Said>,
    field: Option<Said>,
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
        message: Some(Said(Zeroizing::new(
            String::from_utf8_lossy(body).into_owned(),
        ))),
        reason: None,
        details: None,
    });
    let say = |said: &Option<Said>| say(said.as_ref().map_or("", |said| said.0.as_str()));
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
        StatusCode::CONFLICT if refusal.reason.as_deref() == Some(EXISTS) => Error::Exists { text },
        StatusCode::CONFLICT => Error::Conflict { text },
        StatusCode::BAD_REQUEST
        | StatusCode::UNPROCESSABLE_ENTITY
        | StatusCode::PAYLOAD_TOO_LARGE => Error::Invalid {
            status: Some(status.as_u16()),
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

fn fields(causes: &[Cause], say: impl Fn(&Option<Said>) -> String) -> Vec<Field> {
    causes
        .iter()
        .take(CAUSE_CAP)
        .map(|cause| Field {
            path: say(&cause.field),
            text: say(&cause.message),
        })
        .collect()
}
