use keel::prelude::*;
use keel::sdk::system::Texts;

use crate::api::Naming;
use crate::host::HOME_PREFIX;

pub(crate) const HOME_DIR: &str = "/var/www";
const SETTING_MIN_LENGTH: &str = "auth.password.min_length";
const SETTING_LINK_MINUTES: &str = "auth.password.reset_minutes";
const TEXT_MISSING: &str = "hosting.user.error.text";
const KEY_DEFAULT: &str = "hosting.user.hint.default";
const KEY_IN_USE: &str = "hosting.user.hint.inUse";
const KEY_CONFIRMED: &str = "hosting.user.hint.confirmed";
const KEY_UNCONFIRMED: &str = "hosting.user.hint.unconfirmed";
const KEY_MIN_LENGTH: &str = "hosting.user.hint.minLength";
const KEY_LINK: &str = "hosting.user.hint.mailLinkValid";
const KEY_OWNER: &str = "hosting.user.hint.ownerLogin";
const KEY_LOGIN_BARE: &str = "hosting.user.hint.loginBare";
const KEY_LOGIN_STRICT: &str = "hosting.user.hint.loginStrict";
const LOGIN_TOKEN: &str = "<login>";

pub(crate) fn say<P>(call: &Call<P>, key: &str, params: Value) -> Result<String> {
    call.require::<dyn Texts>()?
        .text(&call.principal().lang, key, &params)
        .ok_or_else(|| KeelError::internal(TEXT_MISSING).param("key", key))
}

pub(crate) fn default_of<P>(call: &Call<P>, default: u64) -> Result<String> {
    say(call, KEY_DEFAULT, json!({ "value": default }))
}

pub(crate) fn in_use<P>(call: &Call<P>, used: u64) -> Result<String> {
    say(call, KEY_IN_USE, json!({ "count": used }))
}

pub(crate) fn email_standing<P>(call: &Call<P>, verified: bool) -> Result<String> {
    say(
        call,
        if verified {
            KEY_CONFIRMED
        } else {
            KEY_UNCONFIRMED
        },
        json!({}),
    )
}

pub(crate) async fn min_length<P>(call: &Call<P>) -> Result<Option<String>> {
    let Some(count) = call.setting::<Option<u32>>(SETTING_MIN_LENGTH).await? else {
        return Ok(None);
    };
    say(call, KEY_MIN_LENGTH, json!({ "count": count })).map(Some)
}

pub(crate) async fn link_valid<P>(call: &Call<P>) -> Result<Option<String>> {
    let Some(minutes) = call.setting::<Option<u32>>(SETTING_LINK_MINUTES).await? else {
        return Ok(None);
    };
    say(call, KEY_LINK, json!({ "minutes": minutes })).map(Some)
}

pub(crate) fn owner_login<P>(call: &Call<P>, login: &str) -> Result<String> {
    say(call, KEY_OWNER, json!({ "login": login }))
}

pub(crate) fn login_rule<P>(call: &Call<P>, naming: &Naming) -> Result<String> {
    let (key, home) = if naming.is_bare() {
        (KEY_LOGIN_BARE, format!("{HOME_DIR}/{LOGIN_TOKEN}"))
    } else {
        (
            KEY_LOGIN_STRICT,
            format!("{HOME_DIR}/{HOME_PREFIX}{LOGIN_TOKEN}"),
        )
    };
    say(
        call,
        key,
        json!({
            "max": naming.name_max,
            "user": format!("{}{LOGIN_TOKEN}", naming.prefix),
            "home": home,
        }),
    )
}
