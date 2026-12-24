use keel::prelude::*;
use keel::sdk::schemars::{Schema, json_schema};
use keel::sdk::sea_orm::{ColumnTrait, EntityTrait, QueryFilter};
use keel::sdk::serde::de::DeserializeOwned;
use keel::sdk::serde_json;
use keel::sdk::system::Texts;
use keel::types::Check;

use crate::bind::BindProvider;
use crate::config::DnsConfig;
use crate::zone;

pub(crate) const NAMESERVERS: &str = "dns.nameservers";
pub(crate) const HOSTMASTER: &str = "dns.hostmaster";
pub(crate) const SOA_NAME: &str = "dns.soa_name";
pub(crate) const EDIT: &str = "dns.settings.edit";
const GET: &str = "dns.settings.get";
const FEATURE: &str = "dns.zones";
const SET: &str = "settings.set";
const MAX_NAMESERVERS: usize = 8;
const LOCAL_MAX: usize = 63;
const NAME_MAX: usize = 253;
const LOCALHOST: &str = "localhost";
const UNDER_LOCALHOST: &str = ".localhost";
const APEX: &str = "@";
const ADDRESS_TYPES: [&str; 2] = ["A", "AAAA"];
const ERROR_NAMESERVERS: &str = "dns.settings.error.nameservers";
const ERROR_HOSTMASTER: &str = "dns.settings.error.hostmaster";
const ERROR_SOA_NAME: &str = "dns.settings.error.soa_name";
const ERROR_STORED: &str = "keel.error.setting_value";
const WARNING_GLUE: &str = "dns.settings.warning.glue";
const DOMAIN_PATTERN: &str =
    r"^[a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?(\.[a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?)+$";
const TLD_PATTERN: &str = r"[a-z][a-z0-9-]*$";
const LOCALHOST_PATTERN: &str = r"(^|\.)localhost$";
const EMAIL_PATTERN: &str = r"^[a-z0-9_+-]+(\.[a-z0-9_+-]+)*@[a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?(\.[a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?)+$";
const LOCAL_PATTERN: &str = r"^[a-z0-9_+.-]{1,63}@";

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct NsSettings {
    pub(crate) nameservers: Vec<String>,
    pub(crate) hostmaster: Option<String>,
    pub(crate) soa_name: Option<String>,
}

impl NsSettings {
    pub(crate) async fn resolve(source: &dyn SettingsSource, db: &Db) -> Result<Self> {
        let nameservers: Vec<String> = stored(source, NAMESERVERS, db).await?.unwrap_or_default();
        let hostmaster: String = stored(source, HOSTMASTER, db).await?.unwrap_or_default();
        let soa_name: String = stored(source, SOA_NAME, db).await?.unwrap_or_default();
        Ok(Self::kept(nameservers, &hostmaster, &soa_name))
    }

    pub(crate) fn kept(names: Vec<String>, hostmaster: &str, soa_name: &str) -> Self {
        let mut nameservers: Vec<String> = Vec::new();
        for name in names {
            if is_name(&name) && !nameservers.contains(&name) {
                nameservers.push(name);
            }
        }
        Self {
            nameservers,
            hostmaster: rname_of(hostmaster).map(|_| hostmaster.to_owned()),
            soa_name: is_name(soa_name).then(|| soa_name.to_owned()),
        }
    }

    pub(crate) fn rname(&self) -> Option<String> {
        self.hostmaster.as_deref().and_then(rname_of)
    }
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "DnsSettingsQuery")]
struct Query {}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "DnsSettingsEdit",
    rename_all = "camelCase"
)]
struct SettingsEdit {
    #[schemars(extend("x-ui" = json!({ "control": "tags", "help": "dns.settings.nameservers_help" })))]
    nameservers: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    hostmaster: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(extend("x-ui" = json!({ "help": "dns.settings.soaName_help" })))]
    soa_name: Option<String>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "DnsSettings",
    rename_all = "camelCase"
)]
struct Shown {
    nameservers: Vec<String>,
    hostmaster: String,
    soa_name: String,
    warnings: Vec<String>,
}

