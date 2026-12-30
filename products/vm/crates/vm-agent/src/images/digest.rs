use keel::prelude::*;

use crate::errors::ARGS;

pub(crate) const PATTERN: &str = "^([0-9a-f]{64}|[0-9a-f]{128})$";
const EXPECTED: &str =
    "the 64 hexadecimal digits of a SHA-256 or the 128 of a SHA-512 are expected, in lowercase";
const SUFFIX: &str = ".qcow2";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Algorithm {
    Sha256,
    Sha512,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(crate = "keel::sdk::serde", try_from = "String", into = "String")]
pub(crate) struct Digest {
    text: String,
    algorithm: Algorithm,
}

impl Algorithm {
    fn of(digest: &str) -> Option<Self> {
        let algorithm = match digest.len() {
            64 => Self::Sha256,
            128 => Self::Sha512,
            _ => return None,
        };
        digest
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
            .then_some(algorithm)
    }

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Sha256 => "SHA-256",
            Self::Sha512 => "SHA-512",
        }
    }

    pub(crate) fn program(self) -> &'static str {
        match self {
            Self::Sha256 => "/usr/bin/sha256sum",
            Self::Sha512 => "/usr/bin/sha512sum",
        }
    }
}

impl Digest {
    pub(crate) fn of(field: &str, text: &str) -> Result<Self, AgentOpError> {
        Self::try_from(text.to_owned())
            .map_err(|expected| AgentOpError::new(ARGS, format!("{field}: {expected}")))
    }

    pub(crate) fn of_file(name: &str) -> Option<Self> {
        Self::try_from(name.strip_suffix(SUFFIX)?.to_owned()).ok()
    }

    pub(crate) fn file(&self) -> String {
        format!("{}{SUFFIX}", self.text)
    }

    pub(crate) fn as_str(&self) -> &str {
        &self.text
    }

    pub(crate) fn algorithm(&self) -> Algorithm {
        self.algorithm
    }
}

impl TryFrom<String> for Digest {
    type Error = &'static str;

    fn try_from(text: String) -> Result<Self, Self::Error> {
        let algorithm = Algorithm::of(&text).ok_or(EXPECTED)?;
        Ok(Self { text, algorithm })
    }
}

impl From<Digest> for String {
    fn from(digest: Digest) -> Self {
        digest.text
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_length_of_a_digest_names_its_algorithm_and_nothing_else_is_one_or_names_a_file() {
        for (length, algorithm) in [(64, Algorithm::Sha256), (128, Algorithm::Sha512)] {
            let text = "0a9f".repeat(length / 4);
            let digest = Digest::of("digest", &text).unwrap();
            assert_eq!(digest.algorithm(), algorithm);
            assert_eq!(digest.file(), format!("{text}.qcow2"));
            assert_eq!(Digest::of_file(&digest.file()), Some(digest));
        }
        for refused in [
            String::new(),
            "a".repeat(63),
            "a".repeat(65),
            "a".repeat(96),
            "a".repeat(127),
            "a".repeat(129),
            "A".repeat(64),
            "g".repeat(128),
            format!("{}\n", "a".repeat(63)),
            format!("../{}", "a".repeat(61)),
            "\u{e9}".repeat(32),
        ] {
            let error = Digest::of("digest", &refused).unwrap_err();
            assert_eq!(error.key(), "host.error.args", "{refused}");
            assert!(error.detail().starts_with("digest: "), "{error}");
            assert_eq!(Digest::of_file(&format!("{refused}.qcow2")), None);
        }
        assert_eq!(Digest::of_file(&"a".repeat(64)), None);
    }
}
