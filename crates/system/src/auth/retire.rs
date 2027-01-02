use keel_sdk::chrono::{DateTime, Utc};
use keel_sdk::sea_orm::sea_query::{Expr, PgFunc, SimpleExpr};
use keel_sdk::sea_orm::{
    ColumnTrait, Condition, ConnectionTrait, DbBackend, EntityTrait, QueryFilter, QuerySelect,
    Statement,
};
use keel_sdk::system::{CallExt, PeerReach};
use keel_sdk::types::Via;
use keel_sdk::{Call, Clock, Db, Id, KeelError, Result};

use super::entity::{
    identity, login_challenge, login_key, mail_token, passkey, password, session, token,
};
use super::password::hold as hold_password;
use super::session::REASON_REVOKED;
use super::token::{hold as hold_token, resolve as live_token};

const MINT: &str = "SELECT pg_advisory_xact_lock_shared(hashtextextended('auth_link:' || $1, 0))";
const RETIRE: &str = "SELECT pg_advisory_xact_lock(hashtextextended('auth_link:' || $1, 0))";

pub fn parsed(link: Option<&str>) -> Option<Id> {
    link.and_then(|link| link.parse().ok())
}

async fn lock(db: &Db, sql: &str, link: Id) -> Result<()> {
    db.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        sql,
        [link.to_string().into()],
    ))
    .await?;
    Ok(())
}

pub async fn lineage<P>(call: &Call<P>) -> Result<Option<Id>> {
    let principal = call.principal();
    let token = call.client().and_then(|client| client.token.as_deref());
    let tx = call.tx()?;
    let (link, live) = match principal.via {
        Via::Peer(peer) => {
            let link = principal
                .actor
                .as_deref()
                .map_or(principal.id, |actor| actor.id);
            lock(tx, MINT, link).await?;
            let live = match token {
                Some(token) => {
                    call.require::<dyn PeerReach>()?
                        .holds(peer, token, tx)
                        .await?
                }
                None => false,
            };
            (link, live)
        }
        _ => {
            let Some(token) = token else {
                return Ok(None);
            };
            let minted = token::Entity::find()
                .filter(token::Column::TokenHash.eq(token))
                .one(tx)
                .await?
                .and_then(|row| parsed(row.link_principal_id.as_deref()));
            let Some(link) = minted else {
                return Ok(None);
            };
            lock(tx, MINT, link).await?;
            let now = call.require::<dyn Clock>()?.now();
            (link, live_token(tx, token, now).await?.is_some())
        }
    };
    if live { Ok(Some(link)) } else { Err(gone()) }
}

fn gone() -> KeelError {
    KeelError::unauthenticated("keel.error.unauthenticated")
}

#[derive(Default)]
pub struct Lineage {
    pub link: Option<Id>,
    pub token: Option<String>,
    pub until: Option<DateTime<Utc>>,
}

#[derive(Default)]
pub struct Origin {
    pub method: Option<String>,
    pub signed_in: Option<String>,
    pub parent: Option<token::Model>,
}

async fn parent<P>(call: &Call<P>) -> Result<Option<token::Model>> {
    let Some(token) = call.client().and_then(|client| client.token.as_deref()) else {
        return Ok(None);
    };
    let now = call.require::<dyn Clock>()?.now();
    let held = token::Entity::find()
        .filter(token::Column::TokenHash.eq(token))
        .lock_shared()
        .one(call.tx()?)
        .await?;
    match held {
        Some(row) if row.revoked_at.is_none() && row.expires_at.is_none_or(|at| at > now) => {
            Ok(Some(row))
        }
        None if matches!(call.principal().via, Via::Peer(_)) => Ok(None),
        _ => Err(gone()),
    }
}

pub async fn origin<P>(call: &Call<P>) -> Result<Origin> {
    let Some(client) = call.client() else {
        return Ok(Origin::default());
    };
    if let Some(id_hash) = client.session.as_deref() {
        return session::Entity::find_by_id(id_hash)
            .lock_shared()
            .one(call.tx()?)
            .await?
            .filter(|row| row.revoked_at.is_none())
            .map(|row| Origin {
                method: row.method,
                signed_in: Some(row.principal_id),
                parent: None,
            })
            .ok_or_else(gone);
    }
    Ok(match parent(call).await? {
        Some(row) => Origin {
            method: row.method.clone(),
            signed_in: row.signed_in_id.clone(),
            parent: Some(row),
        },
        None => Origin::default(),
    })
}

