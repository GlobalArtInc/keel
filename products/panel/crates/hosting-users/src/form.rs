use std::collections::BTreeMap;
use std::sync::OnceLock;

use keel::prelude::*;
use keel::sdk::serde::Deserializer;
use keel::sdk::system::{LimitSource, PermissionCatalogue, PermissionSource, PrincipalSource};
use keel::types::CallError;

use crate::hints as hint;

pub(crate) const LIMIT_SET: &str = "keel.limit.set";
pub(crate) const GRANT_SET: &str = "auth.grant.set";
pub(crate) const PASSWORD_SET: &str = "auth.password.set";
pub(crate) const ADDRESS_SET: &str = "auth.address.set";
pub(crate) const PRINCIPAL_GET: &str = "keel.principal.get";
pub(crate) const PRINCIPAL_CREATE: &str = "keel.principal.create";
pub(crate) const PASSWORD_REQUIRED: &str = "hosting.user.error.password_required";
pub(crate) const LINKED: &str = "hosting.user.error.linked";
const UNKNOWN_LIMIT: &str = "keel.limit.error.unknown";
const UNKNOWN_PERMISSION: &str = "auth.error.unknown_permission";
const LIMITS_UNKNOWN: &str = "hosting.user.error.limits";
const ANSWER: &str = "hosting.user.error.answer";

pub(crate) const LIMIT_FIELDS: [(&str, &str); 7] = [
    ("sites", "hosting.site.max"),
    ("databases", "hosting.database.max"),
    ("databaseUsers", "hosting.database.user.max"),
    ("ftpAccounts", "hosting.ftp.max"),
    ("mailDomains", "hosting.mail.domain.max"),
    ("mailboxes", "hosting.mail.mailbox.max"),
    ("dnsZones", "dns.zones"),
];

pub(crate) const CERTIFICATES: (&str, &str) = ("certificates", "hosting.certificate.manage");
pub(crate) const API_TOKENS: (&str, &str) = ("apiTokens", "auth.token.manage");

pub(crate) type Wanted<T> = (&'static str, &'static str, T);

#[derive(Default)]
pub(crate) struct Offered {
    declared: OnceLock<BTreeMap<String, Option<u64>>>,
    usages: OnceLock<Vec<LimitUsage>>,
}

impl Offered {
    pub(crate) fn fill<'a>(
        &self,
        limits: impl IntoIterator<Item = &'a LimitDef>,
        usages: impl IntoIterator<Item = &'a LimitUsage>,
    ) {
        let declared = limits
            .into_iter()
            .filter(|limit| {
                LIMIT_FIELDS
                    .iter()
                    .any(|(_, offered)| *offered == limit.key())
            })
            .map(|limit| (limit.key().to_owned(), limit.default_value()))
            .collect();
        let usages = usages
            .into_iter()
            .filter(|usage| {
                LIMIT_FIELDS
                    .iter()
                    .any(|(_, offered)| *offered == usage.key())
            })
            .cloned()
            .collect();
        if self.declared.set(declared).is_err() || self.usages.set(usages).is_err() {
            tracing::warn!("the limits of the user form were filled twice; the first set stands");
        }
    }

    fn declared(&self) -> Result<&BTreeMap<String, Option<u64>>> {
        self.declared
            .get()
            .ok_or_else(|| KeelError::unavailable(LIMITS_UNKNOWN))
    }

    pub(crate) fn defaults<P>(&self, call: &Call<P>) -> Result<LimitHints> {
        let declared = self.declared()?;
        let mut hints = Vec::new();
        for (field, key) in LIMIT_FIELDS {
            if let Some(Some(default)) = declared.get(key) {
                hints.push((field, hint::default_of(call, *default)?));
            }
        }
        Ok(LimitHints::of(hints))
    }

    pub(crate) async fn used<P>(&self, call: &Call<P>, account: Id, db: &Db) -> Result<LimitHints> {
        let declared = self.declared()?;
        let usages = self
            .usages
            .get()
            .ok_or_else(|| KeelError::unavailable(LIMITS_UNKNOWN))?;
        let mut hints = Vec::new();
        for (field, key) in LIMIT_FIELDS {
            if !declared.contains_key(key) {
                continue;
            }
            if let Some(usage) = usages.iter().find(|usage| usage.key() == key) {
                hints.push((field, hint::in_use(call, usage.used(account, db).await?)?));
            }
        }
        Ok(LimitHints::of(hints))
    }

    pub(crate) async fn in_force<P>(
        &self,
        call: &Call<P>,
        account: Id,
        db: &Db,
    ) -> Result<Vec<(&'static str, Option<u64>)>> {
        let declared = self.declared()?;
        let source = call.require::<dyn LimitSource>()?;
        let mut values = Vec::new();
        for (field, key) in LIMIT_FIELDS {
            if declared.contains_key(key) {
                values.push((field, source.effective(key, account, db).await?));
            }
        }
        Ok(values)
    }

    pub(crate) async fn apply<P>(
        &self,
        call: &Call<P>,
        account: Id,
        wanted: &[Wanted<Option<Option<u64>>>],
    ) -> Result<()> {
        if wanted.iter().all(|(_, _, wanted)| wanted.is_none()) {
            return Ok(());
        }
        let declared = self.declared()?;
        let source = call.require::<dyn LimitSource>()?;
        for (field, key, wanted) in wanted {
            let Some(wanted) = wanted else {
                continue;
            };
            if !declared.contains_key(*key) {
                if wanted.is_none() {
                    continue;
                }
                return Err(KeelError::validation(UNKNOWN_LIMIT)
                    .field(*field)
                    .param("limit", *key));
            }
            if source.effective(key, account, call.tx()?).await? == *wanted {
                continue;
            }
            let params = match wanted {
                Some(value) => json!({ "account": account, "key": key, "value": value }),
                None => json!({ "account": account, "key": key, "unlimited": true }),
            };
            call.invoke(LIMIT_SET, params)
                .await
                .map_err(|error| onto(error, field))?;
        }
        Ok(())
    }
}

