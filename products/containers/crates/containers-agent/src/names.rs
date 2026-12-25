use std::fmt;

use serde::{Deserialize, Serialize};

const ENGINE_NAME_LIMIT: usize = 255;

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("expected {0}")]
pub struct BadText(&'static str);

macro_rules! texts {
    ($($type:ident, $holds:path, $expected:literal;)+) => {$(
        #[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
        #[serde(try_from = "String", into = "String")]
        pub struct $type(String);

        impl $type {
            pub fn new(text: impl Into<String>) -> Result<Self, BadText> {
                let text = text.into();
                if $holds(&text) {
                    Ok(Self(text))
                } else {
                    Err(BadText($expected))
                }
            }

            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl TryFrom<String> for $type {
            type Error = BadText;

            fn try_from(text: String) -> Result<Self, Self::Error> {
                Self::new(text)
            }
        }

        impl From<$type> for String {
            fn from(text: $type) -> Self {
                text.0
            }
        }

        impl fmt::Display for $type {
            fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str(&self.0)
            }
        }
    )+};
}

texts! {
    OpId, is_op_id, "an operation id of 26 to 64 letters, digits, dashes and underscores";
    EngineName, is_engine_name, "a name of a container in the engine";
}

fn is_op_id(text: &str) -> bool {
    (26..=64).contains(&text.len())
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
}

fn is_engine_name(text: &str) -> bool {
    text.len() <= ENGINE_NAME_LIMIT
        && text.starts_with(|first: char| first.is_ascii_alphanumeric())
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.' | b'-'))
}
