use std::sync::{Arc, OnceLock};

use keel_sdk::async_trait::async_trait;
use keel_sdk::chrono::{DateTime, Utc};
use keel_sdk::system::{
    Authenticated, Authenticator, Client, Credential, PermissionCatalogue, PrincipalSource,
};
use keel_sdk::types::{ErrorCode, Scope, Via};
use keel_sdk::{AccountScope, Clock, Db, KeelError, Principal, Result, SettingsSource};

use super::entity::session::Model as SessionRow;
use super::policy::idle_of;
use super::token::Holder;
use super::{assistant, reach, session, su, token};

#[derive(Default)]
pub struct CredentialAuthenticator {
    started: OnceLock<Started>,
}

struct Started {
    clock: Arc<dyn Clock>,
    principals: Arc<dyn PrincipalSource>,
    settings: Arc<dyn SettingsSource>,
    permissions: Arc<dyn PermissionCatalogue>,
}

impl CredentialAuthenticator {
    pub fn attach(
        &self,
        clock: Arc<dyn Clock>,
        principals: Arc<dyn PrincipalSource>,
        settings: Arc<dyn SettingsSource>,
        permissions: Arc<dyn PermissionCatalogue>,
    ) {
        let _ = self.started.set(Started {
            clock,
            principals,
            settings,
            permissions,
        });
    }

    async fn touch(&self, row: &SessionRow, db: &Db, now: DateTime<Utc>) -> Result<()> {
        let started = self.started()?;
        let account = row.account_id.parse().map_err(|_| {
            KeelError::internal("auth.error.session_account")
                .param("account", row.account_id.as_str())
        })?;
        let idle = idle_of(started.settings.as_ref(), account, row.remembered, db).await?;
        session::touch(db, row, now, idle).await
    }

    fn started(&self) -> Result<&Started> {
        self.started
            .get()
            .ok_or_else(|| KeelError::internal("auth.error.not_started"))
    }

    async fn session(&self, secret: &str, db: &Db) -> Result<Authenticated> {
        let started = self.started()?;
        let now = started.clock.now();
        let id_hash = session::hash(secret);
        let Some(row) = session::resolve_standing(db, &id_hash, now).await? else {
            return Err(unauthenticated());
        };
        let principal_id = session::principal_id(&row)?;
        let Some(mut principal) = started.principals.by_id(principal_id, db).await? else {
            return Err(unauthenticated());
        };
        self.touch(&row, db, now).await?;
        principal.via = Via::Http;
        if let Some(delegated) = self.delegated(&row, principal.clone(), db, now).await? {
            principal = delegated;
        }
        Ok(Authenticated {
            principal,
            session: Some(id_hash),
            token: None,
        })
    }

    async fn delegated(
        &self,
        parent: &SessionRow,
        mut actor: Principal,
        db: &Db,
        now: DateTime<Utc>,
    ) -> Result<Option<Principal>> {
        let Some(su_id_hash) = parent.su_id_hash.as_deref() else {
            return Ok(None);
        };
        let Some((child, grants)) = session::resolve_su(db, su_id_hash, now).await? else {
            return Ok(None);
        };
        let started = self.started()?;
        let caller = Principal {
            grants,
            ..actor.clone()
        };
        let entered = reach::enter(
            db,
            &caller,
            &AccountScope::of(&caller),
            started.permissions.as_ref(),
            started.principals.as_ref(),
            session::principal_id(&child)?,
        )
        .await;
        let mut principal = match entered {
            Ok(principal) => principal,
            Err(error) if refuses(&error) => {
                session::end_su(
                    db,
                    &parent.id_hash,
                    su_id_hash,
                    now,
                    session::REASON_SU_REFUSED,
                )
                .await?;
                tracing::warn!(
                    actor = %caller.id,
                    principal = child.principal_id,
                    key = error.key(),
                    "a session under another user no longer stands and is ended"
                );
                return Err(KeelError::forbidden(su::ENDED));
            }
            Err(error) => return Err(error),
        };
        self.touch(&child, db, now).await?;
        actor.via = Via::Su;
        principal.via = Via::Http;
        principal.actor = Some(Box::new(actor));
        Ok(Some(principal))
    }

    async fn token(
        &self,
        secret: &str,
        holder: Holder,
        client: &Client,
        db: &Db,
    ) -> Result<Authenticated> {
        let started = self.started()?;
        let now = started.clock.now();
        let hash = token::hash(secret);
        let Some(row) = token::resolve_standing(db, &hash, holder, now).await? else {
            return Err(unauthenticated());
        };
        if !token::allows(&row.ip_allow.0, client.ip)? {
            return Err(unauthenticated());
        }
        let principal_id = token::principal_id(&row)?;
        let ceiling = token::ceiling(&row)?;
        let mark = match holder {
            Holder::Program => None,
            Holder::Assistant => Some(assistant::scope(&row)?),
        };
        let Some(mut principal) = started.principals.by_id(principal_id, db).await? else {
            return Err(unauthenticated());
        };
        token::touch(db, &row.id, now).await?;
        principal.level = principal.level.min(ceiling);
        principal.scope = mark.map_or_else(|| row.scope.0.into(), Scope::Assistant);
        principal.assistant = mark;
        principal.via = Via::Http;
        Ok(Authenticated {
            principal,
            session: None,
            token: Some(hash),
        })
    }
}

fn refuses(error: &KeelError) -> bool {
    matches!(
        error.code(),
        ErrorCode::Unauthenticated | ErrorCode::Forbidden | ErrorCode::NotFound
    )
}

fn unauthenticated() -> KeelError {
    KeelError::unauthenticated("keel.error.unauthenticated")
}

#[async_trait]
impl Authenticator for CredentialAuthenticator {
    async fn authenticate(
        &self,
        credential: &Credential,
        client: &Client,
        db: &Db,
    ) -> Result<Option<Authenticated>> {
        match credential {
            Credential::Bearer(secret) if token::is_token(secret.expose()) => {
                let secret = secret.expose();
                self.token(secret, Holder::Program, client, db)
                    .await
                    .map(Some)
            }
            Credential::Assistant(secret) if token::is_assistant_token(secret.expose()) => {
                let secret = secret.expose();
                self.token(secret, Holder::Assistant, client, db)
                    .await
                    .map(Some)
            }
            Credential::Session(secret) if session::is_token(secret.expose()) => {
                self.session(secret.expose(), db).await.map(Some)
            }
            Credential::Bearer(_) | Credential::Session(_) | Credential::Assistant(_) => Ok(None),
        }
    }
}
