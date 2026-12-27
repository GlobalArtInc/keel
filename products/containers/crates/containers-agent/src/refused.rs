use std::collections::BTreeMap;
use std::fmt;
use std::net::SocketAddr;

use keel_containers_engine::Error as EngineError;
use keel_containers_rules::gate::Denied;
use keel_containers_rules::kind::Reason;
use keel_containers_rules::names::FileName;
use keel_containers_rules::refusal::Refusal;
use serde::Serialize;

use crate::error::Error;
use crate::operations::Failure;
use crate::secrets::Secrets;

const BUSY: &str = "containers.failed.busy";
const NAMES_FAILED: &str = "aardvark-dns failed to start";
const NAMES_LISTENER: &str = "listener on ";
const ADDRESS_TAKEN: &str = "Address already in use";

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Refused {
    #[serde(flatten)]
    failure: Failure,
    refusals: Vec<Refusal>,
    #[serde(skip)]
    is_passing: bool,
}

impl Refused {
    pub(crate) fn new(key: &'static str) -> Self {
        Failure::plain(key).into()
    }

    pub(crate) fn with(mut self, name: &str, value: impl ToString) -> Self {
        self.failure.add(name, &value.to_string());
        self
    }

    pub(crate) fn of_secret_file(name: &FileName) -> Self {
        Self::new("containers.denied.file_secret").with("file", name)
    }

    pub(crate) fn of_missing_file(name: &FileName, field: &str) -> Self {
        let refusal = Refusal::new("containers.refusal.file_missing", field);
        vec![refusal.with("file", name)].into()
    }

    fn by_engine(message: &str) -> Self {
        Self::new("containers.failed.engine_refused").with("message", message)
    }

    pub(crate) fn because(self, reasons: &[Reason]) -> Self {
        let Some(reason) = reasons.first() else {
            return self;
        };
        let named = reason
            .params
            .iter()
            .fold(self, |refused, (name, value)| refused.with(name, value));
        named.with("why", reason.key)
    }

    pub fn key(&self) -> &str {
        self.failure.key()
    }

    pub fn params(&self) -> &BTreeMap<String, String> {
        self.failure.params()
    }

    pub fn refusals(&self) -> &[Refusal] {
        &self.refusals
    }

    pub fn is_passing(&self) -> bool {
        self.is_passing
    }

    pub(crate) fn is_busy(&self) -> bool {
        self.key() == BUSY
    }

    pub(crate) fn passing(self) -> Self {
        Self {
            is_passing: true,
            ..self
        }
    }

    pub(crate) fn without_message(mut self) -> Self {
        self.failure.forget("message");
        self
    }

    pub(crate) fn failure(&self) -> Failure {
        self.failure.clone()
    }

    pub(crate) fn hiding(mut self, secrets: &Secrets) -> Self {
        self.failure.hide(secrets);
        for refusal in &mut self.refusals {
            for value in refusal.params.values_mut() {
                *value = secrets.hide(value);
            }
        }
        self
    }
}

impl fmt::Display for Refused {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.key())?;
        for (name, value) in self.params() {
            write!(formatter, " {name}={value:?}")?;
        }
        for refusal in &self.refusals {
            write!(formatter, "; {} {}", refusal.field, refusal.key)?;
        }
        Ok(())
    }
}

impl std::error::Error for Refused {}

impl From<Failure> for Refused {
    fn from(failure: Failure) -> Self {
        Self {
            failure,
            refusals: Vec::new(),
            is_passing: false,
        }
    }
}

impl From<Denied> for Refused {
    fn from(denied: Denied) -> Self {
        denied
            .params
            .iter()
            .fold(Self::new(denied.key), |refused, (name, value)| {
                refused.with(name, value)
            })
    }
}

impl From<Vec<Refusal>> for Refused {
    fn from(refusals: Vec<Refusal>) -> Self {
        Self {
            refusals,
            ..Self::new("containers.failed.refused")
        }
    }
}

