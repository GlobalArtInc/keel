use std::fmt;
use std::net::Ipv4Addr;
use std::str::FromStr;

use serde::de::{Deserializer, Error as _};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest as _, Sha256};

pub const TEXT_LIMIT: usize = 32 * 1024;

const NAME_LIMIT: usize = 63;
const REFERENCE_LIMIT: usize = 255;
const TAG_LIMIT: usize = 128;
const PATH_LIMIT: usize = 1024;
const VARIABLE_LIMIT: usize = 128;
const LABEL_LIMIT: usize = 255;
const CAPABILITY_LIMIT: usize = 32;
const DIGEST_PREFIX: &str = "sha256:";
const DIGEST_LENGTH: usize = 64;
const OPERATION_LENGTH: usize = 26;
const KERNEL_PATHS: [&str; 3] = ["/proc", "/sys", "/dev"];

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("expected {0}")]
pub struct FormatError(pub(crate) &'static str);

fn text_of<'de, D: Deserializer<'de>>(
    deserializer: D,
    expected: &'static str,
) -> Result<String, D::Error> {
    match Value::deserialize(deserializer)? {
        Value::String(text) => Ok(text),
        _ => Err(D::Error::custom(FormatError(expected))),
    }
}

macro_rules! formats {
    ($($type:ident, $holds:path, $expected:literal;)+) => {$(
        #[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
        #[serde(transparent)]
        pub struct $type(String);

        impl $type {
            pub fn new(text: impl Into<String>) -> Result<Self, FormatError> {
                let text = text.into();
                if $holds(&text) {
                    Ok(Self(text))
                } else {
                    Err(FormatError($expected))
                }
            }

            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl FromStr for $type {
            type Err = FormatError;

            fn from_str(text: &str) -> Result<Self, Self::Err> {
                Self::new(text)
            }
        }

        impl fmt::Display for $type {
            fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str(&self.0)
            }
        }

        impl<'de> Deserialize<'de> for $type {
            fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                Self::new(text_of(deserializer, $expected)?).map_err(D::Error::custom)
            }
        }
    )+};
}

formats! {
    ContainerId, is_hash, "a full container id of 64 hexadecimal digits";
    NetworkId, is_hash, "a full network id of 64 hexadecimal digits";
    Name, is_name, "a name of up to 63 lowercase letters, digits, dots, dashes and underscores";
    AdoptedName, is_adopted_name, "a name of up to 63 letters, digits, dots, dashes and underscores, or the hash of a nameless volume";
    FileName, is_file_name, "a name of a file of up to 63 letters, digits, dots, dashes and underscores";
    Registry, is_registry, "a registry such as docker.io or registry.example.com:5000";
    ImageRef, is_image_ref, "an image with its registry and a tag or a digest";
    Digest, is_digest, "a digest of sha256";
    ContainerPath, is_container_path, "an absolute path inside the container, outside /proc, /sys and /dev";
    VariableName, is_variable_name, "a name of a variable";
    RunAs, is_run_as, "a user number from 0 to 65535, with or without a group number";
    OperationId, is_operation_id, "an operation id of 26 characters";
    Hostname, is_hostname, "a host name of up to 63 characters";
    LabelName, is_label_name, "a name of a label";
    CapabilityName, is_capability_name, "a name of a capability";
}

impl Digest {
    pub fn of(content: &[u8]) -> Self {
        let hash = Sha256::digest(content);
        let digits: String = hash.iter().map(|byte| format!("{byte:02x}")).collect();
        Self(format!("{DIGEST_PREFIX}{digits}"))
    }

    pub fn hex(&self) -> &str {
        &self.0[DIGEST_PREFIX.len()..]
    }
}

impl Registry {
    pub fn host(&self) -> &str {
        host_and_port(&self.0).0
    }
}

impl ImageRef {
    pub fn registry(&self) -> Registry {
        Registry(self.0.split('/').next().unwrap_or_default().to_owned())
    }

    pub fn repository(&self) -> &str {
        self.parts().map_or(&self.0, |parts| parts.repository)
    }

    pub fn tag(&self) -> Option<&str> {
        self.parts().and_then(|parts| parts.tag)
    }

