use keel_sdk::serde_json::Value;
use reqwest::Url;

use super::http::{Failure, Outbound};
use super::jwt::Claims;
use super::places::Fixed;
use super::provider::{Ask, Handover, Person, label};
use super::settings::Settings;

pub fn depart(place: &Fixed, ask: &Ask<'_>) -> Url {
    ask.challenged(
        &place.authorize,
        &[
            ("nonce", ask.attempt.nonce),
            ("scope", "openid public_profile"),
        ],
    )
}

pub async fn exchange(
    outbound: &Outbound,
    settings: &Settings,
    token: &Url,
    handover: &Handover<'_>,
) -> Result<Value, Failure> {
    let mut url = token.clone();
    url.query_pairs_mut().extend_pairs([
        ("client_id", settings.client_id.as_str()),
        ("redirect_uri", handover.redirect),
        ("client_secret", settings.secret.expose()),
        ("code_verifier", handover.verifier),
        ("code", handover.code.expose()),
    ]);
    outbound.get_secret(url).await
}

pub fn person(issuer: String, claims: Claims) -> Person {
    Person {
        issuer,
        subject: claims.subject,
        label: label(&claims.all, &["name"]),
        username: None,
        groups: None,
    }
}
