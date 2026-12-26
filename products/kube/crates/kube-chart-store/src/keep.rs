use keel::prelude::*;
use keel::sdk::system::SecretCipher;
use keel_registry::Login;

use crate::entity::repository;

pub(crate) fn login_of(
    cipher: &dyn SecretCipher,
    row: &repository::Model,
) -> Option<Option<Login>> {
    match (row.login.as_deref(), row.password_sealed.as_deref()) {
        (None, None) => Some(None),
        (Some(user), Some(sealed)) => Login::new(user, unsealed(cipher, sealed)?.expose())
            .ok()
            .map(Some),
        _ => None,
    }
}

pub(crate) fn unsealed(cipher: &dyn SecretCipher, sealed: &str) -> Option<Secret> {
    let plain = cipher.open(sealed).ok()?;
    String::from_utf8(plain).ok().map(Secret::new)
}
