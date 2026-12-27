use std::fmt;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use bytes::Bytes;
use reqwest::header::HeaderValue;
use zeroize::Zeroizing;

use crate::fault::Invalid;

const USER_CAP: usize = 255;
const PASSWORD_CAP: usize = 16 << 10;
const TOKEN_CAP: usize = 32 << 10;

#[derive(Clone)]
pub struct Login {
    user: String,
    password: Zeroizing<String>,
    basic: HeaderValue,
}

impl Login {
    pub fn new(user: &str, password: &str) -> Result<Self, Invalid> {
        if user.is_empty()
            || user.len() > USER_CAP
            || user.contains(|sign: char| sign == ':' || sign.is_control())
        {
            return Err(Invalid::User);
        }
        if password.is_empty() || password.len() > PASSWORD_CAP || password.contains('\0') {
            return Err(Invalid::Password);
        }
        let pair = Zeroizing::new(format!("{user}:{password}"));
        let encoded = Zeroizing::new(STANDARD.encode(pair.as_bytes()));
        Ok(Self {
            user: user.to_owned(),
            password: Zeroizing::new(password.to_owned()),
            basic: sensitive("Basic ", &encoded).ok_or(Invalid::Password)?,
        })
    }

    pub fn user(&self) -> &str {
        &self.user
    }

    pub fn password(&self) -> &str {
        &self.password
    }

    pub(crate) fn basic(&self) -> &HeaderValue {
        &self.basic
    }
}

impl fmt::Debug for Login {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Login")
            .field("user", &self.user)
            .finish_non_exhaustive()
    }
}

pub(crate) fn bearer(token: &str) -> Option<HeaderValue> {
    let holds = !token.is_empty()
        && token.len() <= TOKEN_CAP
        && token.bytes().all(|byte| byte.is_ascii_graphic());
    holds.then(|| sensitive("Bearer ", token)).flatten()
}

fn sensitive(scheme: &str, secret: &str) -> Option<HeaderValue> {
    let mut header = Zeroizing::new(Vec::with_capacity(scheme.len() + secret.len()));
    header.extend_from_slice(scheme.as_bytes());
    header.extend_from_slice(secret.as_bytes());
    let mut value = HeaderValue::from_maybe_shared(Bytes::from_owner(header)).ok()?;
    value.set_sensitive(true);
    Some(value)
}