pub async fn inherited<P>(call: &Call<P>) -> Result<Lineage> {
    let link = lineage(call).await?;
    let Some(id_hash) = call.client().and_then(|client| client.session.as_deref()) else {
        let parent = parent(call).await?;
        return Ok(Lineage {
            link,
            until: parent.as_ref().and_then(|row| row.expires_at),
            token: parent.map(|row| row.id),
        });
    };
    let tx = call.tx()?;
    let opened = session::Entity::find_by_id(id_hash)
        .one(tx)
        .await?
        .filter(|row| row.revoked_at.is_none())
        .ok_or_else(gone)?;
    let Some(token) = opened.parent_token_id else {
        return Ok(Lineage {
            link,
            ..Lineage::default()
        });
    };
    let now = call.require::<dyn Clock>()?.now();
    hold_token(tx, &token, now).await?.ok_or_else(gone)?;
    Ok(Lineage {
        link,
        token: Some(token),
        until: Some(opened.absolute_until),
    })
}

fn issued_by(column: impl ColumnTrait, tokens: &[String]) -> SimpleExpr {
    column.into_expr().eq(PgFunc::any(tokens.to_vec()))
}

pub async fn descendants(db: &Db, tokens: Vec<String>, now: DateTime<Utc>) -> Result<u64> {
    let mut ended = 0;
    let mut parents = tokens;
    while !parents.is_empty() {
        login_key::Entity::update_many()
            .col_expr(login_key::Column::UsedAt, Expr::value(now))
            .filter(login_key::Column::UsedAt.is_null())
            .filter(issued_by(login_key::Column::ParentTokenId, &parents))
            .exec(db)
            .await?;
        ended += session::Entity::update_many()
            .col_expr(session::Column::RevokedAt, Expr::value(now))
            .col_expr(session::Column::Reason, Expr::value(REASON_REVOKED))
            .filter(session::Column::RevokedAt.is_null())
            .filter(issued_by(session::Column::ParentTokenId, &parents))
            .exec(db)
            .await?
            .rows_affected;
        parents = token::Entity::update_many()
            .col_expr(token::Column::RevokedAt, Expr::value(now))
            .filter(token::Column::RevokedAt.is_null())
            .filter(issued_by(token::Column::ParentTokenId, &parents))
            .exec_with_returning(db)
            .await?
            .into_iter()
            .map(|row| row.id)
            .collect();
        ended += parents.len() as u64;
    }
    Ok(ended)
}

pub async fn credentials(db: &Db, principal: Id, now: DateTime<Utc>) -> Result<()> {
    hold_password(db, principal).await?;
    lock(db, RETIRE, principal).await?;
    let id = principal.to_string();
    identity::Entity::delete_many()
        .filter(identity::Column::PrincipalId.eq(id.as_str()))
        .exec(db)
        .await?;
    passkey::Entity::delete_many()
        .filter(passkey::Column::PrincipalId.eq(id.as_str()))
        .exec(db)
        .await?;
    let revoked = token::Entity::update_many()
        .col_expr(token::Column::RevokedAt, Expr::value(now))
        .filter(
            Condition::any()
                .add(token::Column::PrincipalId.eq(id.as_str()))
                .add(token::Column::LinkPrincipalId.eq(id.as_str())),
        )
        .filter(token::Column::RevokedAt.is_null())
        .exec_with_returning(db)
        .await?;
    let revoked = revoked.into_iter().map(|row| row.id).collect();
    descendants(db, revoked, now).await?;
    login_key::Entity::update_many()
        .col_expr(login_key::Column::UsedAt, Expr::value(now))
        .filter(login_key::Column::UsedAt.is_null())
        .filter(
            Condition::any()
                .add(login_key::Column::PrincipalId.eq(id.as_str()))
                .add(login_key::Column::IssuedBy.eq(id.as_str()))
                .add(login_key::Column::LinkPrincipalId.eq(id.as_str())),
        )
        .exec(db)
        .await?;
    session::Entity::update_many()
        .col_expr(session::Column::RevokedAt, Expr::value(now))
        .col_expr(session::Column::Reason, Expr::value(REASON_REVOKED))
        .filter(session::Column::RevokedAt.is_null())
        .filter(
            Condition::any()
                .add(session::Column::PrincipalId.eq(id.as_str()))
                .add(session::Column::ActorPrincipalId.eq(id.as_str()))
                .add(session::Column::LinkPrincipalId.eq(id.as_str())),
        )
        .exec(db)
        .await?;
    login_challenge::Entity::update_many()
        .col_expr(login_challenge::Column::UsedAt, Expr::value(now))
        .filter(login_challenge::Column::PrincipalId.eq(id.as_str()))
        .filter(login_challenge::Column::UsedAt.is_null())
        .exec(db)
        .await?;
    mail_token::Entity::update_many()
        .col_expr(mail_token::Column::UsedAt, Expr::value(now))
        .filter(mail_token::Column::PrincipalId.eq(id.as_str()))
        .filter(mail_token::Column::UsedAt.is_null())
        .exec(db)
        .await?;
    password::Entity::delete_many()
        .filter(password::Column::PrincipalId.eq(id.as_str()))
        .exec(db)
        .await?;
    Ok(())
}