    pub fn digest(&self) -> Option<Digest> {
        self.parts()
            .and_then(|parts| parts.digest)
            .map(|digest| Digest(digest.to_owned()))
    }

    pub fn pinned(&self, digest: &Digest) -> String {
        format!("{}@{digest}", self.repository())
    }

    fn parts(&self) -> Option<ReferenceParts<'_>> {
        ReferenceParts::of(&self.0)
    }
}

#[derive(Clone, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub struct Text(String);

impl Text {
    pub fn new(text: impl Into<String>) -> Result<Self, FormatError> {
        let text = text.into();
        if text.len() <= TEXT_LIMIT && !text.contains('\0') {
            Ok(Self(text))
        } else {
            Err(FormatError(Self::EXPECTED))
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    const EXPECTED: &str = "a text of up to 32 KiB without the zero character";
}

impl fmt::Debug for Text {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "Text({} bytes)", self.0.len())
    }
}

impl<'de> Deserialize<'de> for Text {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Self::new(text_of(deserializer, Self::EXPECTED)?).map_err(D::Error::custom)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Shell {
    Sh,
    Bash,
    Ash,
}

impl Shell {
    pub fn path(self) -> &'static str {
        match self {
            Self::Sh => "/bin/sh",
            Self::Bash => "/bin/bash",
            Self::Ash => "/bin/ash",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Folder {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stack: Option<AdoptedName>,
    pub folder: Name,
}

impl fmt::Display for Folder {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.stack {
            Some(stack) => write!(formatter, "{stack}/{}", self.folder),
            None => write!(formatter, "{}", self.folder),
        }
    }
}

pub(crate) fn is_root(user: &str) -> bool {
    let name = user.split_once(':').map_or(user, |(name, _)| name);
    matches!(name, "" | "0" | "root")
}

pub(crate) fn within(path: &str, root: &str) -> bool {
    path.strip_prefix(root)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

pub(crate) fn is_plain_path(path: &str) -> bool {
    path.len() <= PATH_LIMIT
        && path.strip_prefix('/').is_some_and(|rest| {
            rest.split('/')
                .all(|part| !matches!(part, "" | "." | "..") && !part.chars().any(char::is_control))
        })
}

pub(crate) fn is_hash(text: &str) -> bool {
    text.len() == DIGEST_LENGTH
        && text
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

fn is_name(text: &str) -> bool {
    is_given_name(text) && !text.bytes().any(|byte| byte.is_ascii_uppercase())
}

fn is_adopted_name(text: &str) -> bool {
    is_given_name(text) || is_hash(text)
}

fn is_given_name(text: &str) -> bool {
    text.len() <= NAME_LIMIT
        && text.starts_with(|first: char| first.is_ascii_alphanumeric())
        && text.bytes().all(is_name_byte)
        && !text.contains("..")
}

fn is_file_name(text: &str) -> bool {
    (1..=NAME_LIMIT).contains(&text.len())
        && text.bytes().all(is_name_byte)
        && !matches!(text, "." | "..")
}

fn is_name_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.' | b'-')
}

fn is_lower_or_digit(byte: u8) -> bool {
    byte.is_ascii_lowercase() || byte.is_ascii_digit()
}

fn host_and_port(registry: &str) -> (&str, Option<&str>) {
    match registry.split_once(':') {
        Some((host, port)) => (host, Some(port)),
        None => (registry, None),
    }
}

fn is_registry(text: &str) -> bool {
    let (host, port) = host_and_port(text);
    text.len() <= REFERENCE_LIMIT
        && (host.contains('.') || port.is_some())
        && port.is_none_or(is_port)
        && is_host(host)
}

fn is_host(host: &str) -> bool {
    let labels_hold = host.split('.').all(|label| {
        !label.is_empty()
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .bytes()
                .all(|byte| is_lower_or_digit(byte) || byte == b'-')
    });
    labels_hold && (!ends_in_a_number(host) || host.parse::<Ipv4Addr>().is_ok())
}

fn ends_in_a_number(host: &str) -> bool {
    let last = host.rsplit('.').next().unwrap_or(host);
    let decimal = last.bytes().all(|byte| byte.is_ascii_digit());
    let hexadecimal = last
        .strip_prefix("0x")
        .is_some_and(|rest| rest.bytes().all(|byte| byte.is_ascii_hexdigit()));
    decimal || hexadecimal
}

fn is_port(text: &str) -> bool {
    is_number(text) && text.parse::<u16>().is_ok_and(|port| port != 0)
}

fn is_number(text: &str) -> bool {
    !text.is_empty()
        && text.bytes().all(|byte| byte.is_ascii_digit())
        && (text == "0" || !text.starts_with('0'))
}

struct ReferenceParts<'a> {
    repository: &'a str,
    tag: Option<&'a str>,
    digest: Option<&'a str>,
}

impl<'a> ReferenceParts<'a> {
    fn of(text: &'a str) -> Option<Self> {
        if let Some((repository, digest)) = text.split_once('@') {
            return Some(Self {
                repository,
                tag: None,
                digest: Some(digest),
            });
        }
        let (repository, tag) = text.rsplit_once(':')?;
        Some(Self {
            repository,
            tag: Some(tag),
            digest: None,
        })
    }
}

fn is_image_ref(text: &str) -> bool {
    if text.len() > REFERENCE_LIMIT {
        return false;
    }
    let Some(parts) = ReferenceParts::of(text) else {
        return false;
    };
    let Some((registry, path)) = parts.repository.split_once('/') else {
        return false;
    };
    is_registry(registry)
        && path.split('/').all(is_path_part)
        && parts.tag.is_none_or(is_tag)
        && parts.digest.is_none_or(is_digest)
}

fn is_path_part(part: &str) -> bool {
    part.bytes()
        .all(|byte| is_lower_or_digit(byte) || matches!(byte, b'.' | b'_' | b'-'))
        && part.bytes().next().is_some_and(is_lower_or_digit)
        && part.bytes().last().is_some_and(is_lower_or_digit)
}

fn is_tag(tag: &str) -> bool {
    tag.len() <= TAG_LIMIT
        && tag.starts_with(|first: char| first.is_ascii_alphanumeric() || first == '_')
        && tag.bytes().all(is_name_byte)
}

fn is_digest(text: &str) -> bool {
    text.strip_prefix(DIGEST_PREFIX).is_some_and(is_hash)
}

fn is_container_path(text: &str) -> bool {
    is_plain_path(text) && !KERNEL_PATHS.iter().any(|root| within(text, root))
}

fn is_variable_name(text: &str) -> bool {
    text.len() <= VARIABLE_LIMIT
        && text.starts_with(|first: char| first.is_ascii_alphabetic() || first == '_')
        && text.bytes().all(is_name_byte)
}

fn is_run_as(text: &str) -> bool {
    let (user, group) = match text.split_once(':') {
        Some((user, group)) => (user, Some(group)),
        None => (text, None),
    };
    let holds = |part: &str| is_number(part) && part.parse::<u16>().is_ok();
    holds(user) && group.is_none_or(holds)
}

fn is_operation_id(text: &str) -> bool {
    text.len() == OPERATION_LENGTH
        && text.starts_with(|first: char| matches!(first, '0'..='7'))
        && text.bytes().all(|byte| {
            matches!(byte, b'0'..=b'9' | b'A'..=b'Z') && !matches!(byte, b'I' | b'L' | b'O' | b'U')
        })
}

fn is_hostname(text: &str) -> bool {
    text.len() <= NAME_LIMIT
        && text.split('.').all(|label| {
            !label.is_empty()
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        })
}

fn is_label_name(text: &str) -> bool {
    (1..=LABEL_LIMIT).contains(&text.len())
        && text
            .bytes()
            .all(|byte| byte.is_ascii_graphic() && byte != b'=')
}

fn is_capability_name(text: &str) -> bool {
    text.len() <= CAPABILITY_LIMIT
        && text.starts_with(|first: char| first.is_ascii_uppercase())
        && text
            .bytes()
            .all(|byte| byte.is_ascii_uppercase() || byte == b'_')
}