#[derive(Default, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "HostingUserLimits",
    rename_all = "camelCase"
)]
pub(crate) struct LimitValues {
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Option<u64>", extend("x-keel" = json!({ "level": "reseller", "component": "hosting.site" })))]
    sites: Option<Option<u64>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Option<u64>", extend("x-keel" = json!({ "level": "reseller", "component": "hosting.database" })))]
    databases: Option<Option<u64>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Option<u64>", extend("x-keel" = json!({ "level": "reseller", "component": "hosting.database" })))]
    database_users: Option<Option<u64>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Option<u64>", extend("x-keel" = json!({ "level": "reseller", "component": "hosting.ftp" })))]
    ftp_accounts: Option<Option<u64>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Option<u64>", extend("x-keel" = json!({ "level": "reseller", "component": "hosting.mail" })))]
    mail_domains: Option<Option<u64>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Option<u64>", extend("x-keel" = json!({ "level": "reseller", "component": "hosting.mail" })))]
    mailboxes: Option<Option<u64>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Option<u64>", extend("x-keel" = json!({ "level": "reseller", "component": "dns" })))]
    dns_zones: Option<Option<u64>>,
}

impl LimitValues {
    pub(crate) fn of(values: Vec<(&'static str, Option<u64>)>) -> Self {
        let mut limits = Self::default();
        for (field, value) in values {
            let slot = match field {
                "sites" => &mut limits.sites,
                "databases" => &mut limits.databases,
                "databaseUsers" => &mut limits.database_users,
                "ftpAccounts" => &mut limits.ftp_accounts,
                "mailDomains" => &mut limits.mail_domains,
                "mailboxes" => &mut limits.mailboxes,
                _ => &mut limits.dns_zones,
            };
            *slot = Some(value);
        }
        limits
    }
}

#[derive(Default, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "HostingUserLimitHints",
    rename_all = "camelCase"
)]
pub(crate) struct LimitHints {
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(extend("x-keel" = json!({ "level": "reseller", "component": "hosting.site" })))]
    sites_hint: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(extend("x-keel" = json!({ "level": "reseller", "component": "hosting.database" })))]
    databases_hint: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(extend("x-keel" = json!({ "level": "reseller", "component": "hosting.database" })))]
    database_users_hint: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(extend("x-keel" = json!({ "level": "reseller", "component": "hosting.ftp" })))]
    ftp_accounts_hint: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(extend("x-keel" = json!({ "level": "reseller", "component": "hosting.mail" })))]
    mail_domains_hint: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(extend("x-keel" = json!({ "level": "reseller", "component": "hosting.mail" })))]
    mailboxes_hint: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(extend("x-keel" = json!({ "level": "reseller", "component": "dns" })))]
    dns_zones_hint: Option<String>,
}

