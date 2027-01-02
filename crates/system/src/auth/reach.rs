use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, OnceLock};

use keel_sdk::prelude::*;
use keel_sdk::sea_orm::sea_query::{Condition, LockType};
use keel_sdk::sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder, QuerySelect};
use keel_sdk::system::{
    PasswordMoment, PermissionCatalogue, PrincipalSource, Reach, ReachCaller, SignInReach,
};

use super::entity::{password, principal};
use super::su;

pub(super) const PRINCIPAL_READ: &str = "keel.principal.read";
pub(super) const PASSWORD_SET: &str = "auth.password.set";
pub(super) const PASSWORD_MANAGE: &str = "auth.password.manage";
pub(super) const PASSWORD_OF_ANOTHER: Level = Level::Reseller;
const READ_LEVEL: Level = Level::User;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Standing {
    Unseen,
    NotBelow(Level),
    Below(Id),
}

pub(super) enum Standings {
    Unread(KeelError),
    Seen(BTreeMap<Id, Standing>),
}

pub(super) async fn standings(
    db: &Db,
    caller: &Principal,
    scope: &AccountScope,
    permissions: &dyn PermissionCatalogue,
    ids: &[Id],
) -> Result<Standings> {
    if let Some(refusal) = read_refusal(caller, permissions) {
        return Ok(Standings::Unread(refusal));
    }
    let mut seen: BTreeMap<Id, Standing> = ids.iter().map(|id| (*id, Standing::Unseen)).collect();
    if seen.is_empty() {
        return Ok(Standings::Seen(seen));
    }
    let rows = scope
        .apply(principal::Entity::find())
        .filter(principal::Column::Id.is_in(seen.keys().map(ToString::to_string)))
        .all(db)
        .await?;
    for row in rows {
        let (id, standing) = standing_of(&row, caller)?;
        seen.insert(id, standing);
    }
    Ok(Standings::Seen(seen))
}

fn standing_of(row: &principal::Model, caller: &Principal) -> Result<(Id, Standing)> {
    let id: Id = row.id.parse().map_err(|_| {
        KeelError::internal("keel.principal.error.id_unknown").param("id", row.id.as_str())
    })?;
    let level = stored_level(&row.id, &row.level)?;
    if strictly_below(level, caller).is_err() {
        return Ok((id, Standing::NotBelow(level)));
    }
    let account: Id = row.account_id.parse().map_err(|_| {
        KeelError::internal("keel.principal.error.account_unknown")
            .param("id", row.id.as_str())
            .param("account", row.account_id.as_str())
    })?;
    Ok((id, Standing::Below(account)))
}

fn stored_level(id: &str, level: &str) -> Result<Level> {
    level.parse().map_err(|_| {
        KeelError::internal("keel.principal.error.level_unknown")
            .param("id", id)
            .param("level", level)
    })
}

pub(super) async fn page_below(
    db: &Db,
    caller: &Principal,
    scope: &AccountScope,
    permissions: &dyn PermissionCatalogue,
    narrow: Condition,
    limit: u64,
) -> Result<Vec<principal::Model>> {
    if read_refusal(caller, permissions).is_some() {
        return Ok(Vec::new());
    }
    let levels: Vec<&str> = Level::ALL
        .into_iter()
        .filter(|level| strictly_below(*level, caller).is_ok())
        .map(Level::as_str)
        .collect();
    let rows = scope
        .apply(principal::Entity::find())
        .filter(principal::Column::Level.is_in(levels))
        .filter(narrow)
        .order_by_asc(principal::Column::Id)
        .limit(limit)
        .all(db)
        .await?;
    let mut below = Vec::with_capacity(rows.len());
    for row in rows {
        if matches!(standing_of(&row, caller)?.1, Standing::Below(_)) {
            below.push(row);
        }
    }
    Ok(below)
}

