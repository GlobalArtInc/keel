use keel_sdk::chrono::{DateTime, Utc};
use keel_sdk::prelude::*;
use keel_sdk::serde_json::{self, Map};
use keel_storage::{Fault, Invalid, Place, Step};

use super::Words;

const CODE: &str = "unavailable: ";
const MOMENT: &str = "%Y-%m-%d %H:%M:%S UTC";

pub(super) struct Reason {
    key: &'static str,
    field: Option<&'static str>,
    params: Map<String, Value>,
}

impl Reason {
    fn new(key: &'static str, field: Option<&'static str>) -> Self {
        Self {
            key,
            field,
            params: Map::new(),
        }
    }

    fn with(mut self, name: &str, value: impl Into<Value>) -> Self {
        self.params.insert(name.to_owned(), value.into());
        self
    }

    pub(super) fn of(step: Step, fault: &Fault, place: &Place, now: DateTime<Utc>) -> Self {
        let address = Some("endpoint");
        match (fault, step.right()) {
            (Fault::Denied, Some(right)) if step == Step::Delete => {
                Self::new("backup.storage.error.no_delete", None).with("right", right)
            }
            _ if step == Step::Delete => Self::new("backup.storage.error.undeleted", None),
            (Fault::Forbidden, _) => Self::new("backup.storage.error.forbidden", address),
            (Fault::Plain, _) => Self::new("backup.storage.error.plain", address),
            (Fault::Unknown, _) => Self::new("backup.storage.error.unknown", address),
            (Fault::Unreachable, _) => Self::new("backup.storage.error.unreachable", address),
            (Fault::Slow, _) => Self::new("backup.storage.error.slow", address),
            (Fault::Certificate, _) => Self::new("backup.storage.error.certificate", address),
            (Fault::Handshake, _) => Self::new("backup.storage.error.handshake", address),
            (Fault::NotStorage, _) => Self::new("backup.storage.error.not_storage", address),
            (Fault::AccessKey, _) => {
                Self::new("backup.storage.error.access_key", Some("accessKey"))
            }
            (Fault::SecretKey, _) => {
                Self::new("backup.storage.error.secret_key", Some("secretKey"))
            }
            (Fault::Bucket, _) => Self::new("backup.storage.error.no_bucket", Some("bucket"))
                .with("bucket", place.bucket()),
            (Fault::Region { found: Some(found) }, _) => {
                Self::new("backup.storage.error.other_region", Some("region"))
                    .with("region", found.as_str())
            }
            (Fault::Region { found: None }, _) => {
                Self::new("backup.storage.error.wrong_region", Some("region"))
            }
            (Fault::Class, _) => {
                Self::new("backup.storage.error.other_class", Some("storageClass"))
            }
            (Fault::Clock { server, date }, _) => match server.or(*date) {
                Some(there) => Self::new("backup.storage.error.clock_times", None)
                    .with("here", now.format(MOMENT).to_string())
                    .with("there", there.format(MOMENT).to_string()),
                None => Self::new("backup.storage.error.clock", None),
            },
            (Fault::Denied, Some(right)) => {
                Self::new("backup.storage.error.denied", None).with("right", right)
            }
            (Fault::NoRoom, _) => Self::new("backup.storage.error.no_room", None),
            (Fault::Mismatch | Fault::Replaced, _) => {
                Self::new("backup.storage.error.mismatch", None)
            }
            (Fault::NoRange, _) => Self::new("backup.storage.error.no_range", None),
            (
                Fault::Refused {
                    status,
                    code: Some(code),
                },
                _,
            ) => Self::new("backup.storage.error.refused_code", None)
                .with("status", *status)
                .with("code", code.as_str()),
            (Fault::Refused { status, code: None }, _) => {
                Self::new("backup.storage.error.refused", None).with("status", *status)
            }
            (Fault::Denied | Fault::Missing | Fault::Name | Fault::TooMany, _) => {
                Self::new("backup.storage.error.unexpected", None)
            }
        }
    }

    pub(super) fn refusal(self) -> KeelError {
        let error = self.error();
        match self.field {
            Some(field) => error.field(field),
            None => error,
        }
    }

    pub(super) fn stored(&self) -> String {
        if self.params.is_empty() {
            format!("{CODE}{}", self.key)
        } else {
            format!("{CODE}{} {}", self.key, Value::Object(self.params.clone()))
        }
    }

    pub(super) fn said(self, words: &Words) -> String {
        words.say(self.key, Value::Object(self.params))
    }

    pub(super) fn error(&self) -> KeelError {
        self.params
            .iter()
            .fold(KeelError::validation(self.key), |error, (name, value)| {
                error.param(name.as_str(), value.clone())
            })
    }
}

pub(in crate::backup) fn kept(error: &KeelError) -> String {
    if error.params().is_empty() {
        format!("{CODE}{}", error.key())
    } else {
        let params = Value::Object(error.params().clone());
        format!("{CODE}{} {params}", error.key())
    }
}

pub(in crate::backup) fn parted(stored: &str) -> (&str, Value) {
    let text = stored.strip_prefix(CODE).unwrap_or(stored);
    match text.split_once(' ') {
        Some((key, params)) => (key, serde_json::from_str(params).unwrap_or(Value::Null)),
        None => (text, Value::Null),
    }
}

