pub mod api;

mod address;
mod admission;
mod assistant;
mod authenticator;
mod entity;
mod external;
mod functions;
mod grant;
mod ip_rule;
mod key;
mod lifecycle;
mod limits;
mod mail;
mod own;
mod password;
mod policy;
mod reach;
mod reset;
mod retire;
mod session;
mod sever;
mod standing;
mod su;
mod token;
mod totp;

use std::sync::{Arc, OnceLock};

use keel_sdk::prelude::*;
use keel_sdk::schemars::{json_schema, schema_for};
use keel_sdk::system::{
    AddressSource, Authenticator, Caller, PasswordStore, PermissionCatalogue, PermissionSource,
    PrincipalSource, SecondFactorSource, SecretCipher, SignInReach, Texts,
};

use api::{Lockout, LoginMethod, RateLimit};
use authenticator::CredentialAuthenticator;
use external::{External, passkey};
use functions::Local;
use grant::Grants;
use ip_rule::IpRules;
use password::Passwords;
use reset::ResetLimit;
use totp::challenge::Attempts;

pub use address::functions::SET as ADDRESS_SET;
pub use assistant::{
    CREATE as ASSISTANT_CREATE, DEFAULT_DAYS as ASSISTANT_DEFAULT_DAYS,
    DEFAULT_DAYS_WITH_RIGHTS as ASSISTANT_DEFAULT_DAYS_WITH_RIGHTS, LIST as ASSISTANT_LIST,
    MAX_DAYS as ASSISTANT_MAX_DAYS, OPTIONS as ASSISTANT_OPTIONS,
    PERMISSION_MANAGE as ASSISTANT_MANAGE, STATE as ASSISTANT_STATE,
};
pub use key::functions::{
    ERROR_HANDOVER as KEY_HANDOVER_REFUSED, HANDOVER as KEY_HANDOVER, PERMISSION_ISSUE as KEY_ISSUE,
};
pub use key::{KEY_PREFIX as LOGIN_KEY_PREFIX, LOGIN_PATH, MAX_TTL_SECONDS as LOGIN_KEY_MAX_TTL};
pub use limits::{GUEST_PER_MINUTE, LOCKOUT_MINUTES, LOCKOUT_THRESHOLD};
pub use mail::{RESET_PREFIX, SETTING_SHELL_URL};
pub use password::{HASH_PREFIX, MIN_LENGTH as PASSWORD_MIN_LENGTH};
pub use reset::functions::{
    CONFIRM as RESET_CONFIRM, INVITE as PASSWORD_INVITE, REQUEST as RESET_REQUEST,
};
pub use reset::{
    PER_CLIENT as RESET_PER_CLIENT, PER_LOGIN as RESET_PER_LOGIN, REASON_RESET,
    SETTING_MINUTES as SETTING_RESET_MINUTES,
};
pub use session::prune::{DAYS as SESSION_DAYS, JOB_ID as SESSION_PRUNE_JOB};
pub use session::{
    ABSOLUTE_HOURS, IDLE_MINUTES, KIND_SESSION, KIND_SU, REASON_LOGOUT, REASON_PASSWORD,
    REASON_REPLACED, REASON_REVOKED, REASON_SU_EXIT, REASON_SU_REFUSED, REASON_SUSPENDED,
    REMEMBER_DAYS, REMEMBER_MAX_DAYS, TOKEN_PREFIX,
};
pub use standing::INACTIVE as ACCOUNT_INACTIVE;
pub use su::{ENDED as SU_ENDED, PERMISSION as SU};
pub use token::{API_TOKEN_PREFIX, ASSISTANT_TOKEN_PREFIX, PEER_TOKEN_PREFIX};
pub use totp::challenge::{
    LIFETIME_MINUTES as CHALLENGE_MINUTES, MAX_ATTEMPTS as CHALLENGE_ATTEMPTS,
};
pub use totp::code::{
    DIGITS as TOTP_DIGITS, ISSUER as TOTP_ISSUER, RECOVERY_CODE_LEN, RECOVERY_CODES,
    STEP_SECONDS as TOTP_STEP_SECONDS, code as totp_code, decode_secret as decode_totp_secret,
    step_at as totp_step,
};

