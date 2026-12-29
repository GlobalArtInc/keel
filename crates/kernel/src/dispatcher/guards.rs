use std::collections::BTreeMap;

use keel_sdk::runtime::{Db, Ownership, PermissionDef};
use keel_sdk::system::{PermissionCatalogue, Texts};
use keel_sdk::{AccountScope, ComponentDef, FunctionDef, KeelError};
use keel_types::descriptor::KeelAttrs;
use keel_types::{Access, AssistantRight, Id, Level, Mode, Principal, Scope, Via};
use sea_orm::{ConnectionTrait, DbBackend, Statement, Value as DbValue};
use serde_json::Value;

use crate::assistant;
use crate::registry::Registry;

#[derive(Clone, Copy, Debug)]
pub(crate) struct Terms {
    pub(crate) mode: Mode,
    pub(crate) right: Option<AssistantRight>,
    pub(crate) step: bool,
}

impl Terms {
    pub(crate) fn of(def: &FunctionDef) -> Self {
        Self {
            mode: def.mode(),
            right: def.assistant(),
            step: def.is_assistant_step(),
        }
    }
}

pub(crate) const COMPONENT_OFF: &str = "keel.error.component_off";
pub const NOT_INTERNAL: &str = "keel.error.invoke_not_internal";
pub const TOKEN_SCOPE: &str = "keel.error.token_scope";
pub const TOKEN_LEVEL: &str = "keel.error.token_level";
pub const TOKEN_ON_BEHALF: &str = "keel.error.token_on_behalf";
pub const ONE: &str = "keel.error.assistant.one";

pub fn level(access: &Access, principal: &Principal) -> Result<(), KeelError> {
    if principal.level >= access.level {
        return Ok(());
    }
    if principal.level == Level::Guest {
        return Err(KeelError::unauthenticated("keel.error.unauthenticated"));
    }
    Err(KeelError::forbidden("keel.error.level").param("level", access.level.as_str()))
}

pub fn permission(
    registry: &Registry,
    access: &Access,
    principal: &Principal,
) -> Result<(), KeelError> {
    let Some(key) = &access.permission else {
        return Ok(());
    };
    if holds(registry, key, principal) {
        Ok(())
    } else {
        Err(KeelError::forbidden("keel.error.permission").param("permission", key.as_str()))
    }
}

pub(crate) fn component(
    registry: &Registry,
    key: &str,
    principal: &Principal,
) -> Result<(), KeelError> {
    let Some(def) = turned_off(registry, key, principal) else {
        return Ok(());
    };
    let name = registry
        .services()
        .get::<dyn Texts>()
        .and_then(|texts| texts.text(&principal.lang, def.title_key(), &Value::Null))
        .unwrap_or_else(|| def.title_key().to_owned());
    Err(KeelError::forbidden(COMPONENT_OFF)
        .param("component", def.id())
        .param("name", name))
}

pub(crate) fn turned_off<'a>(
    registry: &'a Registry,
    key: &str,
    principal: &Principal,
) -> Option<&'a ComponentDef> {
    if principal.via == Via::Internal || matches!(principal.scope, Scope::Peer(_)) {
        return None;
    }
    registry.components().turned_off(key)
}

pub(crate) fn hidden<'a>(
    registry: &'a Registry,
    principal: &'a Principal,
) -> Option<impl Fn(&KeelAttrs) -> bool + 'a> {
    (!registry.components().all_on()).then_some(move |attrs: &KeelAttrs| {
        attrs
            .component
            .as_deref()
            .is_some_and(|key| turned_off(registry, key, principal).is_some())
    })
}

pub fn internal_only(function: &str) -> KeelError {
    KeelError::forbidden("keel.error.internal_only").param("function", function)
}

pub fn internal(def: &FunctionDef, principal: &Principal) -> Result<(), KeelError> {
    if def.is_internal() && principal.via != Via::Internal {
        return Err(internal_only(def.name()));
    }
    Ok(())
}

pub fn only_internal(def: &FunctionDef) -> Result<(), KeelError> {
    if def.is_internal() {
        return Ok(());
    }
    Err(KeelError::internal(NOT_INTERNAL).param("function", def.name()))
}

