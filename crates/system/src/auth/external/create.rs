use std::error::Error;

use keel_sdk::prelude::*;
use keel_sdk::sea_orm::{ConnectionTrait, DbBackend, DbErr, EntityTrait, Set, SqlErr, Statement};
use keel_sdk::system::{
    AccountSource, NewPrincipal, PrincipalSource, level_fits, principal_created,
};

use super::super::entity::{identity, method};
use super::flows::Proof;
use super::signin::{flow, linked, name_of};

const HOLD: &str = "SELECT pg_advisory_xact_lock(hashtextextended('auth_identity:' || $1, 0))";
const TAKEN: &str = "SELECT 1 FROM keel_principal WHERE lower(login) = $1 LIMIT 1";
const LOGIN_CAP: usize = 64;
const RESERVED: [&str; 2] = ["owner", "guest"];
const RESERVED_PREFIXES: [&str; 2] = ["peer-", "plugin-"];
const ROLE: &str = "owner";
const LANG: &str = "en";
const UNREADABLE: &str = "unknown";

pub async fn login<P>(call: &Call<P>, row: &method::Model, proof: &Proof) -> Result<Id> {
    let tx = call.tx()?;
    let person = format!("{}\n{}\n{}", row.id, proof.issuer, proof.subject);
    tx.execute(asked(HOLD, &person)).await?;
    if let Some(known) = linked(call, row, proof).await? {
        return Ok(known);
    }
    let login = fitting(proof.username.as_deref()).ok_or_else(|| nameless(call, row, proof))?;
    if tx.query_one(asked(TAKEN, &login)).await?.is_some() {
        return Err(taken(&login));
    }
    let (account, level) = home(call, row).await?;
    let now = call.require::<dyn Clock>()?.now();
    let new = NewPrincipal {
        account,
        login: login.clone(),
        level,
        role: ROLE.to_owned(),
        lang: LANG.to_owned(),
    };
    let created = call
        .require::<dyn PrincipalSource>()?
        .create(new, now, tx)
        .await
        .map_err(|error| {
            if repeated(&error) {
                taken(&login).source(error)
            } else {
                error
            }
        })?;
    identity::Entity::insert(identity::ActiveModel {
        id: Set(Id::generate().to_string()),
        method_id: Set(row.id.clone()),
        principal_id: Set(created.id.to_string()),
        issuer: Set(proof.issuer.clone()),
        subject: Set(proof.subject.clone()),
        label: Set(proof.label.clone()),
        created_at: Set(now),
    })
    .exec(tx)
    .await
    .map_err(KeelError::from)
    .map_err(|error| {
        if repeated(&error) {
            flow().source(error)
        } else {
            error
        }
    })?;
    principal_created(call, created.id, &created.login, created.account_id)?;
    Ok(created.id)
}

async fn home<P>(call: &Call<P>, row: &method::Model) -> Result<(Id, Level)> {
    let wanted = row.new_account_id.as_deref();
    let account = match wanted.and_then(|account| account.parse().ok()) {
        Some(account) => {
            call.require::<dyn AccountSource>()?
                .by_id(account, call.tx()?)
                .await?
        }
        None => None,
    };
    let level: Option<Level> = row
        .new_level
        .as_deref()
        .and_then(|level| level.parse().ok());
    if let (Some(account), Some(level)) = (&account, level)
        && (Level::User..=Level::Admin).contains(&level)
        && level_fits(level, &account.kind)
    {
        return Ok((account.id, level));
    }
    let kind = account
        .as_ref()
        .map_or(UNREADABLE, |account| account.kind.as_str());
    let level = row.new_level.as_deref().unwrap_or(UNREADABLE);
    tracing::warn!(
        request_id = call.request_id(),
        method = row.id.as_str(),
        account = wanted.unwrap_or(UNREADABLE),
        found = account.is_some(),
        kind,
        level,
        "no login can be created in the account a sign-in method names"
    );
    Err(KeelError::conflict("auth.error.level_account")
        .param("level", level)
        .param("kind", kind))
}

fn fitting(username: Option<&str>) -> Option<String> {
    let login = username
        .filter(|name| (1..=LOGIN_CAP).contains(&name.len()))?
        .to_ascii_lowercase();
    let plain = login
        .bytes()
        .all(|sign| matches!(sign, b'a'..=b'z' | b'0'..=b'9' | b'.' | b'_' | b'@' | b'+' | b'-'));
    let reserved = RESERVED.contains(&login.as_str())
        || RESERVED_PREFIXES
            .iter()
            .any(|prefix| login.starts_with(prefix));
    (plain && !reserved).then_some(login)
}

fn nameless<P>(call: &Call<P>, row: &method::Model, proof: &Proof) -> KeelError {
    let told: Option<String> = proof
        .username
        .as_deref()
        .map(|name| name.chars().take(LOGIN_CAP).collect());
    tracing::warn!(
        request_id = call.request_id(),
        method = row.id.as_str(),
        ?told,
        "the user name an outside service tells cannot be a login"
    );
    KeelError::conflict("auth.error.login_name").param("name", name_of(row))
}

fn taken(login: &str) -> KeelError {
    KeelError::conflict("auth.error.login_taken").param("login", login)
}

fn repeated(error: &KeelError) -> bool {
    Error::source(error)
        .and_then(|source| source.downcast_ref::<DbErr>())
        .and_then(DbErr::sql_err)
        .is_some_and(|broken| matches!(broken, SqlErr::UniqueConstraintViolation(_)))
}

fn asked(sql: &str, value: &str) -> Statement {
    Statement::from_sql_and_values(DbBackend::Postgres, sql, [value.into()])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_user_name_is_a_login_only_when_plain_and_not_a_name_the_installation_uses() {
        let longest = "a".repeat(LOGIN_CAP);
        for (told, login) in [
            ("anna", "anna"),
            ("Anna.B_7+x@Corp-1.example", "anna.b_7+x@corp-1.example"),
            ("owners", "owners"),
            ("peer", "peer"),
            (longest.as_str(), longest.as_str()),
        ] {
            assert_eq!(fitting(Some(told)).as_deref(), Some(login), "{told}");
        }
        let long = "a".repeat(LOGIN_CAP + 1);
        for told in [
            "",
            " ",
            "an na",
            "anna\n",
            "anna\0",
            "anna'",
            "анна",
            "mar\u{212a}",
            "owner",
            "OWNER",
            "Guest",
            "peer-x",
            "Peer-X",
            "plugin-x",
            long.as_str(),
        ] {
            assert_eq!(fitting(Some(told)), None, "{told:?}");
        }
        assert_eq!(fitting(None), None);
    }
}
