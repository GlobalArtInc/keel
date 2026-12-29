use std::collections::BTreeMap;

use keel_sdk::chrono::{DateTime, Utc};
use keel_sdk::prelude::*;
use keel_sdk::sea_orm::sea_query::{CaseStatement, Expr, SimpleExpr};
use keel_sdk::sea_orm::{
    ColumnTrait, EntityTrait, PaginatorTrait, QueryFilter, QueryOrder, QuerySelect, Select,
};
use keel_sdk::system::{SecretCipher, Texts};

use super::super::super::entity::{identity, method, passkey, password, session};
use super::super::super::functions::Nothing;
use super::super::super::mail::SETTING_SHELL_URL;
use super::super::super::policy::remember_days;
use super::super::super::session::KIND_SESSION;
use super::super::settings::{Kind as ServiceKind, usable};
use super::super::{Address, PASSKEY, address, redirect};
use super::no_shell_address;

pub const PASSWORD: &str = "password";
const ORDER: [&str; 9] = [
    PASSWORD,
    PASSKEY,
    ServiceKind::Oidc.as_str(),
    ServiceKind::Google.as_str(),
    ServiceKind::Microsoft.as_str(),
    ServiceKind::Apple.as_str(),
    ServiceKind::Facebook.as_str(),
    ServiceKind::Github.as_str(),
    ServiceKind::Gitlab.as_str(),
];

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel_sdk::schemars", rename_all = "camelCase")]
pub struct MethodRow {
    pub id: String,
    pub kind: String,
    pub icon: String,
    pub name: String,
    pub state: String,
    pub who: String,
    pub factor: String,
    pub linked: u64,
    pub last_sign_in: Option<DateTime<Utc>>,
    pub builtin: bool,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde")]
#[schemars(crate = "keel_sdk::schemars")]
pub struct Pick {
    #[schemars(length(min = 1, max = 128))]
    pub id: String,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel_sdk::schemars", rename_all = "camelCase")]
pub struct MethodView {
    pub id: String,
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub enabled: bool,
    pub state: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub issuer: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tenant: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub client_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub team_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub key_id: Option<String>,
    pub audience: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    pub create_login: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub level: Option<String>,
    pub factor: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub redirect: Option<String>,
    pub has_secret: bool,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde")]
#[schemars(crate = "keel_sdk::schemars")]
pub struct NewMethod {
    #[schemars(extend("enum" = ServiceKind::ALL.map(ServiceKind::as_str)))]
    pub kind: String,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde")]
#[schemars(crate = "keel_sdk::schemars")]
pub struct Fresh {
    pub id: String,
    pub redirect: String,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde")]
#[schemars(crate = "keel_sdk::schemars")]
pub struct OfferedMethod {
    pub id: String,
    pub kind: String,
    pub name: String,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel_sdk::schemars", rename_all = "camelCase")]
pub struct Offered {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
    pub methods: Vec<OfferedMethod>,
    pub passkey: bool,
    pub remember_days: u32,
}

#[derive(Default)]
struct Usage {
    linked: BTreeMap<String, u64>,
    last_sign_in: BTreeMap<String, DateTime<Utc>>,
}

fn ordered() -> Select<method::Entity> {
    let rank = ORDER
        .iter()
        .zip(0_i32..)
        .fold(CaseStatement::new(), |case, (kind, rank)| {
            case.case(method::Column::Kind.eq(*kind), rank)
        });
    method::Entity::find()
        .order_by_asc(SimpleExpr::Case(Box::new(rank)))
        .order_by_asc(method::Column::CreatedAt)
        .order_by_asc(method::Column::Id)
}

pub async fn shell_address<P>(call: &Call<P>) -> Result<Option<Address>> {
    let url: String = call.setting(SETTING_SHELL_URL).await?;
    Ok(address(&url))
}

fn word(texts: &dyn Texts, lang: &str, key: &str, params: &Value) -> String {
    texts
        .text(lang, key, params)
        .unwrap_or_else(|| key.to_owned())
}

fn name_of(texts: &dyn Texts, lang: &str, row: &method::Model) -> String {
    row.name.clone().unwrap_or_else(|| {
        let key = format!("auth.method.kind.{}", row.kind);
        word(texts, lang, &key, &json!({}))
    })
}

fn icon_of(kind: &str) -> &str {
    match kind {
        PASSWORD => "lock",
        PASSKEY => "passkey",
        kind if kind == ServiceKind::Oidc.as_str() => "key-round",
        other => other,
    }
}

fn state_of(
    row: &method::Model,
    address: Option<&Address>,
    cipher: &dyn SecretCipher,
) -> &'static str {
    if !row.enabled {
        "off"
    } else if usable(row, address, cipher) {
        "on"
    } else {
        "broken"
    }
}

fn who_of(texts: &dyn Texts, lang: &str, row: &method::Model) -> String {
    let (key, params) = match &row.group_name {
        _ if row.kind == PASSWORD => ("auth.method.who.everyone", json!({})),
        None => ("auth.method.who.linked", json!({})),
        Some(group) if row.create_login => {
            ("auth.method.who.group_creates", json!({ "group": group }))
        }
        Some(group) => ("auth.method.who.group", json!({ "group": group })),
    };
    word(texts, lang, key, &params)
}

fn factor_of(texts: &dyn Texts, lang: &str, row: &method::Model) -> String {
    let key = if row.kind == PASSKEY {
        "auth.method.second.none"
    } else if row.trust_factor {
        "auth.method.second.trust"
    } else {
        "auth.method.second.ask"
    };
    word(texts, lang, key, &json!({}))
}

async fn usage_of(call: &Call<ListQuery>, rows: &[method::Model]) -> Result<Usage> {
    let ids: Vec<&str> = rows.iter().map(|row| row.id.as_str()).collect();
    let mut usage = Usage::default();
    let identities: Vec<(String, i64)> = identity::Entity::find()
        .select_only()
        .column(identity::Column::MethodId)
        .column_as(identity::Column::Id.count(), "linked")
        .filter(identity::Column::MethodId.is_in(ids.iter().copied()))
        .group_by(identity::Column::MethodId)
        .into_tuple()
        .all(call.db())
        .await?;
    usage.linked.extend(
        identities
            .into_iter()
            .map(|(method, linked)| (method, linked.unsigned_abs())),
    );
    let passwords = password::Entity::find().count(call.db()).await?;
    usage.linked.insert(PASSWORD.to_owned(), passwords);
    let holders: Option<i64> = passkey::Entity::find()
        .select_only()
        .column_as(
            Expr::col(passkey::Column::PrincipalId).count_distinct(),
            "linked",
        )
        .into_tuple()
        .one(call.db())
        .await?;
    usage.linked.insert(
        PASSKEY.to_owned(),
        holders.unwrap_or_default().unsigned_abs(),
    );
    let sign_ins: Vec<(String, DateTime<Utc>)> = session::Entity::find()
        .select_only()
        .column(session::Column::Method)
        .column_as(session::Column::CreatedAt.max(), "last_sign_in")
        .filter(session::Column::Method.is_in(ids))
        .filter(session::Column::Kind.eq(KIND_SESSION))
        .group_by(session::Column::Method)
        .into_tuple()
        .all(call.db())
        .await?;
    usage.last_sign_in.extend(sign_ins);
    Ok(usage)
}

struct MethodSource;

#[async_trait]
impl ListSource for MethodSource {
    type Row = MethodRow;

