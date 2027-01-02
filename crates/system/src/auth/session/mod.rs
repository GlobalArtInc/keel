pub mod functions;
pub mod prune;

use std::collections::BTreeMap;

use keel_sdk::chrono::{DateTime, Duration, Utc};
use keel_sdk::sea_orm::sea_query::Expr;
use keel_sdk::sea_orm::{
    ActiveModelTrait, ColumnTrait, Condition, EntityTrait, QueryFilter, Select, Set,
};
use keel_sdk::system::Client;
use keel_sdk::{Db, Id, Principal, Result, Secret};
use sha2::{Digest, Sha256};

use super::entity::session;
use super::grant;
use super::password::{hex, random_bytes};
use super::retire::Lineage;
use super::standing;

pub const TOKEN_PREFIX: &str = "ks_";
pub const KIND_SESSION: &str = "session";
pub const KIND_SU: &str = "su";
pub const REASON_LOGOUT: &str = "logout";
pub const REASON_REPLACED: &str = "replaced";
pub const REASON_SU_EXIT: &str = "su_exit";
pub const REASON_SU_REFUSED: &str = "su_refused";
pub const REASON_REVOKED: &str = "revoked";
pub const REASON_PASSWORD: &str = "password_changed";
pub const REASON_SUSPENDED: &str = "account_suspended";
pub const REASON_METHOD: &str = "method_off";
pub const IDLE_MINUTES: i64 = 30;
pub const ABSOLUTE_HOURS: i64 = 12;
pub const REMEMBER_DAYS: i64 = 30;
pub const REMEMBER_MAX_DAYS: i64 = 90;
const TOKEN_LEN: usize = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Lifetime {
    pub idle: Duration,
    pub absolute: Duration,
    pub remembered: bool,
}

impl Default for Lifetime {
    fn default() -> Self {
        Self {
            idle: Duration::minutes(IDLE_MINUTES),
            absolute: Duration::hours(ABSOLUTE_HOURS),
            remembered: false,
        }
    }
}

pub fn generate() -> Result<Secret> {
    Ok(Secret::new(format!(
        "{TOKEN_PREFIX}{}",
        hex(&random_bytes(TOKEN_LEN)?)
    )))
}

pub fn hash(token: &str) -> String {
    hex(&Sha256::digest(token.as_bytes()))
}

pub fn is_token(value: &str) -> bool {
    value.starts_with(TOKEN_PREFIX)
}

pub async fn open(
    db: &Db,
    principal: &Principal,
    client: &Client,
    now: DateTime<Utc>,
    lifetime: Lifetime,
    lineage: Lineage,
    method: Option<&str>,
) -> Result<Secret> {
    let token = generate()?;
    let latest = now + lifetime.absolute;
    let absolute_until = lineage.until.map_or(latest, |until| until.min(latest));
    session::ActiveModel {
        id_hash: Set(hash(token.expose())),
        principal_id: Set(principal.id.to_string()),
        account_id: Set(principal.account_id.to_string()),
        actor_principal_id: Set(None),
        kind: Set(KIND_SESSION.to_owned()),
        ip: Set(client.ip.map(|ip| ip.to_string())),
        user_agent: Set(client.user_agent.clone()),
        created_at: Set(now),
        idle_until: Set((now + lifetime.idle).min(absolute_until)),
        absolute_until: Set(absolute_until),
        revoked_at: Set(None),
        reason: Set(None),
        parent_id_hash: Set(None),
        su_id_hash: Set(None),
        link_principal_id: Set(lineage.link.map(|link| link.to_string())),
        method: Set(method.map(str::to_owned)),
        remembered: Set(lifetime.remembered),
        active_at: Set(Some(now)),
        parent_token_id: Set(lineage.token),
    }
    .insert(db)
    .await?;
    Ok(token)
}

pub async fn open_su(
    db: &Db,
    parent: &session::Model,
    target: &Principal,
    actor: Id,
    client: &Client,
    now: DateTime<Utc>,
) -> Result<String> {
    let id_hash = hash(generate()?.expose());
    session::ActiveModel {
        id_hash: Set(id_hash.clone()),
        principal_id: Set(target.id.to_string()),
        account_id: Set(target.account_id.to_string()),
        actor_principal_id: Set(Some(actor.to_string())),
        kind: Set(KIND_SU.to_owned()),
        ip: Set(client.ip.map(|ip| ip.to_string())),
        user_agent: Set(client.user_agent.clone()),
        created_at: Set(now),
        idle_until: Set(parent.idle_until),
        absolute_until: Set(parent.absolute_until),
        revoked_at: Set(None),
        reason: Set(None),
        parent_id_hash: Set(Some(parent.id_hash.clone())),
        su_id_hash: Set(None),
        link_principal_id: Set(parent.link_principal_id.clone()),
        method: Set(parent.method.clone()),
        remembered: Set(parent.remembered),
        active_at: Set(Some(now)),
        parent_token_id: Set(parent.parent_token_id.clone()),
    }
    .insert(db)
    .await?;
    delegate(db, &parent.id_hash, Some(&id_hash)).await?;
    Ok(id_hash)
}

