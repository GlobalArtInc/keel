use keel_sdk::serde_json::Value;
use reqwest::Url;

use super::http::{Failure, Outbound};
use super::jwt::Reason;
use super::places::Fixed;
use super::provider::{Ask, Handover, Person, Trouble, access_token, label, misplaced};
use super::settings::{Kind, Settings};

pub const RESPONSE_ISSUER: &str = "https://github.com/login/oauth";

pub fn depart(place: &Fixed, ask: &Ask<'_>) -> Url {
    let extra: &[(&str, &str)] = if ask.linking {
        &[("prompt", "select_account")]
    } else {
        &[]
    };
    ask.challenged(&place.authorize, extra)
}

pub async fn exchange(
    outbound: &Outbound,
    settings: &Settings,
    token: &Url,
    handover: &Handover<'_>,
) -> Result<Value, Failure> {
    let fields = [
        ("client_id", settings.client_id.as_str()),
        ("client_secret", settings.secret.expose()),
        ("code", handover.code.expose()),
        ("redirect_uri", handover.redirect),
        ("code_verifier", handover.verifier),
    ];
    outbound.form(token, &fields, None).await
}

pub async fn person(outbound: &Outbound, place: Fixed, answer: &Value) -> Result<Person, Trouble> {
    let user = place.user.ok_or_else(|| misplaced(Kind::Github))?;
    let told = outbound.get(&user, Some(&access_token(answer)?)).await?;
    let id = told
        .get("id")
        .and_then(Value::as_u64)
        .filter(|id| *id > 0)
        .ok_or(Trouble::Answer(Reason::Subject))?;
    Ok(Person {
        issuer: place.issuer,
        subject: id.to_string(),
        label: told
            .as_object()
            .and_then(|members| label(members, &["login"])),
        username: None,
        groups: None,
    })
}
