use keel::prelude::*;
use keel::sdk::chrono::Datelike;
use keel::sdk::system::{Components, PasswordMoment, ReachCaller, SignInReach, Texts};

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
const KEY_NOT_FOUND: &str = "hosting.user.hint.notFound";
const KEY_MIN_LENGTH: &str = "hosting.user.hint.minLength";
const KEY_LINK: &str = "hosting.user.hint.mailLinkValid";
const KEY_OWNER: &str = "hosting.user.hint.ownerLogin";
const KEY_LOGIN_BARE: &str = "hosting.user.hint.loginBare";
const KEY_LOGIN_STRICT: &str = "hosting.user.hint.loginStrict";
const KEY_LOGIN_SITES: &str = "hosting.user.hint.loginSites";
const KEY_LOGIN_FIXED: &str = "hosting.user.hint.loginFixed";
const KEY_PASSWORD_SET: &str = "hosting.user.hint.passwordSet";
const KEY_PASSWORD_NEVER: &str = "hosting.user.hint.passwordNever";
const MONTHS: [&str; 12] = [
    "hosting.user.month.jan",
    "hosting.user.month.feb",
    "hosting.user.month.mar",
    "hosting.user.month.apr",
    "hosting.user.month.may",
    "hosting.user.month.jun",
    "hosting.user.month.jul",
    "hosting.user.month.aug",
    "hosting.user.month.sep",
    "hosting.user.month.oct",
    "hosting.user.month.nov",
    "hosting.user.month.dec",
];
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

pub(crate) fn not_found_yet<P>(call: &Call<P>) -> Result<String> {
    say(call, KEY_NOT_FOUND, json!({}))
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

pub(crate) fn login_fixed<P>(call: &Call<P>) -> Result<String> {
    say(call, KEY_LOGIN_FIXED, json!({}))
}

pub(crate) async fn password_set<P>(call: &Call<P>, principal: Id) -> Result<Option<String>> {
    let moment = call
        .require::<dyn SignInReach>()?
        .password_set_at(ReachCaller::of(call), principal, call.db())
        .await?;
    let Some(moment) = moment else {
        return Ok(None);
    };
    let PasswordMoment::Set(at) = moment else {
        return say(call, KEY_PASSWORD_NEVER, json!({})).map(Some);
    };
    let local = at.with_timezone(&call.tz());
    let month = say(call, MONTHS[local.month0() as usize], json!({}))?;
    say(
        call,
        KEY_PASSWORD_SET,
        json!({ "day": local.day(), "month": month, "year": local.year() }),
    )
    .map(Some)
}

pub(crate) fn home_path(naming: &Naming, name: &str) -> String {
    if naming.is_bare() {
        format!("{HOME_DIR}/{name}")
    } else {
        format!(
            "{HOME_DIR}/{HOME_PREFIX}{}",
            name.strip_prefix(naming.prefix.as_str()).unwrap_or(name)
        )
    }
}

pub(crate) fn login_rule<P>(call: &Call<P>, naming: &Naming) -> Result<String> {
    let key = if naming.is_bare() {
        KEY_LOGIN_BARE
    } else {
        KEY_LOGIN_STRICT
    };
    let home = home_path(naming, LOGIN_TOKEN);
    let sites = if call.require::<dyn Components>()?.shown("hosting.site") {
        say(call, KEY_LOGIN_SITES, json!({ "home": home }))?
    } else {
        String::new()
    };
    say(
        call,
        key,
        json!({
            "max": naming.name_max,
            "user": format!("{}{LOGIN_TOKEN}", naming.prefix),
            "home": home,
            "sites": sites,
        }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_home_the_host_has_not_answered_yet_follows_the_naming_of_the_host() {
        let bare = Naming::bare(Some("hp_"), "www");
        let strict = Naming::strict();
        assert_eq!(home_path(&bare, "test"), "/var/www/test");
        assert_eq!(home_path(&strict, "hp_test"), "/var/www/keel-panel-test");
        assert_eq!(
            home_path(&strict, LOGIN_TOKEN),
            "/var/www/keel-panel-<login>"
        );
    }
}
