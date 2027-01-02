pub mod functions;

use keel_sdk::chrono::{DateTime, Duration, Utc};
use keel_sdk::sea_orm::sea_query::Expr;
use keel_sdk::sea_orm::{ActiveModelTrait, ColumnTrait, EntityTrait, QueryFilter, Set};
use keel_sdk::system::PrincipalSource;
use keel_sdk::types::Level;
use keel_sdk::{Db, Id, KeelError, Result, Secret};

use super::entity::{login_key, token};
use super::password::{hex, random_bytes};
use super::retire::{Lineage, parsed};
use super::{session, token as tokens};

pub const KEY_PREFIX: &str = "kok_";
pub const MAX_TTL_SECONDS: u32 = 300;
pub const LOGIN_PATH: &str = "/login";
const KEY_LEN: usize = 32;

pub fn generate() -> Result<Secret> {
    Ok(Secret::new(format!(
        "{KEY_PREFIX}{}",
        hex(&random_bytes(KEY_LEN)?)
    )))
}

pub fn hash(key: &str) -> String {
    session::hash(key)
}

pub fn url_of(key: &str) -> String {
    format!("{LOGIN_PATH}?key={key}")
}

pub fn is_local_path(redirect: &str) -> bool {
    let mut chars = redirect.chars();
    chars.next() == Some('/')
        && chars.next() != Some('/')
        && !redirect.contains('\\')
        && !redirect.chars().any(char::is_control)
}

pub struct Issue<'a> {
    pub principal: Id,
    pub issued_by: Id,
    pub link: Option<Id>,
    pub parent: Option<token::Model>,
    pub redirect: &'a str,
    pub ttl: u32,
}

pub async fn issue(db: &Db, issue: Issue<'_>, now: DateTime<Utc>) -> Result<Secret> {
    let key = generate()?;
    let latest = now + Duration::seconds(i64::from(issue.ttl));
    let until = issue.parent.as_ref().and_then(|row| row.expires_at);
    login_key::ActiveModel {
        key_hash: Set(hash(key.expose())),
        principal_id: Set(issue.principal.to_string()),
        issued_by: Set(issue.issued_by.to_string()),
        redirect: Set(issue.redirect.to_owned()),
        expires_at: Set(until.map_or(latest, |until| until.min(latest))),
        used_at: Set(None),
        created_at: Set(now),
        link_principal_id: Set(issue.link.map(|link| link.to_string())),
        parent_token_id: Set(issue.parent.map(|row| row.id)),
    }
    .insert(db)
    .await?;
    Ok(key)
}

pub async fn redeem(
    db: &Db,
    key_hash: &str,
    now: DateTime<Utc>,
) -> Result<Option<(login_key::Model, Lineage)>> {
    let Some(key) = login_key::Entity::find_by_id(key_hash).one(db).await? else {
        return Ok(None);
    };
    let until = match key.parent_token_id.as_deref() {
        None => None,
        Some(parent) => match tokens::hold(db, parent, now).await? {
            Some(parent) => parent.expires_at,
            None => return Ok(None),
        },
    };
    let mut rows = login_key::Entity::update_many()
        .col_expr(login_key::Column::UsedAt, Expr::value(now))
        .filter(login_key::Column::KeyHash.eq(key_hash))
        .filter(login_key::Column::UsedAt.is_null())
        .filter(login_key::Column::ExpiresAt.gt(now))
        .exec_with_returning(db)
        .await?;
    Ok(rows.pop().map(|row| {
        let lineage = Lineage {
            link: parsed(row.link_principal_id.as_deref()),
            token: row.parent_token_id.clone(),
            until,
        };
        (row, lineage)
    }))
}

pub fn principal_id(row: &login_key::Model) -> Result<Id> {
    row.principal_id.parse().map_err(|_| {
        KeelError::internal("auth.error.key_principal")
            .param("principal", row.principal_id.as_str())
    })
}

pub fn issued_by(row: &login_key::Model) -> Result<Id> {
    row.issued_by.parse().map_err(|_| {
        KeelError::internal("auth.error.key_issuer").param("issuer", row.issued_by.as_str())
    })
}

pub async fn issuer_level(
    principals: &dyn PrincipalSource,
    issuer: Id,
    db: &Db,
) -> Result<Option<Level>> {
    if issuer == Id::ROOT_ACCOUNT {
        return Ok(Some(Level::Owner));
    }
    let principal = principals.by_id(issuer, db).await?;
    Ok(principal.map(|principal| principal.level))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_is_the_prefix_and_thirty_two_random_bytes_as_hex_placed_in_the_login_url() {
        let key = generate().expect("entropy");
        let text = key.expose();
        assert!(text.starts_with(KEY_PREFIX), "{text}");
        assert_eq!(text.len(), KEY_PREFIX.len() + KEY_LEN * 2);
        assert!(
            text[KEY_PREFIX.len()..]
                .bytes()
                .all(|b| b.is_ascii_hexdigit())
        );
        assert_eq!(hash(text).len(), 64);
        assert_ne!(hash(text), text);
        assert_eq!(url_of(text), format!("/login?key={text}"));
        assert_eq!(MAX_TTL_SECONDS, 300);
    }

    #[test]
    fn a_redirect_is_a_path_starting_with_one_slash_without_a_scheme_or_a_backslash() {
        for local in ["/", "/f/dns.zone.list", "/a?b=https://c", "/a#b", "/a b"] {
            assert!(is_local_path(local), "{local}");
        }
        for foreign in [
            "",
            "//evil.example",
            "https://evil.example",
            "evil.example/a",
            "/\\evil.example",
            "/a\\b",
            "/a\nb",
            "\\\\evil",
            "a",
        ] {
            assert!(!is_local_path(foreign), "{foreign}");
        }
    }
}