    async fn fetch(&self, call: &Call<ListQuery>, spec: &ListSpec) -> Result<Page<MethodRow>> {
        let page = fetch_page(ordered(), call, spec).await?;
        let texts = call.require::<dyn Texts>()?;
        let cipher = call.require::<dyn SecretCipher>()?;
        let address = shell_address(call).await?;
        let usage = usage_of(call, &page.data).await?;
        let lang = call.principal().lang.as_str();
        Ok(Page {
            data: page
                .data
                .into_iter()
                .map(|row| MethodRow {
                    icon: icon_of(&row.kind).to_owned(),
                    name: name_of(texts.as_ref(), lang, &row),
                    state: state_of(&row, address.as_ref(), cipher.as_ref()).to_owned(),
                    who: who_of(texts.as_ref(), lang, &row),
                    factor: factor_of(texts.as_ref(), lang, &row),
                    linked: usage.linked.get(&row.id).copied().unwrap_or_default(),
                    last_sign_in: usage.last_sign_in.get(&row.id).copied(),
                    builtin: row.kind == PASSWORD || row.kind == PASSKEY,
                    id: row.id,
                    kind: row.kind,
                })
                .collect(),
            total: page.total,
            totals: page.totals,
            heading: page.heading,
            notes: page.notes,
            footer: page.footer,
            notice: page.notice,
            columns: page.columns,
        })
    }
}

fn view_of(row: method::Model, address: Option<&Address>, cipher: &dyn SecretCipher) -> MethodView {
    let audience = if row.group_name.is_some() {
        "group"
    } else {
        "linked"
    };
    let factor = if row.trust_factor { "trust" } else { "ask" };
    MethodView {
        state: state_of(&row, address, cipher).to_owned(),
        redirect: address
            .filter(|_| ServiceKind::named(&row.kind).is_some())
            .map(|address| redirect(address, &row.id)),
        has_secret: row.secret.is_some(),
        audience: audience.to_owned(),
        factor: factor.to_owned(),
        id: row.id,
        kind: row.kind,
        name: row.name,
        enabled: row.enabled,
        issuer: row.issuer,
        tenant: row.tenant,
        client_id: row.client_id,
        team_id: row.team_id,
        key_id: row.key_id,
        group: row.group_name,
        create_login: row.create_login,
        account: row.new_account_id,
        level: row.new_level,
    }
}

fn offer(
    rows: Vec<method::Model>,
    address: Option<&Address>,
    cipher: &dyn SecretCipher,
    remember_days: u32,
    name: impl Fn(&method::Model) -> String,
) -> Offered {
    let mut passkey = false;
    let mut methods = Vec::new();
    for row in rows {
        if row.kind == PASSWORD || !row.enabled || !usable(&row, address, cipher) {
            continue;
        }
        if row.kind == PASSKEY {
            passkey = true;
        } else {
            methods.push(OfferedMethod {
                name: name(&row),
                id: row.id,
                kind: row.kind,
            });
        }
    }
    let offers = passkey || !methods.is_empty();
    Offered {
        address: address
            .filter(|_| offers)
            .map(|address| address.origin.clone()),
        methods,
        passkey,
        remember_days,
    }
}

pub fn list() -> FunctionDef {
    function::<ListQuery, Page<MethodRow>>("auth.method.list")
        .kind(Kind::List)
        .level(Level::Admin)
        .unowned()
        .ui(List::new("auth.method.list.title")
            .column(
                Column::new("name", ColumnType::Link)
                    .to("auth.method.update", [("id", "$id")])
                    .plain_if("builtin")
                    .primary()
                    .icon_from("icon"),
            )
            .column(Column::new("state", ColumnType::Status).map([
                ("on", Tone::Success),
                ("off", Tone::Neutral),
                ("broken", Tone::Danger),
            ]))
            .column(Column::new("who", ColumnType::Text))
            .column(Column::new("factor", ColumnType::Text))
            .column(Column::new("linked", ColumnType::Number))
            .column(Column::new("lastSignIn", ColumnType::Datetime).empty_text("auth.method.never"))
            .action(
                Action::new("create", ActionRole::New)
                    .screen("auth.method.create")
                    .icon("plus"),
            )
            .action(
                Action::new("edit", ActionRole::Edit)
                    .screen("auth.method.update")
                    .default()
                    .hidden_if("builtin"),
            )
            .action(
                Action::new("delete", ActionRole::Delete)
                    .function("auth.method.delete")
                    .hidden_if("builtin")
                    .confirm_with(ConfirmDetails {
                        destructive: true,
                        items: Some("name".to_owned()),
                        input: Some(ConfirmInput::Count),
                        ..ConfirmDetails::default()
                    }),
            )
            .action(
                Action::new("enable", ActionRole::Button)
                    .function("auth.method.enable")
                    .params([("id", "$id")])
                    .icon("power")
                    .hidden_if("state != 'off'")
                    .row_only(),
            )
            .action(
                Action::new("disable", ActionRole::Button)
                    .function("auth.method.disable")
                    .params([("id", "$id")])
                    .icon("power-off")
                    .confirm()
                    .hidden_if("state == 'off' || id == 'password'")
                    .row_only(),
            )
            .row_actions(["edit", "enable", "disable", "delete"])
            .invalidate_on(["auth.method.*"]))
        .source(MethodSource)
}

pub fn get() -> FunctionDef {
    function::<Pick, MethodView>("auth.method.get")
        .kind(Kind::Get)
        .level(Level::Admin)
        .unowned()
        .handler(|call: Call<Pick>| async move {
            let row = method::Entity::find_by_id(call.params().id.as_str())
                .one(call.db())
                .await?
                .ok_or_else(|| KeelError::not_found("keel.error.not_found"))?;
            let cipher = call.require::<dyn SecretCipher>()?;
            let address = shell_address(&call).await?;
            Ok(view_of(row, address.as_ref(), cipher.as_ref()))
        })
}

pub fn new() -> FunctionDef {
    function::<NewMethod, Fresh>("auth.method.new")
        .kind(Kind::Get)
        .level(Level::Admin)
        .unowned()
        .handler(|call: Call<NewMethod>| async move {
            let address = shell_address(&call).await?.ok_or_else(no_shell_address)?;
            let kind = call.params().kind.as_str();
            let id = if kind == ServiceKind::Oidc.as_str() {
                Id::generate().to_string().to_lowercase()
            } else {
                kind.to_owned()
            };
            Ok(Fresh {
                redirect: redirect(&address, &id),
                id,
            })
        })
}

pub fn offered() -> FunctionDef {
    function::<Nothing, Offered>("auth.method.offered")
        .kind(Kind::Get)
        .level(Level::Guest)
        .unowned()
        .handler(|call: Call<Nothing>| async move {
            let rows = ordered().all(call.db()).await?;
            let texts = call.require::<dyn Texts>()?;
            let cipher = call.require::<dyn SecretCipher>()?;
            let address = shell_address(&call).await?;
            let days = remember_days(&call).await?;
            let lang = call.principal().lang.as_str();
            Ok(offer(
                rows,
                address.as_ref(),
                cipher.as_ref(),
                days,
                |row| name_of(texts.as_ref(), lang, row),
            ))
        })
}

#[cfg(test)]
mod tests {
    use keel_sdk::Secret;