impl LimitHints {
    fn of(values: Vec<(&'static str, String)>) -> Self {
        let mut hints = Self::default();
        for (field, text) in values {
            let slot = match field {
                "sites" => &mut hints.sites_hint,
                "databases" => &mut hints.databases_hint,
                "databaseUsers" => &mut hints.database_users_hint,
                "ftpAccounts" => &mut hints.ftp_accounts_hint,
                "mailDomains" => &mut hints.mail_domains_hint,
                "mailboxes" => &mut hints.mailboxes_hint,
                _ => &mut hints.dns_zones_hint,
            };
            *slot = Some(text);
        }
        hints
    }
}

pub(crate) fn present<'de, D, T>(
    deserializer: D,
) -> std::result::Result<Option<Option<T>>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(deserializer).map(Some)
}

pub(crate) async fn principal_of<P>(call: &Call<P>, id: Id, db: &Db) -> Result<Principal> {
    let mut principal = call
        .require::<dyn PrincipalSource>()?
        .by_id(id, db)
        .await?
        .ok_or_else(|| KeelError::not_found("keel.error.not_found"))?;
    principal.grants = call
        .require::<dyn PermissionSource>()?
        .grants(id, db)
        .await?;
    Ok(principal)
}

pub(crate) fn holds<P>(call: &Call<P>, principal: &Principal, key: &str) -> Result<bool> {
    Ok(call
        .require::<dyn PermissionCatalogue>()?
        .holds(principal, key))
}

pub(crate) fn by_default<P>(
    call: &Call<P>,
    like: &Principal,
    level: Level,
    key: &str,
) -> Result<bool> {
    let mut fresh = like.clone();
    fresh.level = level;
    fresh.actor = None;
    fresh.grants.clear();
    holds(call, &fresh, key)
}

pub(crate) async fn apply_grants<P>(
    call: &Call<P>,
    target: &Principal,
    wanted: &[Wanted<Option<bool>>],
) -> Result<()> {
    let catalogue = call.require::<dyn PermissionCatalogue>()?;
    for (field, key, wanted) in wanted {
        let Some(wanted) = *wanted else {
            continue;
        };
        if !catalogue.registered(key) {
            if !wanted {
                continue;
            }
            return Err(KeelError::validation(UNKNOWN_PERMISSION)
                .field(*field)
                .param("key", *key));
        }
        if catalogue.holds(target, key) == wanted {
            continue;
        }
        call.invoke(
            GRANT_SET,
            json!({ "principal": target.id, "key": key, "granted": wanted }),
        )
        .await
        .map_err(|error| onto(error, field))?;
    }
    Ok(())
}

pub(crate) fn onto(error: KeelError, field: &str) -> KeelError {
    let mut wire = error.to_call_error();
    if wire.fields.is_empty() {
        return field_error(wire, field);
    }
    for found in &mut wire.fields {
        found.path = field.to_owned();
    }
    KeelError::from(wire)
}

pub(crate) fn renamed(error: KeelError, names: &[(&str, &str)]) -> KeelError {
    let mut wire = error.to_call_error();
    if wire.fields.is_empty() {
        return error;
    }
    for found in &mut wire.fields {
        if let Some((_, to)) = names.iter().find(|(from, _)| *from == found.path) {
            found.path = (*to).to_owned();
        }
    }
    KeelError::from(wire)
}

fn field_error(wire: CallError, field: &str) -> KeelError {
    let mut error = KeelError::with_key(wire.code, wire.key).field(field);
    for (name, value) in wire.params {
        error = error.param(name, value);
    }
    error
}

pub(crate) fn id_in(answer: &Value, field: &str, function: &str) -> Result<Id> {
    answer[field]
        .as_str()
        .and_then(|id| id.parse().ok())
        .ok_or_else(|| {
            KeelError::internal(ANSWER)
                .param("function", function)
                .param("field", field)
        })
}

