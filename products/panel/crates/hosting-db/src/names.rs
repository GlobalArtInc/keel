use keel::prelude::*;
use keel_hosting_users::api::{HostNaming, HostingUser, HostingUsers};

use crate::place::Place;

pub(crate) const NAME: &str = r"^[a-z][a-z0-9_-]{0,63}$";
pub(crate) const NAME_MAX: u32 = 64;
pub(crate) const OWNER: &str = r"^[0-9A-Za-z_-]{1,32}$";
pub(crate) const DATABASE_MAX: usize = 64;
pub(crate) const LOGIN_MAX: usize = 32;
const SUFFIX_LIMIT: usize = 16;
const OUTSIDE: &str = "hosting.database.error.prefix";
const NAME_ERROR: &str = "hosting.database.error.name";
const CHOOSE: &str = "hosting.database.error.owner";
const OWNER_UNREADY: &str = "hosting.database.error.owner_unready";
const MISMATCH: &str = "hosting.database.error.owner_name";
const PASSWORD: &str = "hosting.database.error.password";

fn owner_name<'a>(name: &'a str, prefix: &str) -> Option<&'a str> {
    let (owner, suffix) = name.rsplit_once('_')?;
    let plain = !suffix.is_empty()
        && suffix.len() <= SUFFIX_LIMIT
        && suffix
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit());
    (plain && owner.len() > prefix.len() && owner.starts_with(prefix)).then_some(owner)
}

pub(crate) fn bare_name(name: &str, max: usize) -> bool {
    let mut bytes = name.bytes();
    name.len() <= max
        && bytes.next().is_some_and(|first| first.is_ascii_lowercase())
        && bytes.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-'))
}

async fn in_scope<P>(call: &Call<P>, user: Option<HostingUser>) -> Result<Option<HostingUser>> {
    let Some(user) = user else {
        return Ok(None);
    };
    Ok(call
        .account_scope()
        .includes(call.tx()?, user.account)
        .await?
        .then_some(user))
}

async fn parsed<P>(call: &Call<P>, name: &str, prefix: &str) -> Result<Option<HostingUser>> {
    let Some(owner) = owner_name(name, prefix) else {
        return Ok(None);
    };
    let found = call
        .require::<dyn HostingUsers>()?
        .named(call.tx()?, owner)
        .await?;
    in_scope(call, found).await
}

async fn picked<P>(call: &Call<P>, value: &str) -> Result<HostingUser> {
    let users = call.require::<dyn HostingUsers>()?;
    let tx = call.tx()?;
    let by_id = match value.parse::<Id>() {
        Ok(id) => users.get(tx, &id).await?,
        Err(_) => None,
    };
    let found = match by_id {
        Some(user) => Some(user),
        None => users.named(tx, value).await?,
    };
    in_scope(call, found).await?.ok_or_else(|| {
        KeelError::validation(CHOOSE)
            .field("owner")
            .param("owner", value)
    })
}

pub(crate) async fn owner_on<P>(
    call: &Call<P>,
    name: &str,
    owner: Option<&str>,
    bare_max: usize,
    place: &Place,
) -> Result<HostingUser> {
    let owner = named_owner(call, name, owner, bare_max, place.remote()).await?;
    if owner.home.is_none() {
        return Err(KeelError::conflict(OWNER_UNREADY)
            .field("owner")
            .param("owner", owner.name.as_str()));
    }
    Ok(owner)
}

async fn named_owner<P>(
    call: &Call<P>,
    name: &str,
    owner: Option<&str>,
    bare_max: usize,
    remote: bool,
) -> Result<HostingUser> {
    let naming = call.require::<dyn HostNaming>()?.naming().await;
    let chosen = match owner {
        Some(value) => Some(picked(call, value).await?),
        None => None,
    };
    if remote || naming.is_bare() {
        if !bare_name(name, bare_max) {
            return Err(KeelError::validation(NAME_ERROR)
                .field("name")
                .param("name", name)
                .param("max", bare_max));
        }
        if let Some(chosen) = chosen {
            return Ok(chosen);
        }
        let sole = call
            .require::<dyn HostingUsers>()?
            .sole(call.tx()?, call.account_scope())
            .await?;
        return in_scope(call, sole)
            .await?
            .ok_or_else(|| KeelError::validation(CHOOSE).field("owner"));
    }
    let owner = parsed(call, name, &naming.prefix).await?.ok_or_else(|| {
        KeelError::validation(OUTSIDE)
            .field("name")
            .param("name", name)
    })?;
    match chosen {
        Some(chosen) if chosen.id != owner.id => Err(KeelError::validation(MISMATCH)
            .field("owner")
            .param("name", name)
            .param("owner", chosen.name.as_str())),
        _ => Ok(owner),
    }
}

pub(crate) fn check_password(password: &Secret) -> Result<()> {
    if password.expose().chars().any(char::is_control) {
        Err(KeelError::validation(PASSWORD).field("password"))
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_owner_is_the_hosting_user_before_the_last_underscore() {
        assert_eq!(owner_name("hp_alice_wp", "hp_"), Some("hp_alice"));
        assert_eq!(owner_name("hp_a_b_wp2", "hp_"), Some("hp_a_b"));
        assert_eq!(owner_name("hp_alice_", "hp_"), None);
        assert_eq!(owner_name("hp_alice_w-p", "hp_"), None);
        assert_eq!(owner_name("hp_alice_Wp", "hp_"), None);
        assert_eq!(
            owner_name(&format!("hp_alice_{}", "a".repeat(17)), "hp_"),
            None
        );
        assert_eq!(owner_name("hp__wp", "hp_"), None);
        assert_eq!(owner_name("alice_wp", "hp_"), None);
        assert_eq!(owner_name("wp", "hp_"), None);
    }

    #[test]
    fn a_bare_name_is_a_lowercase_letter_then_letters_digits_underscores_and_dashes() {
        assert!(bare_name("shop", LOGIN_MAX));
        assert!(bare_name("a_1-b", LOGIN_MAX));
        assert!(bare_name(&"a".repeat(32), LOGIN_MAX));
        assert!(!bare_name(&"a".repeat(33), LOGIN_MAX));
        assert!(bare_name(&"a".repeat(64), DATABASE_MAX));
        assert!(!bare_name(&"a".repeat(65), DATABASE_MAX));
        for name in ["", "1db", "-db", "Db", "a b", "a.b", "a`b"] {
            assert!(!bare_name(name, DATABASE_MAX), "{name}");
        }
    }

    #[test]
    fn a_password_carries_no_control_character() {
        assert!(check_password(&Secret::new("it's \"fine\" \\ ;")).is_ok());
        assert!(check_password(&Secret::new("line\nbreak")).is_err());
    }
}