use grant::{PERMISSION_MANAGE as GRANT_MANAGE, PERMISSION_READ as GRANT_READ};
use session::functions::{PERMISSION_MANAGE as SESSION_MANAGE, PERMISSION_READ as SESSION_READ};
use token::functions::{PERMISSION_MANAGE as TOKEN_MANAGE, PERMISSION_READ as TOKEN_READ};
use totp::functions::PERMISSION_MANAGE as TOTP_MANAGE;

pub use policy::{
    SETTING_LOCKOUT_MINUTES, SETTING_LOCKOUT_THRESHOLD, SETTING_PASSWORD_MIN_LENGTH,
    SETTING_RATE_GUEST_PER_MINUTE, SETTING_SESSION_ABSOLUTE_HOURS, SETTING_SESSION_IDLE_MINUTES,
    SETTING_SESSION_REMEMBER_DAYS, SETTING_SESSION_REMEMBER_MAX_DAYS,
};

static MIGRATIONS: migrator::Migrations =
    migrator::embed!("$CARGO_MANIFEST_DIR/migrations/auth").table("keel_migration_auth");

pub static MODULE: ModuleDef = ModuleDef {
    id: "auth",
    version: env!("CARGO_PKG_VERSION"),
    sdk: VERSION,
    requires: &[],
    migrations: Some(&MIGRATIONS),
    init,
};

pub(crate) struct State {
    methods: OnceLock<Vec<Arc<dyn LoginMethod>>>,
}

impl State {
    fn method(&self, id: &str) -> Option<&Arc<dyn LoginMethod>> {
        self.methods.get()?.iter().find(|method| method.id() == id)
    }
}

fn settings() -> [SettingDef; 10] {
    [
        SettingDef::new(SETTING_PASSWORD_MIN_LENGTH, schema_for!(u32)).default(PASSWORD_MIN_LENGTH),
        SettingDef::new(SETTING_SESSION_IDLE_MINUTES, schema_for!(u32)).default(IDLE_MINUTES),
        SettingDef::new(SETTING_SESSION_ABSOLUTE_HOURS, schema_for!(u32)).default(ABSOLUTE_HOURS),
        SettingDef::new(
            SETTING_SESSION_REMEMBER_DAYS,
            json_schema!({ "type": "integer", "minimum": 0, "maximum": 365 }),
        )
        .default(REMEMBER_DAYS),
        SettingDef::new(
            SETTING_SESSION_REMEMBER_MAX_DAYS,
            json_schema!({ "type": "integer", "minimum": 1, "maximum": 365 }),
        )
        .default(REMEMBER_MAX_DAYS),
        SettingDef::new(SETTING_LOCKOUT_THRESHOLD, schema_for!(u32)).default(LOCKOUT_THRESHOLD),
        SettingDef::new(SETTING_LOCKOUT_MINUTES, schema_for!(u32)).default(LOCKOUT_MINUTES),
        SettingDef::new(SETTING_RATE_GUEST_PER_MINUTE, schema_for!(u32)).default(GUEST_PER_MINUTE),
        SettingDef::new(
            reset::SETTING_MINUTES,
            json_schema!({ "type": "integer", "minimum": 5, "maximum": 1440 }),
        )
        .default(reset::MINUTES),
        SettingDef::new(
            mail::SETTING_SHELL_URL,
            json_schema!({ "type": "string", "maxLength": 512 }),
        )
        .default(""),
    ]
}