pub(super) fn retold(words: &Words, stored: &str) -> String {
    let (key, params) = parted(stored);
    words.say(key, params)
}

pub(super) fn unfit(invalid: Invalid) -> KeelError {
    let (key, field) = match invalid {
        Invalid::Endpoint => ("backup.storage.error.endpoint", "endpoint"),
        Invalid::Bucket => ("backup.storage.error.bucket", "bucket"),
        Invalid::Prefix => ("backup.storage.error.folder", "folder"),
        Invalid::Region => ("backup.storage.error.region", "region"),
        Invalid::Style => ("backup.storage.error.addressing", "addressing"),
        Invalid::Access => ("backup.storage.error.access", "accessKey"),
        Invalid::Secret => ("backup.storage.error.secret", "secretKey"),
        Invalid::Class => ("backup.storage.error.class", "storageClass"),
        Invalid::Ca | Invalid::Trust => {
            return KeelError::unavailable("backup.storage.error.trust");
        }
    };
    KeelError::validation(key).field(field)
}

#[cfg(test)]
mod tests {
    use keel_storage::Style;

    use super::*;

    #[test]
    fn every_fault_stands_at_its_field_and_has_its_words_in_both_dictionaries() {
        let now = "2026-12-27T10:00:00Z".parse().expect("an instant");
        let clock = |server| Fault::Clock { server, date: None };
        let region = |found: Option<&str>| Fault::Region {
            found: found.map(str::to_owned),
        };
        let refused = |code: Option<&str>| Fault::Refused {
            status: 418,
            code: code.map(str::to_owned),
        };
        let faults = [
            (Fault::Forbidden, Some("endpoint")),
            (Fault::Plain, Some("endpoint")),
            (Fault::Unknown, Some("endpoint")),
            (Fault::Unreachable, Some("endpoint")),
            (Fault::Slow, Some("endpoint")),
            (Fault::Certificate, Some("endpoint")),
            (Fault::Handshake, Some("endpoint")),
            (Fault::NotStorage, Some("endpoint")),
            (Fault::AccessKey, Some("accessKey")),
            (Fault::SecretKey, Some("secretKey")),
            (Fault::Bucket, Some("bucket")),
            (region(Some("eu-central-1")), Some("region")),
            (region(None), Some("region")),
            (Fault::Class, Some("storageClass")),
            (clock(Some(now)), None),
            (clock(None), None),
            (Fault::Denied, None),
            (Fault::NoRoom, None),
            (Fault::Mismatch, None),
            (Fault::Replaced, None),
            (Fault::NoRange, None),
            (refused(Some("Teapot")), None),
            (refused(None), None),
            (Fault::Missing, None),
            (Fault::Name, None),
            (Fault::TooMany, None),
        ];
        let place = Place::new(
            "https://s3.example.com",
            "copies",
            "",
            None,
            Style::default(),
        )
        .expect("a place");
        let mut reasons: Vec<Reason> = faults
            .iter()
            .map(|(fault, field)| {
                let reason = Reason::of(Step::Write, fault, &place, now);
                assert_eq!(reason.field, *field, "{fault:?}");
                reason
            })
            .collect();
        for fault in [Fault::Denied, Fault::Slow] {
            let reason = Reason::of(Step::Delete, &fault, &place, now);
            assert_eq!(reason.field, None);
            reasons.push(reason);
        }
        let mut keys: Vec<(String, Map<String, Value>)> = reasons
            .into_iter()
            .map(|reason| (reason.key.to_owned(), reason.params))
            .collect();
        for invalid in [
            Invalid::Endpoint,
            Invalid::Bucket,
            Invalid::Prefix,
            Invalid::Region,
            Invalid::Style,
            Invalid::Access,
            Invalid::Secret,
            Invalid::Class,
            Invalid::Ca,
            Invalid::Trust,
        ] {
            keys.push((unfit(invalid).key().to_owned(), Map::new()));
        }
        for text in [
            include_str!("../../../i18n/backup/en.json"),
            include_str!("../../../i18n/backup/ru.json"),
        ] {
            let words: Value = serde_json::from_str(text).expect("a dictionary");
            for (key, params) in &keys {
                let said = words
                    .pointer(&format!("/{}", key.replace('.', "/")))
                    .and_then(Value::as_str)
                    .unwrap_or_else(|| panic!("{key} has no words"));
                assert_eq!(said.matches('{').count(), params.len(), "{key}: {said}");
                for name in params.keys() {
                    assert!(said.contains(&format!("{{{name}}}")), "{key}: {said}");
                }
            }
        }
    }

    #[test]
    fn a_kept_reason_is_the_text_of_an_error() {
        let place = Place::new(
            "https://s3.example.com",
            "copies",
            "",
            None,
            Style::default(),
        )
        .expect("a place");
        let kept = |fault: &Fault| {
            Reason::of(Step::List, fault, &place, DateTime::<Utc>::UNIX_EPOCH).stored()
        };
        assert_eq!(
            kept(&Fault::Denied),
            KeelError::unavailable("backup.storage.error.denied")
                .param("right", "s3:ListBucket")
                .to_string()
        );
        assert_eq!(
            kept(&Fault::Slow),
            KeelError::unavailable("backup.storage.error.slow").to_string()
        );
    }
}