impl From<EngineError> for Refused {
    fn from(error: EngineError) -> Self {
        let refused = match &error {
            EngineError::NotRunning => Self::new("containers.failed.engine_off"),
            EngineError::Timeout { .. } => Self::new("containers.failed.engine_silent"),
            EngineError::NotFound { message } => {
                Self::new("containers.failed.not_found").with("message", message)
            }
            EngineError::Conflict { message } => {
                Self::new("containers.failed.engine_conflict").with("message", message)
            }
            EngineError::Denied { message } => Self::by_engine(message),
            EngineError::Refused { message, .. } => match address_of_names(message) {
                Some(address) => Self::new("containers.failed.name_server")
                    .with("address", address)
                    .with("message", message),
                None => Self::by_engine(message),
            },
            EngineError::TooOld { version } => {
                Self::new("containers.failed.engine_old").with("version", version)
            }
            EngineError::Invalid(_)
            | EngineError::Unsupported(_)
            | EngineError::TooLarge { .. }
            | EngineError::Broken { .. } => {
                Self::new("containers.failed.engine_broken").with("message", &error)
            }
        };
        Self {
            is_passing: error.outcome_unknown()
                || matches!(
                    error,
                    EngineError::NotRunning
                        | EngineError::Timeout { .. }
                        | EngineError::Broken { .. }
                ),
            ..refused
        }
    }
}

impl From<Error> for Refused {
    fn from(error: Error) -> Self {
        let key = match &error {
            Error::Busy => BUSY,
            Error::BrokenRecord { .. } => "containers.failed.broken_record",
            Error::NoRoom { .. } => "containers.failed.no_room",
            Error::Open { .. } => "containers.failed.open_folder",
            Error::Missing { .. } => "containers.failed.missing",
            Error::FileMissing { .. } | Error::FileChanged { .. } | Error::FileNotText { .. } => {
                "containers.failed.settings_file"
            }
            Error::Overlap { .. } | Error::NoRangeLeft { .. } | Error::BadRemap(_) => {
                "containers.failed.user_numbers"
            }
            Error::TooManyContainers(_)
            | Error::TooManyFiles { .. }
            | Error::TooManyOperations(_)
            | Error::FileTooLarge { .. } => "containers.failed.limit",
            Error::UnknownContainer(_) | Error::UnknownOperation(_) | Error::UnknownOwner(_) => {
                "containers.failed.not_found"
            }
            Error::OtherArguments(_) => "containers.failed.other_arguments",
            Error::UnknownFolder(_) => "containers.failed.folder",
            _ => "containers.failed.state",
        };
        Self {
            is_passing: matches!(error, Error::Busy | Error::Io { .. }),
            ..Self::new(key).with("message", &error)
        }
    }
}

fn address_of_names(message: &str) -> Option<SocketAddr> {
    let (_, reason) = message.split_once(NAMES_FAILED)?;
    let (_, listener) = reason.split_once(NAMES_LISTENER)?;
    let (address, why) = listener.split_once(": ")?;
    let address = address.parse().ok()?;
    why.contains(ADDRESS_TAKEN).then_some(address)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_taken_from_the_name_server_is_named() {
        let of = |message: &str| {
            let message = message.to_owned();
            Refused::from(EngineError::Refused {
                status: 500,
                message,
            })
        };
        let udp = "netavark: error while applying dns entries: IO error: aardvark-dns failed to start: Error from child process Error starting server failed to bind udp listener on 10.89.0.1:53: IO error: Address already in use (os error 98)";
        let broken = udp.replace("process Error", "process\nError");
        let tcp = udp.replace(
            "udp listener on 10.89.0.1:53",
            "tcp listener on [fd00::1]:53",
        );
        for (said, address) in [
            (udp.to_owned(), "10.89.0.1:53"),
            (broken, "10.89.0.1:53"),
            (tcp, "[fd00::1]:53"),
        ] {
            let refused = of(&said);
            assert_eq!(refused.key(), "containers.failed.name_server");
            assert_eq!(refused.params()["address"], address);
            assert_eq!(refused.params()["message"], said);
        }
        for other in [
            "rootlessport listen tcp 10.0.0.1:8080: bind: Address already in use",
            "aardvark-dns failed to start: failed to bind udp listener on 10.89.0.1:53: Permission denied",
            "failed to bind udp listener on 10.89.0.1:53: IO error: Address already in use",
            "aardvark-dns failed to start: failed to bind udp listener on shop: Address already in use",
        ] {
            assert_eq!(of(other).key(), "containers.failed.engine_refused");
        }
    }

    #[test]
    fn a_refusal_hides_the_secrets_in_every_text_it_carries() {
        let refused = Refused {
            refusals: vec![
                Refusal::new("containers.refusal.name", "name").with("name", "hunter22"),
            ],
            ..Refused::from(EngineError::Conflict {
                message: "PASSWORD=hunter22 is not known".to_owned(),
            })
        };
        let hidden = refused.hiding(&Secrets::default().and("hunter22"));
        for text in [
            format!("{hidden:?}"),
            hidden.to_string(),
            serde_json::to_string(&hidden).unwrap(),
        ] {
            assert!(!text.contains("hunter22"), "{text}");
        }
    }
}
