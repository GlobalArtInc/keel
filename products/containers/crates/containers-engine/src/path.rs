use std::fmt::{self, Write};

use crate::engine::ApiVersion;
use crate::error::Error;

pub(crate) struct Path {
    text: String,
    queried: bool,
}

impl Path {
    pub(crate) fn unversioned() -> Self {
        Self {
            text: String::new(),
            queried: false,
        }
    }

    pub(crate) fn compat(version: ApiVersion) -> Self {
        Self {
            text: format!("/v{version}"),
            queried: false,
        }
    }

    pub(crate) fn libpod() -> Self {
        Self::unversioned().fixed("v5.0.0").fixed("libpod")
    }

    pub(crate) fn fixed(mut self, part: &'static str) -> Self {
        self.text.push('/');
        self.text.push_str(part);
        self
    }

    pub(crate) fn name(mut self, what: &'static str, value: &str) -> Result<Self, Error> {
        if value.contains('/') || !stays_in_place(value) {
            return Err(Error::Invalid(what));
        }
        self.text.push('/');
        self.encode(what, value)?;
        Ok(self)
    }

    pub(crate) fn image(mut self, value: &str) -> Result<Self, Error> {
        if !value.split('/').all(stays_in_place) {
            return Err(Error::Invalid(IMAGE));
        }
        self.text.push('/');
        self.encode(IMAGE, value)?;
        Ok(self)
    }

    pub(crate) fn query(mut self, key: &'static str, value: &str) -> Result<Self, Error> {
        self.text.push(if self.queried { '&' } else { '?' });
        self.queried = true;
        self.text.push_str(key);
        self.text.push('=');
        self.encode(key, value)?;
        Ok(self)
    }

    pub(crate) fn flag(self, key: &'static str, value: bool) -> Result<Self, Error> {
        self.query(key, if value { "true" } else { "false" })
    }

    fn encode(&mut self, what: &'static str, value: &str) -> Result<(), Error> {
        printable(what, value)?;
        for byte in value.bytes() {
            if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
                self.text.push(char::from(byte));
            } else {
                write!(self.text, "%{byte:02X}").map_err(|_| Error::Invalid(what))?;
            }
        }
        Ok(())
    }
}

impl fmt::Display for Path {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.text)
    }
}

pub(crate) const IMAGE: &str = "the reference of the image";

pub(crate) fn printable(what: &'static str, value: &str) -> Result<(), Error> {
    if value.chars().any(char::is_control) {
        return Err(Error::Invalid(what));
    }
    Ok(())
}

fn stays_in_place(part: &str) -> bool {
    !matches!(part, "" | "." | "..")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_value_cannot_leave_its_place_in_the_address() {
        for hostile in [
            "",
            ".",
            "..",
            "a/../b",
            "a/b",
            "a\r\nX: y",
            "a\0",
            "\u{7f}",
            "\u{85}",
        ] {
            assert!(
                Path::unversioned().name("the name", hostile).is_err(),
                "{hostile:?}"
            );
        }
        for hostile in ["", "a//b", "a/../b", "/a", "a/", "a\nb"] {
            assert!(Path::unversioned().image(hostile).is_err(), "{hostile:?}");
        }
        assert!(Path::unversioned().query("name", "a\nb").is_err());
    }

    #[test]
    fn everything_but_unreserved_characters_is_encoded() -> Result<(), Error> {
        let path = Path::compat(ApiVersion::new(1, 47))
            .fixed("containers")
            .name("the name", "a?b#c%2F é")?
            .query("t", "1&x=2")?
            .flag("force", false)?;
        assert_eq!(
            path.to_string(),
            "/v1.47/containers/a%3Fb%23c%252F%20%C3%A9?t=1%26x%3D2&force=false"
        );
        let path = Path::libpod()
            .fixed("images")
            .image("docker.io/library/nginx:1")?;
        assert_eq!(
            path.to_string(),
            "/v5.0.0/libpod/images/docker.io%2Flibrary%2Fnginx%3A1"
        );
        Ok(())
    }
}