pub(super) async fn logins(
    db: &Db,
    caller: &Principal,
    scope: &AccountScope,
    permissions: &dyn PermissionCatalogue,
    ids: &BTreeSet<&str>,
) -> Result<BTreeMap<String, String>> {
    let own = caller.id.to_string();
    let others: Vec<&str> = ids.iter().copied().filter(|id| *id != own).collect();
    let mut known = BTreeMap::from([(own, caller.login.clone())]);
    if others.is_empty() || read_refusal(caller, permissions).is_some() {
        return Ok(known);
    }
    let rows = scope
        .apply(principal::Entity::find())
        .filter(principal::Column::Id.is_in(others))
        .all(db)
        .await?;
    known.extend(rows.into_iter().map(|row| (row.id, row.login)));
    Ok(known)
}

fn read_refusal(caller: &Principal, permissions: &dyn PermissionCatalogue) -> Option<KeelError> {
    if caller.level == Level::Guest {
        return Some(KeelError::unauthenticated("keel.error.unauthenticated"));
    }
    if caller.level < READ_LEVEL {
        return Some(KeelError::forbidden("keel.error.level").param("level", READ_LEVEL.as_str()));
    }
    if !permissions.holds(caller, PRINCIPAL_READ) {
        return Some(
            KeelError::forbidden("keel.error.permission").param("permission", PRINCIPAL_READ),
        );
    }
    None
}

pub(super) async fn below(
    db: &Db,
    caller: &Principal,
    scope: &AccountScope,
    permissions: &dyn PermissionCatalogue,
    target: Id,
) -> Result<Id> {
    match standings(db, caller, scope, permissions, &[target]).await? {
        Standings::Unread(refused) => Err(refused),
        Standings::Seen(seen) => refusal(seen.get(&target).copied(), caller),
    }
}

pub(super) async fn enter(
    db: &Db,
    caller: &Principal,
    scope: &AccountScope,
    permissions: &dyn PermissionCatalogue,
    principals: &dyn PrincipalSource,
    target: Id,
) -> Result<Principal> {
    entrance(caller, permissions)?;
    below(db, caller, scope, permissions, target).await?;
    let entered = principals
        .by_id(target, db)
        .await?
        .ok_or_else(|| KeelError::not_found("keel.error.not_found").field("principal"))?;
    strictly_below(entered.level, caller)?;
    Ok(entered)
}

fn entrance(caller: &Principal, permissions: &dyn PermissionCatalogue) -> Result<()> {
    if caller.level < su::LEVEL {
        return Err(KeelError::forbidden("keel.error.level").param("level", su::LEVEL.as_str()));
    }
    if !permissions.holds(caller, su::PERMISSION) {
        return Err(
            KeelError::forbidden("keel.error.permission").param("permission", su::PERMISSION)
        );
    }
    Ok(())
}

fn refusal(standing: Option<Standing>, caller: &Principal) -> Result<Id> {
    match standing {
        Some(Standing::Below(account)) => Ok(account),
        Some(Standing::NotBelow(level)) => Err(not_below(level, caller)),
        Some(Standing::Unseen) | None => Err(KeelError::not_found("keel.error.not_found")),
    }
}

fn not_below(level: Level, caller: &Principal) -> KeelError {
    KeelError::forbidden("auth.error.not_below")
        .param("level", level.as_str())
        .param("caller", caller.level.as_str())
}

pub(super) fn strictly_below(level: Level, caller: &Principal) -> Result<()> {
    if level >= caller.level {
        return Err(not_below(level, caller));
    }
    Ok(())
}

pub(super) fn password_of_another(caller: &Principal) -> Result<()> {
    if caller.level < PASSWORD_OF_ANOTHER {
        return Err(
            KeelError::forbidden("keel.error.level").param("level", PASSWORD_OF_ANOTHER.as_str())
        );
    }
    Ok(())
}

pub(super) async fn hold(tx: &Db, target: Id) -> Result<()> {
    principal::Entity::find_by_id(target.to_string())
        .lock(LockType::NoKeyUpdate)
        .one(tx)
        .await?;
    Ok(())
}

fn admitted(caller: &Principal, function: &str) -> bool {
    caller.scope.admits(function) && caller.scope.admits_write()
}

