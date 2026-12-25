use keel_sdk::prelude::*;
use keel_sdk::system::{CallExt, Caller};

use super::super::address::last_confirmed;
use super::super::mail::{self, LINKED_TEMPLATE, SETTING_SHELL_URL};
use super::address;

const SECURITY_PATH: &str = "/f/auth.totp.enroll";

pub async fn linked<P>(call: &Call<P>, what: &str) -> Result<()> {
    let me = call.principal().id;
    if last_confirmed(call.tx()?, me).await?.is_none() {
        return Ok(());
    }
    let url: String = call.setting(SETTING_SHELL_URL).await?;
    let shell = address(&url).ok_or_else(|| KeelError::validation("auth.error.shell_url_https"))?;
    let now = call.require::<dyn Clock>()?.now();
    let caller = call.require::<dyn Caller>()?;
    let ip = call.client().and_then(|client| client.ip);
    let params = json!({
        "what": what,
        "at": mail::moment(now),
        "ip": ip.map_or_else(|| "-".to_owned(), |ip| ip.to_string()),
        "link": format!("{}{SECURITY_PATH}", shell.base),
    });
    call.after_commit(move |_| async move {
        if let Err(error) = mail::notice(caller.as_ref(), me, LINKED_TEMPLATE, params).await {
            tracing::warn!(principal = %me, error = %error, "the notice of an added way to sign in was not queued");
        }
        Ok(())
    });
    Ok(())
}
