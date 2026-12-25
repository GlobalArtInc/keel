use keel_sdk::serde_json::{Map, Value};
use reqwest::Url;

use super::documents::Document;
use super::http::{Failure, Outbound};
use super::jwt::{Claims, Reason};
use super::provider::{Ask, Handover, Person, Trouble, access_token, label};
use super::settings::{Kind, Settings};

const OPTIONAL_SCOPES: [&str; 3] = ["profile", "email", "groups"];
const USERNAME: &str = "preferred_username";

pub fn depart(document: &Document, ask: &Ask<'_>) -> Url {
    let scope = scope(ask.settings.kind, document);
    let mut extra = vec![("nonce", ask.attempt.nonce), ("scope", scope.as_str())];
    if ask.linking {
        extra.push(("prompt", prompt(ask.settings.kind)));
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

pub async fn groups(
    outbound: &Outbound,
    settings: &Settings,
    document: &Document,
    answer: &Value,
    claims: &Claims,
) -> Result<Option<Vec<String>>, Trouble> {
    if settings.group.is_none() {
        return Ok(None);
    }
    if let Some(groups) = listed(&claims.all)? {
        return Ok(Some(groups));
    }
    let userinfo = document.userinfo.as_ref().ok_or(Trouble::GroupUnknown)?;
    let told = outbound.get(userinfo, Some(&access_token(answer)?)).await?;
    if told.get("sub").and_then(Value::as_str) != Some(claims.subject.as_str()) {
        return Err(Trouble::Answer(Reason::Subject));
    }
    let members = told.as_object().ok_or(Trouble::Answer(Reason::Format))?;
    listed(members)?.map(Some).ok_or(Trouble::GroupUnknown)
}

pub fn person(kind: Kind, issuer: &str, claims: Claims, groups: Option<Vec<String>>) -> Person {
    let labels: &[&str] = match kind {
        Kind::Oidc => &["email", USERNAME, "name"],
        Kind::Microsoft => &["email", USERNAME],
        _ => &["email"],
    };
    let username = claims
        .all
        .get(USERNAME)
        .and_then(Value::as_str)
        .filter(|_| kind == Kind::Oidc)
        .map(str::to_owned);
    Person {
        issuer: issuer.to_owned(),
        subject: claims.subject,
        label: label(&claims.all, labels),
        username,
        groups,
    }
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

fn prompt(kind: Kind) -> &'static str {
    match kind {
        Kind::Google | Kind::Microsoft => "select_account",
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