fn init(r: &mut Registrar) -> Result<()> {
    let passwords = Arc::new(Passwords::new()?);
    let state = Arc::new(State {
        methods: OnceLock::new(),
    });
    let authenticator = Arc::new(CredentialAuthenticator::default());
    let local: Arc<dyn LoginMethod> = Arc::new(Local::new(passwords.clone()));
    let contributed: Arc<dyn Authenticator> = authenticator.clone();
    let attempts = Arc::new(Attempts::default());
    let rate_limit = Arc::new(RateLimit::new());
    let lockout = Arc::new(Lockout::new());
    let ip_rules = Arc::new(IpRules::default());
    let reset_limit = Arc::new(ResetLimit::default());
    let reaches = Arc::new(reach::Reaches::default());
    let external = Arc::new(External::default());
    let discovery = external.clone();
    let finishing = external.clone();
    let (warmed, linked) = (external.clone(), external.clone());
    r.require::<dyn SecretCipher>()
        .require::<dyn SettingsSource>()
        .require::<dyn PermissionCatalogue>()
        .require::<dyn Caller>()
        .require::<dyn Texts>()
        .provide::<dyn SecondFactorSource>(Arc::new(totp::SecondFactor))
        .provide::<dyn AddressSource>(Arc::new(address::Addresses))
        .provide::<dyn PasswordStore>(passwords.clone())
        .provide::<dyn PermissionSource>(Arc::new(Grants))
        .provide::<dyn SignInReach>(reaches.clone())
        .provide::<RateLimit>(rate_limit.clone())
        .provide::<Lockout>(lockout.clone())
        .contribute(
            AccountLifecycle::new()
                .on_suspend(lifecycle::close_sessions)
                .on_delete(lifecycle::forget),
        )
        .contribute(PrincipalLifecycle::new().on_delete(lifecycle::forget_principals))
        .contribute(session::prune::job())
        .guard(ip_rules.clone())
        .guard(rate_limit)
        .function(functions::password_set(passwords.clone(), lockout.clone()))
        .function(functions::login(state.clone(), lockout.clone()))
        .function(functions::logout())
        .function(functions::unlock(lockout.clone()))
        .function(token::functions::list())
        .function(token::functions::create())
        .function(token::functions::revoke_function())
        .function(assistant::list())
        .function(assistant::create())
        .function(assistant::options())
        .function(assistant::state())
        .function(totp::functions::enroll())
        .function(totp::functions::confirm())
        .function(totp::functions::disable(lockout.clone()))
        .function(totp::functions::verify(attempts, lockout.clone()))
        .function(su::su())
        .function(su::exit())
        .function(key::functions::issue())
        .function(key::functions::handover())
        .function(key::functions::redeem())
        .function(ip_rule::functions::list())
        .function(ip_rule::functions::create(ip_rules.clone()))
        .function(ip_rule::functions::delete(ip_rules))
        .contribute(
            DashboardWidget::list(session::functions::ACTIVE, 5)
                .order(30)
                .screen("auth.session.list")
                .columns(["user", "ip", "lastActivity", "session"])
                .row_action("signout"),
        )
        .function(session::functions::list())
        .function(session::functions::active())
        .function(session::functions::revoke_function())
        .function(grant::functions::list())
        .function(grant::functions::set())
        .function(grant::functions::delete())
        .function(reset::functions::request(reset_limit))
        .function(reset::functions::confirm(passwords.clone()))
        .function(reset::functions::invite())
        .function(address::functions::get())
        .function(address::functions::set(passwords.clone(), lockout.clone()))
        .function(address::functions::verify())
        .function(external::method::list())
        .function(external::method::get())
        .function(external::method::new())
        .function(external::method::offered())
        .function(external::method::create(external.clone()))
        .function(external::method::update(external.clone()))
        .function(external::method::check(external.clone()))
        .function(external::method::enable(external.clone()))
        .function(external::method::disable(external.clone()))
        .function(external::method::delete(external.clone()))
        .function(external::signin::start(external.clone()))
        .function(external::signin::finish(external.clone(), lockout.clone()))
        .before(external::method::CREATE, move |call| {
            external::method::discover(discovery.clone(), call)
        })
        .before(external::signin::FINISH, move |call| {
            external::signin::prove(finishing.clone(), call, false)
        })
        .function(external::identity::overview())
        .function(external::identity::link(
            external.clone(),
            passwords.clone(),
            lockout.clone(),
        ))
        .function(external::identity::confirm(external.clone()))
        .function(external::identity::unlink())
        .before(external::identity::LINK, move |call| {
            external::identity::warm(warmed.clone(), call)
        })
        .before(external::identity::CONFIRM, move |call| {
            external::identity::prove(linked.clone(), call)
        })
        .function(passkey::challenge(external.clone()))
        .function(passkey::verify(external.clone(), lockout.clone()))
        .function(passkey::begin(external.clone(), passwords.clone(), lockout))
        .function(passkey::add(external))
        .function(passkey::delete())
        .permission(reach::PASSWORD_MANAGE, &[Level::User, Level::Reseller])
        .permission(TOKEN_READ, &[Level::User, Level::Reseller])
        .permission(TOKEN_MANAGE, &[Level::User, Level::Reseller])
        .permission(ASSISTANT_MANAGE, &[])
        .permission(TOTP_MANAGE, &[Level::User, Level::Reseller])
        .permission(SU, &[Level::Reseller])
        .permission(KEY_ISSUE, &[Level::Reseller])
        .permission(SESSION_READ, &[Level::User, Level::Reseller])
        .permission(SESSION_MANAGE, &[Level::User, Level::Reseller])
        .permission(GRANT_READ, &[Level::Reseller])
        .permission(GRANT_MANAGE, &[Level::Reseller])
        .menu(
            MenuNode::new("access/users/sessions", "auth.session.list")
                .icon("monitor")
                .order(40)
                .label("auth.session.list.title"),
        )
        .menu(
            MenuNode::new("access/users/tokens", "auth.token.list")
                .icon("key")
                .order(30)
                .label("auth.token.list.title"),
        )
        .menu(
            MenuNode::new("access/users/assistants", "auth.assistant.list")
                .icon("bot")
                .order(35)
                .label("auth.assistant.list.title"),
        )
        .menu(
            MenuNode::new("access/users/methods", "auth.method.list")
                .icon("log-in")
                .order(45)
                .label("auth.method.list.title"),
        )
        .menu(
            MenuNode::new("access/users/ip-rules", "auth.ip_rule.list")
                .icon("shield")
                .order(50)
                .label("auth.ip_rule.list.title"),
        )
        .menu(
            MenuNode::new("access/users/grants", "auth.grant.list")
                .icon("user-cog")
                .order(60)
                .label("auth.grant.list.title"),
        )
        .contribute(local)
        .contribute(contributed)
        .i18n("en", include_str!("../../i18n/auth/en.json"))
        .i18n("ru", include_str!("../../i18n/auth/ru.json"));
    for setting in settings() {
        r.contribute(setting);
    }
    for template in mail::templates() {
        r.contribute(template);
    }
    r.start(move |ctx| async move {
        let clock = ctx.require::<dyn Clock>()?;
        let principals = ctx.require::<dyn PrincipalSource>()?;
        let settings = ctx.require::<dyn SettingsSource>()?;
        passwords.attach(principals.clone(), settings.clone(), clock.clone());
        let permissions = ctx.require::<dyn PermissionCatalogue>()?;
        authenticator.attach(clock, principals, settings, permissions.clone());
        reaches.attach(permissions);
        let methods: Vec<Arc<dyn LoginMethod>> = ctx
            .contributions::<Arc<dyn LoginMethod>>()
            .cloned()
            .collect();
        let _ = state.methods.set(methods);
        Ok(())
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use keel_sdk::MailTemplate;

    use super::*;

    const FUNCTIONS: [&str; 56] = [
        "auth.password.set",
        "auth.login",
        "auth.logout",
        "auth.unlock",
        "auth.token.list",
        "auth.token.create",
        "auth.token.revoke",
        ASSISTANT_LIST,
        ASSISTANT_CREATE,
        ASSISTANT_OPTIONS,
        ASSISTANT_STATE,
        "auth.totp.enroll",
        "auth.totp.confirm",
        "auth.totp.disable",
        "auth.totp.verify",
        "auth.su",
        "auth.su.exit",
        "auth.key.issue",
        KEY_HANDOVER,
        "auth.key.redeem",
        "auth.ip_rule.list",
        "auth.ip_rule.create",
        "auth.ip_rule.delete",
        "auth.session.list",
        "auth.session.active",
        "auth.session.revoke",
        "auth.grant.list",
        "auth.grant.set",
        "auth.grant.delete",
        RESET_REQUEST,
        RESET_CONFIRM,
        PASSWORD_INVITE,
        address::functions::GET,
        ADDRESS_SET,
        address::functions::VERIFY,
        "auth.method.list",
        "auth.method.get",
        "auth.method.new",
        "auth.method.offered",
        "auth.method.create",
        "auth.method.update",
        "auth.method.check",
        "auth.method.enable",
        "auth.method.disable",
        "auth.method.delete",
        "auth.provider.start",
        "auth.provider.finish",
        "auth.identity.overview",
        "auth.identity.link",
        "auth.identity.confirm",
        "auth.identity.unlink",
        "auth.passkey.challenge",
        "auth.passkey.verify",
        "auth.passkey.begin",
        "auth.passkey.add",
        "auth.passkey.delete",
    ];

    #[test]
    fn the_module_registers_its_functions_permission_dictionaries_and_extension_points() {
        let mut registrar = Registrar::new(MODULE.id);
        (MODULE.init)(&mut registrar).expect("init registers");
        let registrations = registrar
            .into_registrations()
            .expect("the registrations are valid");
        let functions: Vec<(&str, Kind, Mode, Level)> = registrations
            .functions
            .iter()
            .map(|def| (def.name(), def.kind(), def.mode(), def.access().level))
            .collect();
        assert_eq!(
            functions,
            [
                ("auth.password.set", Kind::Form, Mode::Write, Level::User),
                ("auth.login", Kind::Form, Mode::Write, Level::Guest),
                ("auth.logout", Kind::Action, Mode::Write, Level::Service),
                ("auth.unlock", Kind::Action, Mode::Write, Level::Admin),
                ("auth.token.list", Kind::List, Mode::Read, Level::User),
                ("auth.token.create", Kind::Form, Mode::Write, Level::User),
                ("auth.token.revoke", Kind::Action, Mode::Write, Level::User),
                (ASSISTANT_LIST, Kind::List, Mode::Read, Level::User),
                (ASSISTANT_CREATE, Kind::Form, Mode::Write, Level::User),
                (ASSISTANT_OPTIONS, Kind::Options, Mode::Read, Level::User),
                (ASSISTANT_STATE, Kind::Get, Mode::Read, Level::User),
                ("auth.totp.enroll", Kind::Action, Mode::Write, Level::User),
                ("auth.totp.confirm", Kind::Form, Mode::Write, Level::User),
                ("auth.totp.disable", Kind::Form, Mode::Write, Level::User),
                ("auth.totp.verify", Kind::Form, Mode::Write, Level::Guest),
                ("auth.su", Kind::Action, Mode::Write, Level::Reseller),
                ("auth.su.exit", Kind::Action, Mode::Write, Level::Service),
                ("auth.key.issue", Kind::Form, Mode::Write, Level::Reseller),
                (KEY_HANDOVER, Kind::Action, Mode::Write, Level::User),
                ("auth.key.redeem", Kind::Form, Mode::Write, Level::Guest),
                ("auth.ip_rule.list", Kind::List, Mode::Read, Level::Admin),
                ("auth.ip_rule.create", Kind::Form, Mode::Write, Level::Admin),
                (
                    "auth.ip_rule.delete",
                    Kind::Action,
                    Mode::Write,
                    Level::Admin
                ),
                ("auth.session.list", Kind::List, Mode::Read, Level::User),
                ("auth.session.active", Kind::List, Mode::Read, Level::User),
                (
                    "auth.session.revoke",
                    Kind::Action,
                    Mode::Write,
                    Level::User
                ),
                ("auth.grant.list", Kind::List, Mode::Read, Level::Reseller),
                ("auth.grant.set", Kind::Form, Mode::Write, Level::Reseller),
                (
                    "auth.grant.delete",
                    Kind::Action,
                    Mode::Write,
                    Level::Reseller
                ),
                (RESET_REQUEST, Kind::Form, Mode::Write, Level::Guest),
                (RESET_CONFIRM, Kind::Form, Mode::Write, Level::Guest),
                (PASSWORD_INVITE, Kind::Action, Mode::Write, Level::Admin),
                (address::functions::GET, Kind::Get, Mode::Read, Level::User),
                (ADDRESS_SET, Kind::Form, Mode::Write, Level::User),
                (
                    address::functions::VERIFY,
                    Kind::Form,
                    Mode::Write,
                    Level::Guest
                ),
                ("auth.method.list", Kind::List, Mode::Read, Level::Admin),
                ("auth.method.get", Kind::Get, Mode::Read, Level::Admin),
                ("auth.method.new", Kind::Get, Mode::Read, Level::Admin),
                ("auth.method.offered", Kind::Get, Mode::Read, Level::Guest),
                ("auth.method.create", Kind::Form, Mode::Write, Level::Admin),
                ("auth.method.update", Kind::Form, Mode::Write, Level::Admin),
                ("auth.method.check", Kind::Action, Mode::Read, Level::Admin),
                (
                    "auth.method.enable",
                    Kind::Action,
                    Mode::Write,
                    Level::Admin
                ),
                (
                    "auth.method.disable",
                    Kind::Action,
                    Mode::Write,
                    Level::Admin
                ),
                (
                    "auth.method.delete",
                    Kind::Action,
                    Mode::Write,
                    Level::Admin
                ),
                (
                    "auth.provider.start",
                    Kind::Action,
                    Mode::Read,
                    Level::Guest,
                ),
                (
                    "auth.provider.finish",
                    Kind::Action,
                    Mode::Write,
                    Level::Guest,
                ),
                ("auth.identity.overview", Kind::Get, Mode::Read, Level::User),
                ("auth.identity.link", Kind::Action, Mode::Write, Level::User),
                (
                    "auth.identity.confirm",
                    Kind::Action,
                    Mode::Write,
                    Level::User
                ),
                (
                    "auth.identity.unlink",
                    Kind::Action,
                    Mode::Write,
                    Level::User
                ),
                (
                    "auth.passkey.challenge",
                    Kind::Action,
                    Mode::Read,
                    Level::Guest,
                ),
                (
                    "auth.passkey.verify",
                    Kind::Action,
                    Mode::Write,
                    Level::Guest,
                ),
                ("auth.passkey.begin", Kind::Action, Mode::Write, Level::User,),
                ("auth.passkey.add", Kind::Action, Mode::Write, Level::User,),
                (
                    "auth.passkey.delete",
                    Kind::Action,
                    Mode::Write,
                    Level::User,
                ),
            ]
        );
        let names: Vec<&str> = functions.iter().map(|(name, ..)| *name).collect();
        assert_eq!(names, FUNCTIONS);
        for def in &registrations.functions {
            def.descriptor().expect("the descriptor compiles");
        }
        let permissions: Vec<(&str, &[Level])> = registrations
            .permissions
            .iter()
            .map(|def| (def.key.as_str(), def.defaults.as_slice()))
            .collect();
        assert_eq!(
            permissions,
            [
                ("auth.password.manage", &[Level::User, Level::Reseller][..]),
                (TOKEN_READ, &[Level::User, Level::Reseller][..]),
                (TOKEN_MANAGE, &[Level::User, Level::Reseller][..]),
                (ASSISTANT_MANAGE, &[][..]),
                (TOTP_MANAGE, &[Level::User, Level::Reseller][..]),
                (SU, &[Level::Reseller][..]),
                (KEY_ISSUE, &[Level::Reseller][..]),
                (SESSION_READ, &[Level::User, Level::Reseller][..]),
                (SESSION_MANAGE, &[Level::User, Level::Reseller][..]),
                (GRANT_READ, &[Level::Reseller][..]),
                (GRANT_MANAGE, &[Level::Reseller][..]),
            ]
        );
        let menu: Vec<(&str, &str, Option<&str>, Option<&str>)> = registrations
            .menu
            .iter()
            .map(|node| (node.path(), node.func(), node.icon_name(), node.label_key()))
            .collect();
        assert_eq!(
            menu,
            [
                (
                    "access/users/sessions",
                    "auth.session.list",
                    Some("monitor"),
                    Some("auth.session.list.title")
                ),
                (
                    "access/users/tokens",
                    "auth.token.list",
                    Some("key"),
                    Some("auth.token.list.title")
                ),
                (
                    "access/users/assistants",
                    "auth.assistant.list",
                    Some("bot"),
                    Some("auth.assistant.list.title")
                ),
                (
                    "access/users/methods",
                    "auth.method.list",
                    Some("log-in"),
                    Some("auth.method.list.title")
                ),
                (
                    "access/users/ip-rules",
                    "auth.ip_rule.list",
                    Some("shield"),
                    Some("auth.ip_rule.list.title")
                ),
                (
                    "access/users/grants",
                    "auth.grant.list",
                    Some("user-cog"),
                    Some("auth.grant.list.title")
                ),
            ]
        );
        let languages: Vec<&str> = registrations
            .i18n
            .iter()
            .map(|bundle| bundle.lang.as_str())
            .collect();
        assert_eq!(languages, ["en", "ru"]);
        assert_eq!(
            registrations
                .contributions
                .of::<Arc<dyn Authenticator>>()
                .count(),
            1
        );
        let methods: Vec<&str> = registrations
            .contributions
            .of::<Arc<dyn LoginMethod>>()
            .map(|method| method.id())
            .collect();
        assert_eq!(methods, [api::LOCAL_METHOD]);
        assert!(registrations.start.is_some());
        assert_eq!(registrations.guards.len(), 2);
        let settings: Vec<(&str, Option<&Value>, Level)> = registrations
            .contributions
            .of::<SettingDef>()
            .map(|def| (def.key(), def.default_value(), def.level_value()))
            .collect();
        assert_eq!(
            settings,
            [
                (SETTING_PASSWORD_MIN_LENGTH, Some(&json!(12)), Level::Admin),
                (SETTING_SESSION_IDLE_MINUTES, Some(&json!(30)), Level::Admin),
                (
                    SETTING_SESSION_ABSOLUTE_HOURS,
                    Some(&json!(12)),
                    Level::Admin
                ),
                (
                    SETTING_SESSION_REMEMBER_DAYS,
                    Some(&json!(30)),
                    Level::Admin
                ),
                (
                    SETTING_SESSION_REMEMBER_MAX_DAYS,
                    Some(&json!(90)),
                    Level::Admin
                ),
                (SETTING_LOCKOUT_THRESHOLD, Some(&json!(5)), Level::Admin),
                (SETTING_LOCKOUT_MINUTES, Some(&json!(15)), Level::Admin),
                (
                    SETTING_RATE_GUEST_PER_MINUTE,
                    Some(&json!(30)),
                    Level::Admin
                ),
                (SETTING_RESET_MINUTES, Some(&json!(60)), Level::Admin),
                (SETTING_SHELL_URL, Some(&json!("")), Level::Admin),
            ]
        );
        let templates: Vec<&str> = registrations
            .contributions
            .of::<MailTemplate>()
            .map(MailTemplate::id)
            .collect();
        assert_eq!(
            templates,
            [
                mail::RESET_TEMPLATE,
                mail::VERIFY_TEMPLATE,
                mail::CHANGED_TEMPLATE,
                mail::LINKED_TEMPLATE
            ]
        );
        assert!(registrations.provides.get::<dyn AddressSource>().is_some());
        assert!(
            registrations
                .provides
                .get::<dyn SecondFactorSource>()
                .is_some()
        );
        assert!(registrations.provides.get::<RateLimit>().is_some());
        assert!(registrations.provides.get::<Lockout>().is_some());
        assert!(
            registrations
                .provides
                .get::<dyn PermissionSource>()
                .is_some()
        );
        assert!(registrations.provides.get::<dyn SignInReach>().is_some());
        assert_eq!(
            registrations.requires,
            [
                keel_sdk::runtime::ServiceKey::of::<dyn SecretCipher>(),
                keel_sdk::runtime::ServiceKey::of::<dyn SettingsSource>(),
                keel_sdk::runtime::ServiceKey::of::<dyn PermissionCatalogue>(),
                keel_sdk::runtime::ServiceKey::of::<dyn Caller>(),
                keel_sdk::runtime::ServiceKey::of::<dyn Texts>()
            ]
        );
        assert_eq!(MODULE.sdk, VERSION);
        assert_eq!(
            MODULE.migrations.map(|migrations| migrations.ledger()),
            Some("keel_migration_auth")
        );
    }

    #[test]
    fn the_module_contributes_one_lifecycle_that_closes_sessions_on_suspend_and_deletes_its_rows() {
        use keel_sdk::lifecycle::AccountChange;

        let mut registrar = Registrar::new(MODULE.id);
        (MODULE.init)(&mut registrar).expect("init registers");
        let registrations = registrar
            .into_registrations()
            .expect("the registrations are valid");
        let lifecycles: Vec<&AccountLifecycle> = registrations
            .contributions
            .of::<AccountLifecycle>()
            .collect();
        assert_eq!(lifecycles.len(), 1);
        assert_eq!(lifecycles[0].module(), "auth");
        assert!(lifecycles[0].handler(AccountChange::Delete).is_some());
        assert!(lifecycles[0].handler(AccountChange::Suspend).is_some());
        assert!(lifecycles[0].handler(AccountChange::Resume).is_none());
    }
}