pub fn scope(def: &FunctionDef, principal: &Principal) -> Result<(), KeelError> {
    scope_of(def.name(), Terms::of(def), principal)
}

pub(crate) fn scope_of(
    function: &str,
    terms: Terms,
    principal: &Principal,
) -> Result<(), KeelError> {
    if principal.is_assistant() {
        return if within_mark(function, terms, principal) {
            Ok(())
        } else {
            Err(outside_scope(function))
        };
    }
    if !principal.scope.admits(function) {
        return Err(outside_scope(function));
    }
    if terms.mode == Mode::Write && !principal.scope.admits_write() {
        return Err(KeelError::forbidden("keel.error.token_read_only").param("function", function));
    }
    let Scope::Peer(peer) = &principal.scope else {
        return Ok(());
    };
    if principal.level > peer.level {
        return Err(KeelError::forbidden(TOKEN_LEVEL)
            .param("function", function)
            .param("level", principal.level.as_str())
            .param("ceiling", peer.level.as_str()));
    }
    if on_behalf(principal) && !peer.on_behalf {
        return Err(KeelError::forbidden(TOKEN_ON_BEHALF).param("function", function));
    }
    Ok(())
}

fn within_mark(function: &str, terms: Terms, principal: &Principal) -> bool {
    let (Some(mark), None) = (&principal.assistant, &principal.actor) else {
        return false;
    };
    let named = match &principal.scope {
        Scope::Assistant(scope) => scope == mark,
        Scope::Functions(names) => names.iter().any(|name| name == function),
        Scope::Full | Scope::ReadOnly | Scope::Peer(_) => false,
    };
    named
        && (assistant::admits(function, terms.mode, terms.right, mark)
            || (terms.step && assistant::admits_step(function, terms.mode, mark)))
}

pub fn group(def: &FunctionDef, principal: &Principal) -> Result<(), KeelError> {
    if principal.is_assistant() {
        return Err(outside_scope(def.name()));
    }
    Ok(())
}

pub fn one(def: &FunctionDef, principal: &Principal, params: &Value) -> Result<(), KeelError> {
    let several = def
        .key()
        .and_then(|key| params.get(key))
        .and_then(Value::as_array)
        .is_some_and(|ids| ids.len() > 1);
    if several && principal.is_assistant() {
        return Err(KeelError::validation(ONE).param("function", def.name()));
    }
    Ok(())
}

fn outside_scope(function: &str) -> KeelError {
    KeelError::forbidden(TOKEN_SCOPE).param("function", function)
}

fn on_behalf(principal: &Principal) -> bool {
    principal
        .actor
        .as_deref()
        .is_some_and(|actor| matches!(actor.via, Via::Peer(_)))
}

pub fn holds(registry: &Registry, key: &str, principal: &Principal) -> bool {
    held(registry.permissions(), key, principal)
}

fn held(permissions: &BTreeMap<String, PermissionDef>, key: &str, principal: &Principal) -> bool {
    if principal.level >= Level::Admin {
        return true;
    }
    match principal.grants.get(key) {
        Some(granted) => *granted,
        None => permissions
            .get(key)
            .is_some_and(|def| def.defaults.contains(&principal.level)),
    }
}

pub struct RegisteredPermissions {
    permissions: BTreeMap<String, PermissionDef>,
}

impl RegisteredPermissions {
    pub fn new(permissions: BTreeMap<String, PermissionDef>) -> Self {
        Self { permissions }
    }
}

impl PermissionCatalogue for RegisteredPermissions {
    fn registered(&self, key: &str) -> bool {
        self.permissions.contains_key(key)
    }

    fn holds(&self, principal: &Principal, key: &str) -> bool {
        held(&self.permissions, key, principal)
    }
}