pub(crate) fn text(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use keel::sdk::limit::Unit;
    use keel::sdk::runtime::{CallBuilder, Services};
    use keel::sdk::sea_orm::DatabaseConnection;
    use keel::sdk::system::Texts;
    use keel::sdk::tokio;
    use keel::types::{ErrorCode, FieldError, Scope, Via};

    use super::*;

    struct Echo;

    impl Texts for Echo {
        fn text(&self, lang: &str, key: &str, params: &Value) -> Option<String> {
            Some(format!("{lang} {key} {params}"))
        }
    }

    fn caller() -> Principal {
        Principal {
            id: Id::generate(),
            login: "reseller".to_owned(),
            level: Level::Reseller,
            account_id: Id::generate(),
            role: "reseller".to_owned(),
            actor: None,
            scope: Scope::Full,
            assistant: None,
            via: Via::Http,
            external_id: None,
            origin: None,
            lang: "ru".to_owned(),
            grants: BTreeMap::new(),
        }
    }

    #[test]
    fn a_refusal_of_a_nested_function_lands_on_the_field_of_the_form() {
        let above = KeelError::validation("keel.limit.error.above_max")
            .field("value")
            .param("max", 5);
        let moved = onto(above, "sites").to_call_error();
        assert_eq!(moved.fields.len(), 1);
        assert_eq!(moved.fields[0].path, "sites");
        assert_eq!(moved.fields[0].params["max"], json!(5));
        let own = onto(KeelError::conflict("keel.limit.error.own_account"), "sites");
        assert_eq!(own.field_path(), Some("sites"));
        assert_eq!(own.key(), "keel.limit.error.own_account");
        let wire = CallError::new(ErrorCode::Validation);
        let mut many = wire;
        many.fields.push(FieldError {
            path: "name".to_owned(),
            code: None,
            key: Some("hosting.user.error.exists".to_owned()),
            params: Default::default(),
        });
        let named = renamed(KeelError::from(many), &[("name", "login")]).to_call_error();
        assert_eq!(named.fields[0].path, "login");
        let plain = renamed(
            KeelError::forbidden("auth.error.not_below"),
            &[("name", "login")],
        );
        assert_eq!(plain.code(), ErrorCode::Forbidden);
        assert_eq!(plain.field_path(), None);
    }

    #[test]
    fn only_the_limits_the_form_offers_are_remembered_as_declared() {
        let offered = Offered::default();
        let limits = [
            LimitDef::new("hosting.site.max", Unit::Count).default(10),
            LimitDef::new("hosting.users", Unit::Count),
            LimitDef::new("dns.record.max", Unit::Count),
        ];
        offered.fill(&limits, []);
        let declared = offered.declared().expect("filled");
        assert_eq!(
            declared
                .iter()
                .map(|(key, default)| (key.as_str(), *default))
                .collect::<Vec<_>>(),
            [("hosting.site.max", Some(10))]
        );
        assert_eq!(
            Offered::default().declared().unwrap_err().key(),
            LIMITS_UNKNOWN
        );
    }

    #[tokio::test(crate = "keel::sdk::tokio")]
    async fn a_limit_with_a_default_says_it_and_a_counted_one_says_its_use_in_the_language_of_the_caller()
     {
        let mut services = Services::new();
        services.provide::<dyn Texts>(Arc::new(Echo));
        let handle = CallBuilder::new(caller(), "req-1")
            .services(Arc::new(services))
            .read(DatabaseConnection::Disconnected);
        let call = handle.call(json!({}));
        let limits = [
            LimitDef::new("hosting.site.max", Unit::Count).default(10),
            LimitDef::new("hosting.database.max", Unit::Count).unlimited(true),
            LimitDef::new("hosting.ftp.max", Unit::Count).default(10),
        ];
        let usages = [
            LimitUsage::counting("hosting.site.max", |_, _| async { Ok(9) }),
            LimitUsage::counting("hosting.database.max", |_, _| async { Ok(0) }),
        ];
        let offered = Offered::default();
        offered.fill(&limits, &usages);

        let defaults = offered.defaults(&call).expect("the defaults are worded");
        assert_eq!(
            defaults.sites_hint.as_deref(),
            Some("ru hosting.user.hint.default {\"value\":10}")
        );
        assert_eq!(defaults.databases_hint, None);
        assert!(defaults.ftp_accounts_hint.is_some());
        assert_eq!(defaults.mailboxes_hint, None);

        let db = Db::from_connection(DatabaseConnection::Disconnected);
        let used = offered
            .used(&call, Id::generate(), &db)
            .await
            .expect("the use is worded");
        assert_eq!(
            used.sites_hint.as_deref(),
            Some("ru hosting.user.hint.inUse {\"count\":9}")
        );
        assert_eq!(
            used.databases_hint.as_deref(),
            Some("ru hosting.user.hint.inUse {\"count\":0}")
        );
        assert_eq!(used.ftp_accounts_hint, None);
    }
}