pub(crate) fn definitions() -> [SettingDef; 3] {
    [
        SettingDef::new(NAMESERVERS, nameservers_schema()).default(json!([])),
        SettingDef::new(HOSTMASTER, hostmaster_schema()).default(json!("")),
        SettingDef::new(SOA_NAME, soa_name_schema()).default(json!("")),
    ]
}

fn name_schema() -> Value {
    json!({
        "type": "string",
        "maxLength": NAME_MAX,
        "allOf": [{ "pattern": DOMAIN_PATTERN }, { "pattern": TLD_PATTERN }],
        "not": { "pattern": LOCALHOST_PATTERN },
    })
}

fn nameservers_schema() -> Schema {
    json_schema!({
        "type": "array",
        "maxItems": MAX_NAMESERVERS,
        "uniqueItems": true,
        "items": name_schema(),
    })
}

fn hostmaster_schema() -> Schema {
    json_schema!({
        "type": "string",
        "maxLength": NAME_MAX,
        "anyOf": [
            { "const": "" },
            { "allOf": [
                { "pattern": EMAIL_PATTERN },
                { "pattern": LOCAL_PATTERN },
                { "pattern": TLD_PATTERN },
            ] },
        ],
    })
}

fn soa_name_schema() -> Schema {
    json_schema!({ "anyOf": [{ "const": "" }, name_schema()] })
}

pub(crate) fn get(bind: Arc<BindProvider>) -> FunctionDef {
    function::<Query, Shown>(GET)
        .kind(Kind::Get)
        .level(Level::Admin)
        .feature(FEATURE)
        .unowned()
        .handler(move |call: Call<Query>| {
            let bind = Arc::clone(&bind);
            async move { shown(&call, &bind, call.db()).await }
        })
}

pub(crate) fn edit(bind: Arc<BindProvider>) -> FunctionDef {
    function::<SettingsEdit, Shown>(EDIT)
        .kind(Kind::Form)
        .level(Level::Admin)
        .feature(FEATURE)
        .unowned()
        .ui(Form::new("dns.settings.edit.title")
            .read(GET)
            .page("main", ["nameservers", "hostmaster", "soaName"])
            .note("dns.settings.note"))
        .handler(move |call: Call<SettingsEdit>| {
            let bind = Arc::clone(&bind);
            async move {
                let params = call.params();
                let nameservers = names(&params.nameservers)?;
                let hostmaster = params.hostmaster.as_deref().map(hostmaster).transpose()?;
                let soa_name = params.soa_name.as_deref().map(soa_name).transpose()?;
                for (key, value) in [
                    (NAMESERVERS, Some(json!(nameservers))),
                    (HOSTMASTER, hostmaster.map(Value::from)),
                    (SOA_NAME, soa_name.map(Value::from)),
                ] {
                    if let Some(value) = value {
                        call.invoke(SET, json!({ "key": key, "value": value }))
                            .await?;
                    }
                }
                shown(&call, &bind, call.tx()?).await
            }
        })
}

pub(crate) fn is_name(name: &str) -> bool {
    !name.bytes().any(|byte| byte.is_ascii_uppercase())
        && Check::Domain.matches(name)
        && name != LOCALHOST
        && !name.ends_with(UNDER_LOCALHOST)
}

pub(crate) fn rname_of(email: &str) -> Option<String> {
    let (local, domain) = email.split_once('@')?;
    let local_fits = !local.is_empty()
        && local.len() <= LOCAL_MAX
        && local.split('.').all(|part| {
            !part.is_empty()
                && part.bytes().all(|byte| {
                    byte.is_ascii_lowercase()
                        || byte.is_ascii_digit()
                        || matches!(byte, b'_' | b'+' | b'-')
                })
        });
    let domain_fits =
        !domain.bytes().any(|byte| byte.is_ascii_uppercase()) && Check::Domain.matches(domain);
    (local_fits && domain_fits && email.len() <= NAME_MAX)
        .then(|| format!("{}.{domain}", local.replace('.', "\\.")))
}

