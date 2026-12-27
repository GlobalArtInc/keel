use std::fmt;

use zeroize::Zeroizing;

use crate::fault::Invalid;

const ACCESS_CAP: usize = 256;
const SECRET_CAP: usize = 1 << 10;

#[derive(Clone)]
pub struct Keys {
    access: String,
    secret: Zeroizing<String>,
}

impl Keys {
    pub fn new(access: &str, secret: &str) -> Result<Self, Invalid> {
        let is_graphic = |text: &str| text.bytes().all(|byte| byte.is_ascii_graphic());
        if access.is_empty()
            || access.len() > ACCESS_CAP
            || !is_graphic(access)
            || access.contains(['/', ','])
        {
            return Err(Invalid::Access);
        }
        if secret.is_empty() || secret.len() > SECRET_CAP || !is_graphic(secret) {
            return Err(Invalid::Secret);
        }
        Ok(Self {
            access: access.to_owned(),
            secret: Zeroizing::new(secret.to_owned()),
        })
    }

    pub fn access(&self) -> &str {
        &self.access
    }

    pub(crate) fn secret(&self) -> &str {
        &self.secret
    }
}

impl fmt::Debug for Keys {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Keys")
            .field("access", &self.access)
            .finish_non_exhaustive()
    }
}
