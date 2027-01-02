use keel_sdk::prelude::*;
use keel_sdk::system::CallExt;

use super::functions::{LoggedIn, LoginState, http_client, login_principal, open_session};
use super::limits::Lockout;
use super::retire::Lineage;
use super::totp;

pub const PASSWORD: &str = "password";

pub enum Factor {
    Ask,
    Trusted,
}

pub struct Entry<'a> {
    pub principal: Id,
    pub method: &'a str,
    pub factor: Factor,
    pub remember: bool,
    pub refused: fn() -> KeelError,
}

pub async fn admit<P>(call: &Call<P>, lockout: &Lockout, entry: Entry<'_>) -> Result<LoggedIn> {
    let client = http_client(call)?;
    let principal = login_principal(call, entry.principal, entry.refused).await?;
    call.signs_in(&principal.login);
    let now = call.require::<dyn Clock>()?.now();
    lockout
        .check(call, &principal.login, client.ip, now)
        .await?;
    let asked = match entry.factor {
        Factor::Ask => totp::confirmed(call.db(), principal.id).await?.is_some(),
        Factor::Trusted => false,
    };
    if asked {
        let challenge = totp::challenge::create(
            call.tx()?,
            principal.id,
            client,
            now,
            entry.method,
            entry.remember,
        )
        .await?;
        return Ok(LoggedIn {
            state: LoginState::Totp,
            principal: None,
            challenge: Some(challenge.into_inner()),
        });
    }
    complete(call, lockout, principal, entry.method, entry.remember).await
}

pub async fn complete<P>(
    call: &Call<P>,
    lockout: &Lockout,
    principal: Principal,
    method: &str,
    remember: bool,
) -> Result<LoggedIn> {
    let client = http_client(call)?;
    let now = call.require::<dyn Clock>()?.now();
    let principal = open_session(
        call,
        principal,
        client,
        now,
        Lineage::default(),
        Some(method),
        remember,
    )
    .await?;
    lockout.succeeded(&principal.login, client.ip);
    Ok(LoggedIn::authenticated(principal))
}