pub async fn owned(
    db: &Db,
    scope: &AccountScope,
    def: &FunctionDef,
    params: &Value,
) -> Result<(), KeelError> {
    let Some(key) = def.key() else {
        return Ok(());
    };
    let owned = match def.ownership() {
        Ownership::Owned(owned) => owned,
        Ownership::Unowned => return Ok(()),
        Ownership::Undeclared => {
            return Err(KeelError::internal("keel.error.ownership_undeclared")
                .param("function", def.name()));
        }
    };
    let mut ids = match params.get(key) {
        None | Some(Value::Null) => return Ok(()),
        Some(Value::String(id)) => vec![id.clone()],
        Some(Value::Array(items)) => items
            .iter()
            .map(|item| match item {
                Value::String(id) => Ok(id.clone()),
                _ => Err(not_found()),
            })
            .collect::<Result<Vec<_>, _>>()?,
        Some(_) => return Err(not_found()),
    };
    ids.sort();
    ids.dedup();
    if ids.is_empty() {
        return Ok(());
    }
    let [primary_key] = owned.primary_key.as_slice() else {
        return Err(KeelError::internal("keel.error.owned_composite_key")
            .param("function", def.name())
            .param("table", owned.table.as_str()));
    };
    let placeholders: Vec<String> = (1..=ids.len()).map(|n| format!("${n}")).collect();
    let sql = format!(
        r#"SELECT "{pk}" AS "id", "{account}" AS "account_id" FROM "{table}" WHERE "{pk}" IN ({placeholders})"#,
        pk = primary_key,
        account = owned.account_column,
        table = owned.table,
        placeholders = placeholders.join(", "),
    );
    let rows = db
        .query_all(Statement::from_sql_and_values(
            DbBackend::Postgres,
            sql,
            ids.iter().map(|id| DbValue::from(id.as_str())),
        ))
        .await?;
    if rows.len() != ids.len() {
        return Err(not_found());
    }
    let mut checked = Vec::new();
    for row in rows {
        let account: String = row.try_get("", "account_id")?;
        if checked.contains(&account) {
            continue;
        }
        let id: Id = account.parse().map_err(|_| not_found())?;
        if !scope.includes(db, id).await? {
            return Err(not_found());
        }
        checked.push(account);
    }
    Ok(())
}

