use std::fmt;
use std::sync::Arc;

use serde::ser::{Serialize, SerializeStruct, Serializer};

#[derive(Clone, PartialEq, Eq)]
pub struct Value {
    text: Arc<str>,
    secret: bool,
}

impl Value {
    #[must_use]
    pub fn plain(text: impl Into<Arc<str>>) -> Self {
        Self {
            text: text.into(),
            secret: false,
        }
    }

    #[must_use]
    pub fn secret(text: impl Into<Arc<str>>) -> Self {
        Self {
            text: text.into(),
            secret: true,
        }
    }

    #[must_use]
    pub fn is_secret(&self) -> bool {
        self.secret
    }

    #[must_use]
    pub fn expose(&self) -> &str {
        &self.text
    }

    #[must_use]
    pub fn visible(&self) -> Option<&str> {
        (!self.secret).then_some(&*self.text)
    }
}

impl fmt::Debug for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.visible() {
            Some(text) => f.debug_tuple("Value").field(&text).finish(),
            None => f.write_str("Value(secret)"),
        }
    }
}

impl Serialize for Value {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut out = serializer.serialize_struct("Value", 2)?;
        out.serialize_field("value", &self.visible())?;
        out.serialize_field("secret", &self.secret)?;
        out.end()
    }
}
