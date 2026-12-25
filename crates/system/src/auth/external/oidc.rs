use std::time::Duration;

use keel_sdk::serde_json::{Map, Value};
use reqwest::Url;
use tokio::time::{Instant, timeout_at};

use super::documents::Document;
use super::http::{Failure, Outbound};
use super::jwt::{Claims, Reason};
use super::provider::{Ask, Handover, Person, Trouble, access_token, label};
use super::settings::{Kind, Settings};

const OPTIONAL_SCOPES: [&str; 3] = ["profile", "email", "groups"];
const USERNAME: &str = "preferred_username";
const ACCOUNT_CHOICE: &str = "select_account";
const NAME_WAIT: Duration = Duration::from_secs(1);

pub struct Told {
    pub username: Option<String>,
    pub groups: Option<Vec<String>>,
}

pub fn depart(document: &Document, ask: &Ask<'_>) -> Url {
    let scope = scope(ask.settings.kind, document);
    let mut extra = vec![("nonce", ask.attempt.nonce), ("scope", scope.as_str())];
    if ask.linking {
        extra.push(("prompt", prompt(ask.settings.kind, document)));
    }
    ask.challenged(&document.authorize, &extra)
}

pub async fn exchange(
    outbound: &Outbound,
    settings: &Settings,
    token: &Url,
    basic: bool,
    handover: &Handover<'_>,
) -> Result<Value, Failure> {
    let mut fields = vec![
        ("grant_type", "authorization_code"),
        ("code", handover.code.expose()),
        ("redirect_uri", handover.redirect),
        ("code_verifier", handover.verifier),
    ];
    if settings.kind != Kind::Oidc || basic {
        let client = (settings.client_id.as_str(), &settings.secret);
        return outbound.form(token, &fields, Some(client)).await;
    }
    fields.push(("client_id", &settings.client_id));
    fields.push(("client_secret", settings.secret.expose()));
    outbound.form(token, &fields, None).await
}

pub async fn told(
    outbound: &Outbound,
    settings: &Settings,
    document: &Document,
    answer: &Value,
    claims: &Claims,
    name_until: Instant,
) -> Result<Told, Trouble> {
    let named = |members: &Map<String, Value>| {
        members
            .get(USERNAME)
            .and_then(Value::as_str)
            .filter(|_| settings.kind == Kind::Oidc)
            .map(str::to_owned)
    };
    let username = named(&claims.all);
    if settings.group.is_none() {
        return Ok(Told {
            username,
            groups: None,
        });
    }
    let userinfo = userinfo(outbound, document, answer, &claims.subject);
    let Some(groups) = listed(&claims.all)? else {
        let members = userinfo.await?;
        return Ok(Told {
            username: username.or_else(|| named(&members)),
            groups: Some(listed(&members)?.ok_or(Trouble::GroupUnknown)?),
        });
    };
    let username = if username.is_some() || settings.kind != Kind::Oidc {
        username
    } else {
        let until = name_until.min(Instant::now() + NAME_WAIT);
        let asked = timeout_at(until, userinfo).await;
        match asked.unwrap_or(Err(Trouble::Unreachable)) {
            Ok(members) => named(&members),
            Err(foreign @ Trouble::Answer(Reason::Subject)) => return Err(foreign),
            Err(trouble) => {
                tracing::warn!(
                    method = settings.id.as_str(),
                    ?trouble,
                    "a person signs in without the user name that userinfo should tell"
                );
                None
            }
        }
    };
    Ok(Told {
        username,
        groups: Some(groups),
    })
}

pub fn person(kind: Kind, issuer: &str, claims: Claims, told: Told) -> Person {
    let labels: &[&str] = match kind {
        Kind::Oidc => &["email", USERNAME, "name"],
        Kind::Microsoft => &["email", USERNAME],
        _ => &["email"],
    };
    Person {
        issuer: issuer.to_owned(),
        subject: claims.subject,
        label: label(&claims.all, labels),
        username: told.username,
        groups: told.groups,
    }
}

async fn userinfo(
    outbound: &Outbound,
    document: &Document,
    answer: &Value,
    subject: &str,
) -> Result<Map<String, Value>, Trouble> {
    let address = document.userinfo.as_ref().ok_or(Trouble::GroupUnknown)?;
    let told = outbound.get(address, Some(&access_token(answer)?)).await?;
    let Value::Object(members) = told else {
        return Err(Trouble::Answer(Reason::Format));
    };
    if members.get("sub").and_then(Value::as_str) != Some(subject) {
        return Err(Trouble::Answer(Reason::Subject));
    }
    Ok(members)
}

fn scope(kind: Kind, document: &Document) -> String {
    match kind {
        Kind::Microsoft => "openid profile email".to_owned(),
        Kind::Oidc => OPTIONAL_SCOPES
            .into_iter()
            .filter(|scope| document.scopes.iter().any(|known| known == scope))
            .fold("openid".to_owned(), |all, scope| format!("{all} {scope}")),
        _ => "openid email".to_owned(),
    }
}

fn prompt(kind: Kind, document: &Document) -> &'static str {
    let offered = || document.prompts.iter().any(|known| known == ACCOUNT_CHOICE);
    match kind {
        Kind::Google | Kind::Microsoft => ACCOUNT_CHOICE,
        Kind::Oidc if offered() => ACCOUNT_CHOICE,
        _ => "login",
    }
}

fn listed(members: &Map<String, Value>) -> Result<Option<Vec<String>>, Trouble> {
    if members.contains_key("_claim_names") {
        return Err(Trouble::GroupUnknown);
    }
    match members.get("groups") {
        None => Ok(None),
        Some(Value::String(only)) => Ok(Some(vec![only.clone()])),
        Some(Value::Array(all)) => all
            .iter()
            .map(|group| group.as_str().map(str::to_owned))
            .collect::<Option<Vec<_>>>()
            .map(Some)
            .ok_or(Trouble::GroupUnknown),
        Some(_) => Err(Trouble::GroupUnknown),
    }
}