pub(crate) fn email_of(rname: &str) -> Option<String> {
    let mut local = String::new();
    let mut chars = rname.char_indices();
    while let Some((at, found)) = chars.next() {
        match found {
            '\\' => match chars.next() {
                Some((_, '.')) => local.push('.'),
                _ => return None,
            },
            '.' => {
                let email = format!("{local}@{}", &rname[at + 1..]);
                return (rname_of(&email).as_deref() == Some(rname)).then_some(email);
            }
            other => local.push(other),
        }
    }
    None
}

async fn stored<T: DeserializeOwned>(
    source: &dyn SettingsSource,
    key: &str,
    db: &Db,
) -> Result<Option<T>> {
    match source.resolve(key, Id::ROOT_ACCOUNT, db).await? {
        None | Some(Value::Null) => Ok(None),
        Some(value) => serde_json::from_value(value).map(Some).map_err(|error| {
            KeelError::internal(ERROR_STORED)
                .param("key", key)
                .source(error)
        }),
    }
}

fn names(given: &[String]) -> Result<Vec<String>> {
    if given.is_empty() {
        return Err(KeelError::validation(ERROR_NAMESERVERS).field("nameservers"));
    }
    let mut kept: Vec<String> = Vec::with_capacity(given.len());
    for (index, text) in given.iter().enumerate() {
        let name = text.to_ascii_lowercase();
        if index >= MAX_NAMESERVERS || !is_name(&name) || kept.contains(&name) {
            return Err(
                KeelError::validation(ERROR_NAMESERVERS).field(format!("nameservers[{index}]"))
            );
        }
        kept.push(name);
    }
    Ok(kept)
}

fn hostmaster(given: &str) -> Result<String> {
    let email = given.to_ascii_lowercase();
    if email.is_empty() || rname_of(&email).is_some() {
        Ok(email)
    } else {
        Err(KeelError::validation(ERROR_HOSTMASTER).field("hostmaster"))
    }
}

fn soa_name(given: &str) -> Result<String> {
    let name = given.to_ascii_lowercase();
    if name.is_empty() || is_name(&name) {
        Ok(name)
    } else {
        Err(KeelError::validation(ERROR_SOA_NAME).field("soaName"))
    }
}

async fn shown<P>(call: &Call<P>, bind: &BindProvider, db: &Db) -> Result<Shown> {
    let config = call.config::<DnsConfig>()?;
    let (settings, transfers) = bind.settled_transfers(db).await?;
    let mut nameservers: Vec<String> = Vec::new();
    for name in transfers.nameservers() {
        if nameservers.len() < MAX_NAMESERVERS && is_name(name) && !nameservers.contains(name) {
            nameservers.push(name.clone());
        }
    }
    let hostmaster = match settings.hostmaster {
        Some(email) => email,
        None => email_of(&config.hostmaster).unwrap_or_default(),
    };
    let warnings = glue(call, bind, db, &nameservers).await?;
    Ok(Shown {
        nameservers,
        hostmaster,
        soa_name: settings.soa_name.unwrap_or_default(),
        warnings,
    })
}

async fn glue<P>(
    call: &Call<P>,
    bind: &BindProvider,
    db: &Db,
    names: &[String],
) -> Result<Vec<String>> {
    let candidates: Vec<String> = names
        .iter()
        .flat_map(|name| {
            name.match_indices('.')
                .map(|(at, _)| name[at + 1..].to_owned())
                .chain([name.clone()])
                .collect::<Vec<_>>()
        })
        .collect();
    let zones = zone::Entity::find()
        .filter(zone::Column::Name.is_in(candidates))
        .all(db)
        .await?;
    if zones.is_empty() {
        return Ok(Vec::new());
    }
    let texts = call.require::<dyn Texts>()?;
    let lang = &call.principal().lang;
    let mut warnings = Vec::new();
    for name in names {
        let Some(zone) = zones
            .iter()
            .filter(|zone| inside(name, &zone.name))
            .max_by_key(|zone| zone.name.len())
        else {
            continue;
        };
        let owner = if *name == zone.name {
            APEX
        } else {
            &name[..name.len() - zone.name.len() - 1]
        };
        let addressed = bind.zone_lines(db, zone).await?.iter().any(|line| {
            line.name.eq_ignore_ascii_case(owner)
                && ADDRESS_TYPES
                    .iter()
                    .any(|kind| line.kind.eq_ignore_ascii_case(kind))
        });
        if !addressed {
            let params = json!({ "name": name, "zone": zone.name });
            warnings.push(
                texts
                    .text(lang, WARNING_GLUE, &params)
                    .unwrap_or_else(|| WARNING_GLUE.to_owned()),
            );
        }
    }
    Ok(warnings)
}