fn not_found() -> KeelError {
    KeelError::not_found("keel.error.not_found")
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use keel_types::{ErrorCode, Scope, Via};

    use super::*;

    fn principal(level: Level) -> Principal {
        Principal {
            id: Id::generate(),
            login: "p".into(),
            level,
            account_id: Id::ROOT_ACCOUNT,
            role: "owner".into(),
            actor: None,
            scope: Scope::Full,
            assistant: None,
            via: Via::Http,
            external_id: None,
            origin: None,
            lang: "en".into(),
            grants: BTreeMap::new(),
        }
    }

    fn scope(function: &str, mode: Mode, principal: &Principal) -> Result<(), KeelError> {
        super::scope(&acting(function, mode), principal)
    }

    fn acting(name: &str, mode: Mode) -> FunctionDef {
        keel_sdk::function::<Value, Value>(name)
            .kind(keel_types::Kind::Action)
            .mode(mode)
            .handler(|call: keel_sdk::Call<Value>| async move { Ok(call.params().clone()) })
    }

    fn access(level: Level) -> Access {
        Access {
            level,
            permission: None,
        }
    }

    #[test]
    fn the_scope_guard_refuses_a_function_outside_the_masks_and_a_write_under_read_only() {
        let mut scoped = principal(Level::User);
        scoped.scope = Scope::Functions(vec!["keel.account.list".into(), "svc.*".into()]);
        scope("keel.account.list", Mode::Read, &scoped).unwrap();
        scope("svc.order.create", Mode::Write, &scoped).unwrap();
        let outside = scope("keel.principal.list", Mode::Read, &scoped).unwrap_err();
        assert_eq!(outside.code(), ErrorCode::Forbidden);
        assert_eq!(outside.key(), "keel.error.token_scope");
        assert_eq!(outside.params()["function"], "keel.principal.list");
        let mut read_only = principal(Level::User);
        read_only.scope = Scope::ReadOnly;
        scope("keel.principal.list", Mode::Read, &read_only).unwrap();
        let write = scope("keel.principal.update", Mode::Write, &read_only).unwrap_err();
        assert_eq!(write.code(), ErrorCode::Forbidden);
        assert_eq!(write.key(), "keel.error.token_read_only");
        assert_eq!(write.params()["function"], "keel.principal.update");
        scope(
            "keel.principal.update",
            Mode::Write,
            &principal(Level::User),
        )
        .unwrap();
    }

    fn peer_scope(level: Level, on_behalf: bool) -> Scope {
        Scope::Peer(keel_types::PeerScope {
            functions: vec!["svc.*".into(), "auth.key.issue".into()],
            level,
            on_behalf,
        })
    }

    #[test]
    fn the_scope_guard_enforces_the_masks_the_level_ceiling_and_on_behalf_of_a_peer_token() {
        let link: Id = "01J9A0000000000000000000A1".parse().unwrap();
        let mut direct = principal(Level::Admin);
        direct.scope = peer_scope(Level::Admin, false);
        direct.via = Via::Peer(link);
        scope("svc.dns.zones.open", Mode::Write, &direct).unwrap();
        scope("auth.key.issue", Mode::Write, &direct).unwrap();
        let outside = scope("keel.account.list", Mode::Read, &direct).unwrap_err();
        assert_eq!(outside.code(), ErrorCode::Forbidden);
        assert_eq!(outside.key(), "keel.error.token_scope");

        let mut above = principal(Level::Reseller);
        above.scope = peer_scope(Level::User, true);
        let ceiling = scope("svc.dns.zones.open", Mode::Read, &above).unwrap_err();
        assert_eq!(ceiling.code(), ErrorCode::Forbidden);
        assert_eq!(ceiling.key(), TOKEN_LEVEL);
        assert_eq!(ceiling.params()["level"], "reseller");
        assert_eq!(ceiling.params()["ceiling"], "user");
        assert_eq!(ceiling.params()["function"], "svc.dns.zones.open");

        let mut actor = principal(Level::Admin);
        actor.via = Via::Peer(link);
        let mut customer = principal(Level::User);
        customer.actor = Some(Box::new(actor));
        customer.scope = peer_scope(Level::Admin, false);
        let refused = scope("svc.dns.zones.open", Mode::Write, &customer).unwrap_err();
        assert_eq!(refused.code(), ErrorCode::Forbidden);
        assert_eq!(refused.key(), TOKEN_ON_BEHALF);
        assert_eq!(refused.params()["function"], "svc.dns.zones.open");
        customer.scope = peer_scope(Level::Admin, true);
        scope("svc.dns.zones.open", Mode::Write, &customer).unwrap();

        let mut delegated = principal(Level::User);
        let mut su = principal(Level::Admin);
        su.via = Via::Su;
        delegated.actor = Some(Box::new(su));
        delegated.scope = peer_scope(Level::Admin, false);
        scope("svc.dns.zones.open", Mode::Write, &delegated).unwrap();
    }

    fn assistant(change: bool, remove: bool) -> Principal {
        let mark = keel_types::AssistantScope {
            token: Id::generate(),
            change,
            remove,
        };
        Principal {
            scope: Scope::Assistant(mark),
            assistant: Some(mark),
            ..principal(Level::Owner)
        }
    }

    fn step(module: &str, def: FunctionDef) -> FunctionDef {
        let name = def.name().to_owned();
        let mut registrar = keel_sdk::Registrar::new(module);
        registrar
            .function(def)
            .steps_for_assistants(&[name.as_str()]);
        registrar
            .into_registrations()
            .expect("the module registers")
            .functions
            .remove(0)
    }

    fn given(module: &str, right: AssistantRight, def: FunctionDef) -> FunctionDef {
        let name = def.name().to_owned();
        let mut registrar = keel_sdk::Registrar::new(module);
        registrar
            .function(def)
            .for_assistants(right, &[name.as_str()]);
        registrar
            .into_registrations()
            .expect("the module registers")
            .functions
            .remove(0)
    }

    #[test]
    fn an_assistant_token_needs_a_right_of_its_own_that_the_function_declares_and_its_mode_bears() {
        let token = assistant;
        let reading = token(false, false);
        let open = given("m", AssistantRight::Read, acting("m.e.look", Mode::Read));
        super::scope(&open, &reading).unwrap();
        super::scope(&open, &principal(Level::User)).unwrap();
        let change = given("m", AssistantRight::Change, acting("m.e.edit", Mode::Write));
        let remove = given("m", AssistantRight::Remove, acting("m.e.drop", Mode::Write));
        super::scope(&change, &token(true, false)).unwrap();
        super::scope(&remove, &token(false, true)).unwrap();
        let undeclared = acting("m.e.look", Mode::Read);
        let never = given(
            "cron",
            AssistantRight::Read,
            acting("cron.job.look", Mode::Read),
        );
        let writing = given("m", AssistantRight::Read, acting("m.e.edit", Mode::Write));
        let misread = given("m", AssistantRight::Change, acting("m.e.edit", Mode::Read));
        for (def, caller) in [
            (&undeclared, token(true, true)),
            (&never, token(true, true)),
            (&writing, token(true, true)),
            (&misread, token(true, true)),
            (&change, token(false, true)),
            (&remove, token(true, false)),
        ] {
            let refused = super::scope(def, &caller).unwrap_err();
            assert_eq!(refused.code(), ErrorCode::Forbidden);
            assert_eq!(refused.key(), "keel.error.token_scope");
            assert_eq!(refused.params()["function"], def.name());
        }
        let refused = group(&change, &token(true, true)).unwrap_err();
        assert_eq!(refused.key(), "keel.error.token_scope");
        group(&change, &principal(Level::User)).unwrap();
    }

    #[test]
    fn a_caller_with_a_mark_names_one_object_by_the_key_whatever_its_scope() {
        let keyed = keel_sdk::function::<Value, Value>("m.e.drop")
            .kind(keel_types::Kind::Action)
            .key("ids")
            .handler(|call: keel_sdk::Call<Value>| async move { Ok(call.params().clone()) });
        let several = serde_json::json!({ "ids": ["a", "b"] });
        let token = assistant(false, true);
        let mut inside = token.clone();
        inside.scope = Scope::Functions(vec!["m.e.drop".to_owned()]);
        for caller in [&token, &inside] {
            let refused = one(&keyed, caller, &several).unwrap_err();
            assert_eq!(refused.code(), ErrorCode::Validation);
            assert_eq!(refused.key(), ONE);
            assert_eq!(refused.params()["function"], "m.e.drop");
        }
        for single in [
            serde_json::json!({ "ids": ["a"] }),
            serde_json::json!({ "ids": "a" }),
            serde_json::json!({}),
        ] {
            one(&keyed, &token, &single).unwrap();
        }
        one(&keyed, &principal(Level::User), &several).unwrap();
        one(&acting("m.e.drop", Mode::Write), &token, &several).unwrap();
    }

    #[test]
    fn a_marked_caller_passes_in_its_own_scope_or_one_naming_the_function_and_in_no_other() {
        let run = step("m", acting("m.e.run", Mode::Write));
        let look = step("m", acting("m.e.settled", Mode::Read));
        let within = |caller: &Principal, scope: Scope| Principal {
            scope,
            ..caller.clone()
        };
        let named = |names: &[&str]| {
            Scope::Functions(names.iter().map(|name| (*name).to_owned()).collect())
        };
        let changing = assistant(true, false);
        super::scope(&run, &changing).unwrap();
        super::scope(&run, &assistant(false, true)).unwrap();
        super::scope(&run, &within(&changing, named(&["m.e.other", "m.e.run"]))).unwrap();
        super::scope(&look, &assistant(false, false)).unwrap();
        let change = given("m", AssistantRight::Change, acting("m.e.edit", Mode::Write));
        super::scope(&change, &within(&changing, named(&["m.e.edit"]))).unwrap();

        let internal = acting("m.e.loose", Mode::Write);
        let never = step("cron", acting("cron.job.run", Mode::Write));
        let mut wider = changing.clone();
        wider.assistant = assistant(false, false).assistant;
        let mut unmarked = changing.clone();
        unmarked.assistant = None;
        let mut acted = principal(Level::Owner);
        acted.actor = Some(Box::new(changing.clone()));
        for (def, caller) in [
            (&run, within(&changing, Scope::Full)),
            (&look, within(&changing, Scope::ReadOnly)),
            (&run, within(&changing, peer_scope(Level::Admin, true))),
            (&run, within(&changing, named(&["m.*", "*"]))),
            (&run, within(&changing, named(&["m.e.other"]))),
            (&run, assistant(false, false)),
            (&run, wider),
            (&run, unmarked),
            (&run, acted),
            (&internal, within(&changing, named(&["m.e.loose"]))),
            (&never, within(&changing, named(&["cron.job.run"]))),
            (
                &change,
                within(&assistant(false, true), named(&["m.e.edit"])),
            ),
        ] {
            let refused = super::scope(def, &caller).unwrap_err();
            assert_eq!(refused.code(), ErrorCode::Forbidden, "{caller:?}");
            assert_eq!(refused.key(), TOKEN_SCOPE, "{caller:?}");
            assert_eq!(refused.params()["function"], def.name());
        }
        super::scope(&run, &principal(Level::User)).unwrap();
    }

    #[test]
    fn a_stored_grant_answers_over_the_default_and_admins_hold_every_key() {
        let permissions = BTreeMap::from([(
            "dns.zone.manage".to_owned(),
            PermissionDef {
                key: "dns.zone.manage".into(),
                defaults: vec![Level::Reseller],
            },
        )]);
        let catalogue = RegisteredPermissions::new(permissions.clone());
        let user = principal(Level::User);
        let reseller = principal(Level::Reseller);
        assert!(!held(&permissions, "dns.zone.manage", &user));
        assert!(held(&permissions, "dns.zone.manage", &reseller));
        assert!(!held(&permissions, "dns.zone.unknown", &reseller));
        let mut granted = principal(Level::User);
        granted.grants.insert("dns.zone.manage".into(), true);
        granted.grants.insert("dns.zone.unknown".into(), true);
        assert!(held(&permissions, "dns.zone.manage", &granted));
        assert!(held(&permissions, "dns.zone.unknown", &granted));
        let mut denied = principal(Level::Reseller);
        denied.grants.insert("dns.zone.manage".into(), false);
        assert!(!held(&permissions, "dns.zone.manage", &denied));
        assert!(!catalogue.holds(&denied, "dns.zone.manage"));
        assert!(catalogue.holds(&granted, "dns.zone.manage"));
        assert!(catalogue.registered("dns.zone.manage"));
        assert!(!catalogue.registered("dns.zone.unknown"));
        for level in [Level::Admin, Level::Owner] {
            let mut top = principal(level);
            top.grants.insert("dns.zone.manage".into(), false);
            assert!(held(&permissions, "dns.zone.manage", &top));
            assert!(held(&permissions, "dns.zone.unknown", &top));
            assert!(catalogue.holds(&top, "dns.zone.unknown"));
        }
    }

    #[test]
    fn an_internal_function_admits_a_principal_arriving_internally_alone() {
        let def = keel_sdk::function::<Value, Value>("m.e.raise")
            .kind(keel_types::Kind::Action)
            .internal()
            .handler(|call: keel_sdk::Call<Value>| async move { Ok(call.params().clone()) });
        let mut caller = principal(Level::Owner);
        for via in [Via::Http, Via::Socket, Via::Su, Via::Plugin("x".into())] {
            caller.via = via;
            let error = internal(&def, &caller).unwrap_err();
            assert_eq!(error.code(), ErrorCode::Forbidden);
            assert_eq!(error.key(), "keel.error.internal_only");
            assert_eq!(error.params()["function"], "m.e.raise");
        }
        caller.via = Via::Internal;
        internal(&def, &caller).unwrap();
        let open = keel_sdk::function::<Value, Value>("m.e.list")
            .kind(keel_types::Kind::Action)
            .handler(|call: keel_sdk::Call<Value>| async move { Ok(call.params().clone()) });
        internal(&open, &principal(Level::Guest)).unwrap();
    }

    #[test]
    fn a_guest_below_the_level_is_unauthenticated_and_anyone_else_is_forbidden() {
        assert_eq!(
            level(&access(Level::User), &principal(Level::Guest))
                .unwrap_err()
                .code(),
            ErrorCode::Unauthenticated
        );
        let error = level(&access(Level::Admin), &principal(Level::Reseller)).unwrap_err();
        assert_eq!(error.code(), ErrorCode::Forbidden);
        assert_eq!(error.params()["level"], "admin");
        level(&access(Level::Guest), &principal(Level::Guest)).unwrap();
        level(&access(Level::User), &principal(Level::User)).unwrap();
        level(&access(Level::User), &principal(Level::Owner)).unwrap();
    }
}