    use super::super::super::settings::seal;
    use super::*;

    struct Plain;

    impl SecretCipher for Plain {
        fn seal(&self, plaintext: &[u8]) -> Result<String> {
            Ok(String::from_utf8_lossy(plaintext).into_owned())
        }

        fn open(&self, sealed: &str) -> Result<Vec<u8>> {
            Ok(sealed.as_bytes().to_vec())
        }
    }

    fn row(id: &str, kind: &str, enabled: bool) -> method::Model {
        method::Model {
            id: id.to_owned(),
            kind: kind.to_owned(),
            name: None,
            enabled,
            revision: 1,
            issuer: Some("https://id.example".to_owned()),
            tenant: None,
            client_id: Some("client-1".to_owned()),
            secret: seal(&Plain, id, &Secret::new("hush")).ok(),
            team_id: None,
            key_id: None,
            group_name: Some("engineers".to_owned()),
            create_login: false,
            new_account_id: None,
            new_level: None,
            trust_factor: false,
            created_at: DateTime::UNIX_EPOCH,
            updated_at: DateTime::UNIX_EPOCH,
        }
    }

    #[test]
    fn only_enabled_and_usable_methods_are_offered_with_three_words_each() {
        let shell = address("https://panel.example/keel").expect("an address");
        let mut foreign = row("gitlab", "gitlab", true);
        foreign.secret = seal(&Plain, "github", &Secret::new("hush")).ok();
        let rows = vec![
            row("password", "password", true),
            row("passkey", "passkey", true),
            row("staff", "oidc", true),
            row("google", "google", false),
            row("github", "github", true),
            foreign,
        ];
        let offered = |rows, address| {
            let offered = offer(rows, address, &Plain, 30, |row| row.id.to_uppercase());
            keel_sdk::serde_json::to_value(offered).expect("json")
        };
        assert_eq!(
            offered(rows.clone(), Some(&shell)),
            json!({
                "address": "https://panel.example",
                "methods": [
                    { "id": "staff", "kind": "oidc", "name": "STAFF" },
                    { "id": "github", "kind": "github", "name": "GITHUB" }
                ],
                "passkey": true,
                "rememberDays": 30
            })
        );
        let nothing = json!({ "methods": [], "passkey": false, "rememberDays": 30 });
        assert_eq!(offered(rows.clone(), None), nothing);
        assert_eq!(offered(rows[..1].to_vec(), Some(&shell)), nothing);
    }
}