fn may_set_password(caller: &Principal, permissions: &dyn PermissionCatalogue) -> bool {
    password_of_another(caller).is_ok()
        && permissions.holds(caller, PASSWORD_MANAGE)
        && admitted(caller, PASSWORD_SET)
}

fn may_enter(caller: ReachCaller<'_>, permissions: &dyn PermissionCatalogue) -> bool {
    let principal = caller.principal();
    entrance(principal, permissions).is_ok()
        && principal.actor.is_none()
        && caller.session()
        && admitted(principal, su::FUNCTION)
}

#[derive(Default)]
pub(super) struct Reaches {
    permissions: OnceLock<Arc<dyn PermissionCatalogue>>,
}

impl Reaches {
    pub(super) fn attach(&self, permissions: Arc<dyn PermissionCatalogue>) {
        let _ = self.permissions.set(permissions);
    }

    fn permissions(&self) -> Result<&dyn PermissionCatalogue> {
        self.permissions
            .get()
            .map(AsRef::as_ref)
            .ok_or_else(|| KeelError::internal("auth.error.not_started"))
    }

    async fn all_below(&self, caller: ReachCaller<'_>, ids: &[Id], db: &Db) -> Result<Vec<Id>> {
        let seen = match standings(
            db,
            caller.principal(),
            caller.scope(),
            self.permissions()?,
            ids,
        )
        .await?
        {
            Standings::Unread(_) => return Ok(Vec::new()),
            Standings::Seen(seen) => seen,
        };
        Ok(seen
            .into_iter()
            .filter(|(_, standing)| matches!(standing, Standing::Below(_)))
            .map(|(id, _)| id)
            .collect())
    }
}

#[async_trait]
impl SignInReach for Reaches {
    async fn reach(
        &self,
        caller: ReachCaller<'_>,
        principals: &[Id],
        db: &Db,
    ) -> Result<BTreeMap<Id, Reach>> {
        let mut answered: BTreeMap<Id, Reach> = principals
            .iter()
            .map(|id| (*id, Reach::default()))
            .collect();
        let permissions = self.permissions()?;
        let password = may_set_password(caller.principal(), permissions);
        let enter = may_enter(caller, permissions);
        if answered.is_empty() || !(password || enter) {
            return Ok(answered);
        }
        for id in self.all_below(caller, principals, db).await? {
            answered.insert(id, Reach { password, enter });
        }
        Ok(answered)
    }