fn inside(name: &str, zone: &str) -> bool {
    name == zone
        || name
            .strip_suffix(zone)
            .is_some_and(|head| head.ends_with('.'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_email_becomes_rname_with_dots_of_the_local_part_escaped() {
        assert_eq!(
            rname_of("tech@globalart.dev").as_deref(),
            Some("tech.globalart.dev")
        );
        assert_eq!(
            rname_of("first.last@globalart.dev").as_deref(),
            Some(r"first\.last.globalart.dev")
        );
        assert_eq!(
            email_of(r"first\.last.globalart.dev").as_deref(),
            Some("first.last@globalart.dev")
        );
        assert_eq!(
            email_of("hostmaster.example.net").as_deref(),
            Some("hostmaster@example.net")
        );
        let local = "a".repeat(LOCAL_MAX);
        assert!(rname_of(&format!("{local}@example.net")).is_some());
        for refused in [
            "",
            "tech",
            "@globalart.dev",
            "tech@",
            "Tech@globalart.dev",
            "tech@GlobalArt.dev",
            "te ch@globalart.dev",
            "te\"ch@globalart.dev",
            "te;ch@globalart.dev",
            "te(ch@globalart.dev",
            "te)ch@globalart.dev",
            "te$ch@globalart.dev",
            "te\\ch@globalart.dev",
            "first..last@globalart.dev",
            ".tech@globalart.dev",
            "tech.@globalart.dev",
            "a@b@globalart.dev",
            "tech@localhost",
            "tech@globalart.dev.",
            &format!("a{local}@example.net"),
        ] {
            assert_eq!(rname_of(refused), None, "{refused:?}");
        }
        for unmatched in ["hostmaster", "hostmaster.localhost", r"a\b.example.net"] {
            assert_eq!(email_of(unmatched), None, "{unmatched:?}");
        }
    }

    #[test]
    fn a_stored_name_failing_the_check_is_skipped_and_none_left_is_the_old_rule() {
        let kept = NsSettings::kept(
            vec![
                "ns1.globalart.dev".to_owned(),
                "localhost".to_owned(),
                "ns.localhost".to_owned(),
                "NS2.globalart.dev".to_owned(),
                "ns1.globalart.dev".to_owned(),
                "ns2.globalart.dev; rm".to_owned(),
                "ns2.globalart.dev".to_owned(),
            ],
            "tech@globalart.dev",
            "ns0.globalart.dev",
        );
        assert_eq!(kept.nameservers, ["ns1.globalart.dev", "ns2.globalart.dev"]);
        assert_eq!(kept.rname().as_deref(), Some("tech.globalart.dev"));
        assert_eq!(kept.soa_name.as_deref(), Some("ns0.globalart.dev"));
        let none = NsSettings::kept(vec!["localhost".to_owned()], "tech", "ns0.localhost");
        assert_eq!(none, NsSettings::default());
    }
}

#[cfg(all(test, feature = "fuzz"))]
mod rendered {
    use minijinja::{Environment, UndefinedBehavior};
    use proptest::prelude::*;
    use proptest::test_runner::Config;

    use super::*;
    use crate::bind::{ZONE_TEMPLATE, ZONE_TEXT, zone_vars};
    use crate::transfer::Transfers;

    const CASES: u32 = 512;
    const PIECES: [&str; 16] = [
        "\"",
        ";",
        "(",
        ")",
        "$",
        "\\",
        " ",
        "\n",
        "@",
        ".",
        "..",
        "localhost",
        "ns1",
        "-",
        "_",
        "+",
    ];

    fn config() -> Config {
        let from_environment = Config::default();
        Config {
            cases: from_environment.cases.max(CASES),
            failure_persistence: None,
            ..from_environment
        }
    }

    fn noisy() -> impl Strategy<Value = String> {
        prop_oneof![
            6 => "[a-zA-Z0-9]([a-zA-Z0-9-]{0,6}[a-zA-Z0-9])?(\\.[a-z0-9]{1,6}){1,3}",
            2 => prop::collection::vec(proptest::sample::select(PIECES.to_vec()), 1..6)
                .prop_map(|pieces| format!("a{}.org", pieces.concat())),
            1 => "[ -~]{0,24}",
        ]
    }

    fn mailbox() -> impl Strategy<Value = String> {
        prop_oneof![
            1 => Just(String::new()),
            4 => ("[a-z0-9_+.-]{1,12}", noisy()).prop_map(|(local, domain)| format!("{local}@{domain}")),
            2 => (prop::collection::vec(proptest::sample::select(PIECES.to_vec()), 1..4), noisy())
                .prop_map(|(local, domain)| format!("a{}@{domain}", local.concat())),
        ]
    }

    fn zone() -> zone::Model {
        zone::Model {
            id: Id::generate().to_string(),
            account_id: Id::ROOT_ACCOUNT.to_string(),
            name: "a.org".to_owned(),
            kind: zone::KIND_PRIMARY.to_owned(),
            serial: 2_026_122_400,
            refresh: 10_800,
            retry: 3_600,
            expire: 604_800,
            minimum: 3_600,
            template: None,
            state: zone::STATE_PENDING.to_owned(),
            error: None,
            served: false,
            suspended: false,
            created_at: Default::default(),
            updated_at: Default::default(),
            transfer_digest: None,
            transfer_serial: None,
        }
    }

    fn render(transfers: &Transfers) -> String {
        let mut env = Environment::new();
        env.set_undefined_behavior(UndefinedBehavior::Strict);
        env.set_keep_trailing_newline(true);
        env.add_template(ZONE_TEMPLATE, ZONE_TEXT)
            .expect("the template compiles");
        env.get_template(ZONE_TEMPLATE)
            .expect("the template")
            .render(zone_vars(&zone(), &[], transfers))
            .expect("the template renders")
    }

    fn plain(name: &str) -> bool {
        name.strip_suffix('.').is_some_and(|name| {
            !name.is_empty()
                && name.split("\\.").all(|part| {
                    part.bytes().all(|byte| {
                        byte.is_ascii_lowercase()
                            || byte.is_ascii_digit()
                            || matches!(byte, b'.' | b'-' | b'_' | b'+')
                    })
                })
        })
    }

    proptest! {
        #![proptest_config(config())]

        #[test]
        fn rendered_zone_from_accepted_settings_has_one_soa_and_one_ns_per_name(
            given in prop::collection::vec(noisy(), 0..10),
            email in mailbox(),
            mname in prop_oneof![Just(String::new()), noisy()],
        ) {
            let (Ok(listed), Ok(email), Ok(mname)) = (names(&given), hostmaster(&email), soa_name(&mname)) else {
                return Ok(());
            };
            let settings = NsSettings::kept(listed.clone(), &email, &mname);
            prop_assert_eq!(&settings.nameservers, &listed);
            let transfers = Transfers::of(&DnsConfig::default(), &[], &settings);
            let text = render(&transfers);
            let lines: Vec<&str> = text.lines().collect();
            prop_assert_eq!(lines.len(), 3 + listed.len(), "{}", text);
            prop_assert_eq!(lines[0], "$ORIGIN a.org.");
            prop_assert_eq!(lines[1], "$TTL 3600");
            let soa: Vec<&str> = lines[2].split(' ').collect();
            prop_assert_eq!(soa.len(), 12, "{}", text);
            prop_assert_eq!(&soa[..3], &["@", "IN", "SOA"][..]);
            prop_assert!(plain(soa[3]) && plain(soa[4]), "{}", text);
            prop_assert_eq!(soa[3], format!("{}.", transfers.mname()));
            prop_assert_eq!(soa[5], "(");
            prop_assert!(soa[6..11].iter().all(|word| word.parse::<u32>().is_ok()), "{}", text);
            prop_assert_eq!(soa[11], ")");
            for (line, name) in lines[3..].iter().zip(&listed) {
                prop_assert_eq!(*line, format!("@ IN NS {name}."));
                prop_assert!(is_name(name));
            }
        }
    }
}