pub async fn delegate(db: &Db, id_hash: &str, su_id_hash: Option<&str>) -> Result<()> {
    session::Entity::update_many()
        .col_expr(session::Column::SuIdHash, Expr::value(su_id_hash))
        .filter(session::Column::IdHash.eq(id_hash))
        .exec(db)
        .await?;
    Ok(())
}

pub async fn end_su(
    db: &Db,
    parent: &str,
    child: &str,
    now: DateTime<Utc>,
    reason: &str,
) -> Result<()> {
    revoke(db, child, now, reason).await?;
    session::Entity::update_many()
        .col_expr(session::Column::SuIdHash, Expr::value(None::<String>))
        .filter(session::Column::IdHash.eq(parent))
        .filter(session::Column::SuIdHash.eq(child))
        .exec(db)
        .await?;
    Ok(())
}

pub async fn row(db: &Db, id_hash: &str) -> Result<Option<session::Model>> {
    Ok(session::Entity::find_by_id(id_hash).one(db).await?)
}

fn live(id_hash: &str, now: DateTime<Utc>) -> Select<session::Entity> {
    session::Entity::find_by_id(id_hash)
        .filter(session::Column::RevokedAt.is_null())
        .filter(session::Column::IdleUntil.gt(now))
        .filter(session::Column::AbsoluteUntil.gt(now))
}

pub async fn resolve_su(
    db: &Db,
    id_hash: &str,
    now: DateTime<Utc>,
) -> Result<Option<(session::Model, BTreeMap<String, bool>)>> {
    let found = live(id_hash, now)
        .find_with_linked(session::GrantsOfActor)
        .all(db)
        .await?;
    Ok(found
        .into_iter()
        .next()
        .map(|(child, grants)| (child, grant::by_key(grants))))
}

pub async fn resolve_standing(
    db: &Db,
    id_hash: &str,
    now: DateTime<Utc>,
) -> Result<Option<session::Model>> {
    Ok(live(id_hash, now)
        .filter(standing::session_stands())
        .one(db)
        .await?)
}

pub async fn touch(
    db: &Db,
    row: &session::Model,
    now: DateTime<Utc>,
    idle: Duration,
) -> Result<()> {
    let idle_until = (now + idle).min(row.absolute_until);
    session::Entity::update_many()
        .col_expr(session::Column::IdleUntil, Expr::value(idle_until))
        .col_expr(session::Column::ActiveAt, Expr::value(now))
        .filter(session::Column::IdHash.eq(row.id_hash.as_str()))
        .exec(db)
        .await?;
    Ok(())
}

pub async fn revoke(db: &Db, id_hash: &str, now: DateTime<Utc>, reason: &str) -> Result<bool> {
    let updated = session::Entity::update_many()
        .col_expr(session::Column::RevokedAt, Expr::value(now))
        .col_expr(session::Column::Reason, Expr::value(reason))
        .filter(session::Column::IdHash.eq(id_hash))
        .filter(session::Column::RevokedAt.is_null())
        .exec(db)
        .await?;
    session::Entity::update_many()
        .col_expr(session::Column::RevokedAt, Expr::value(now))
        .col_expr(session::Column::Reason, Expr::value(reason))
        .filter(session::Column::ParentIdHash.eq(id_hash))
        .filter(session::Column::RevokedAt.is_null())
        .exec(db)
        .await?;
    Ok(updated.rows_affected > 0)
}

pub async fn revoke_held(
    db: &Db,
    principal: Id,
    now: DateTime<Utc>,
    reason: &str,
    keep: Option<&str>,
) -> Result<u64> {
    let principal = principal.to_string();
    let mut held = session::Entity::update_many()
        .col_expr(session::Column::RevokedAt, Expr::value(now))
        .col_expr(session::Column::Reason, Expr::value(reason))
        .filter(session::Column::RevokedAt.is_null())
        .filter(
            Condition::any()
                .add(session::Column::PrincipalId.eq(principal.clone()))
                .add(session::Column::ActorPrincipalId.eq(principal)),
        );
    if let Some(keep) = keep {
        held = held.filter(session::Column::IdHash.ne(keep)).filter(
            Condition::any()
                .add(session::Column::ParentIdHash.is_null())
                .add(session::Column::ParentIdHash.ne(keep)),
        );
    }
    Ok(held.exec(db).await?.rows_affected)
}

pub fn principal_id(row: &session::Model) -> Result<Id> {
    row.principal_id.parse().map_err(|_| {
        keel_sdk::KeelError::internal("auth.error.session_principal")
            .param("principal", row.principal_id.as_str())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_token_is_the_prefix_and_thirty_two_random_bytes_as_hex_and_only_its_hash_is_kept() {
        let token = generate().expect("entropy");
        let text = token.expose();
        assert!(is_token(text));
        assert_eq!(text.len(), TOKEN_PREFIX.len() + TOKEN_LEN * 2);
        assert!(
            text[TOKEN_PREFIX.len()..]
                .bytes()
                .all(|b| b.is_ascii_hexdigit())
        );
        let digest = hash(text);
        assert_eq!(digest.len(), 64);
        assert!(!digest.contains(TOKEN_PREFIX));
        assert_ne!(hash(generate().expect("entropy").expose()), digest);
        assert!(!is_token("kat_abc"));
    }
}