    async fn password_set_at(
        &self,
        caller: ReachCaller<'_>,
        principal: Id,
        db: &Db,
    ) -> Result<Option<PasswordMoment>> {
        if caller.principal().level < PASSWORD_OF_ANOTHER {
            return Ok(None);
        }
        if self.all_below(caller, &[principal], db).await?.is_empty() {
            return Ok(None);
        }
        let set_at = password::Entity::find_by_id(principal.to_string())
            .select_only()
            .column(password::Column::UpdatedAt)
            .into_tuple::<keel_sdk::chrono::DateTime<keel_sdk::chrono::Utc>>()
            .one(db)
            .await?;
        Ok(Some(
            set_at.map_or(PasswordMoment::Never, PasswordMoment::Set),
        ))
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use keel_sdk::types::{Scope, Via};

    use super::*;

    struct Defaults;

    impl PermissionCatalogue for Defaults {
        fn registered(&self, _: &str) -> bool {
            true
        }

        fn holds(&self, principal: &Principal, key: &str) -> bool {
            principal.level >= Level::Admin || principal.grants.get(key).copied().unwrap_or(true)
        }
    }

    fn caller(level: Level, scope: Scope) -> Principal {
        Principal {
            id: Id::generate(),
            login: "caller".into(),
            level,
            account_id: Id::generate(),
            role: "owner".into(),
            actor: None,
            scope,
            assistant: None,
            via: Via::Http,
            external_id: None,
            origin: None,
            lang: "en".into(),
            grants: BTreeMap::new(),
        }
    }

    #[test]
    fn a_password_of_another_needs_the_reseller_level_the_permission_and_a_writing_scope() {
        assert!(may_set_password(
            &caller(Level::Reseller, Scope::Full),
            &Defaults
        ));
        assert!(may_set_password(
            &caller(Level::Admin, Scope::Full),
            &Defaults
        ));
        assert!(!may_set_password(
            &caller(Level::User, Scope::Full),
            &Defaults
        ));
        assert!(!may_set_password(
            &caller(Level::Reseller, Scope::ReadOnly),
            &Defaults
        ));
        assert!(!may_set_password(
            &caller(
                Level::Reseller,
                Scope::Functions(vec!["hosting.*".to_owned()])
            ),
            &Defaults
        ));
        let mut refused = caller(Level::Reseller, Scope::Full);
        refused.grants.insert(PASSWORD_MANAGE.to_owned(), false);
        assert!(!may_set_password(&refused, &Defaults));
    }

    #[test]
    fn setting_a_password_of_another_is_refused_under_the_reseller_level() {
        for level in [Level::Reseller, Level::Admin] {
            assert!(password_of_another(&caller(level, Scope::Full)).is_ok());
        }
        let refused = password_of_another(&caller(Level::User, Scope::Full)).unwrap_err();
        assert_eq!(refused.key(), "keel.error.level");
        assert_eq!(refused.params()["level"], json!("reseller"));
    }

    #[test]
    fn a_level_read_again_passes_only_strictly_below_the_caller() {
        let me = caller(Level::Reseller, Scope::Full);
        assert!(strictly_below(Level::User, &me).is_ok());
        for level in [Level::Reseller, Level::Admin] {
            let refused = strictly_below(level, &me).unwrap_err();
            assert_eq!(refused.key(), "auth.error.not_below");
            assert_eq!(refused.params()["level"], json!(level.as_str()));
        }
    }

    #[test]
    fn reading_principals_is_refused_as_the_dispatcher_refuses_it() {
        assert_eq!(
            read_refusal(&caller(Level::Guest, Scope::Full), &Defaults)
                .map(|error| error.key().to_owned()),
            Some("keel.error.unauthenticated".to_owned())
        );
        assert_eq!(
            read_refusal(&caller(Level::Service, Scope::Full), &Defaults)
                .map(|error| error.key().to_owned()),
            Some("keel.error.level".to_owned())
        );
        let mut unread = caller(Level::Reseller, Scope::Full);
        unread.grants.insert(PRINCIPAL_READ.to_owned(), false);
        assert_eq!(
            read_refusal(&unread, &Defaults).map(|error| error.key().to_owned()),
            Some("keel.error.permission".to_owned())
        );
        assert!(read_refusal(&caller(Level::User, Scope::Full), &Defaults).is_none());
    }

    #[test]
    fn a_standing_turns_into_the_answer_of_the_function() {
        let me = caller(Level::Reseller, Scope::Full);
        let account = Id::generate();
        assert_eq!(
            refusal(Some(Standing::Below(account)), &me).ok(),
            Some(account)
        );
        let above = refusal(Some(Standing::NotBelow(Level::Reseller)), &me).unwrap_err();
        assert_eq!(above.key(), "auth.error.not_below");
        for unseen in [Some(Standing::Unseen), None] {
            assert_eq!(
                refusal(unseen, &me).unwrap_err().key(),
                "keel.error.not_found"
            );
        }
    }

    #[test]
    fn a_stored_level_off_the_ladder_names_the_user_and_the_level() {
        let error = stored_level("01J9K00000000000000000000K", "chief").unwrap_err();
        assert_eq!(error.key(), "keel.principal.error.level_unknown");
        assert_eq!(error.params()["level"], "chief");
        assert_eq!(
            keel_sdk::types::unfilled(
                include_str!("../../../kernel/i18n/en.json"),
                error.key(),
                error.params()
            ),
            Some(Vec::new()),
            "{error:?}"
        );
    }
}
