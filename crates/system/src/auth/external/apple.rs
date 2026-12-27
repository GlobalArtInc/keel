use base64::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use keel_sdk::Secret;
use keel_sdk::chrono::{DateTime, Utc};
use keel_sdk::serde_json::{Value, json};
use reqwest::Url;
use ring::rand::SystemRandom;
use ring::signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair};

use super::documents::Document;
use super::http::{Failure, Outbound};
use super::jwt::Claims;
use super::provider::{Ask, Handover, Person};
use super::settings::Settings;

const AUDIENCE: &str = "https://appleid.apple.com";
const LIFETIME_SECONDS: i64 = 300;
const PEM_BEGIN: &str = "-----BEGIN PRIVATE KEY-----";
const PEM_END: &str = "-----END PRIVATE KEY-----";

pub fn readable(key: &Secret) -> bool {
    key_pair(key, &SystemRandom::new()).is_some()
}

pub fn depart(document: &Document, ask: &Ask<'_>) -> Url {
    ask.address(
        &document.authorize,
        &[("nonce", ask.attempt.nonce), ("response_mode", "query")],
    )
}

pub async fn exchange(
    outbound: &Outbound,
    settings: &Settings,
    token: &Url,
    handover: &Handover<'_>,
    now: DateTime<Utc>,
) -> Result<Value, Failure> {
    let Some(secret) = client_secret(settings, now) else {
        tracing::error!(
            method = settings.id.as_str(),
            "the private key of a sign-in method cannot sign"
        );
        return Err(Failure::Unreachable);
    };
    let fields = [
        ("grant_type", "authorization_code"),
        ("code", handover.code.expose()),
        ("redirect_uri", handover.redirect),
        ("client_id", settings.client_id.as_str()),
        ("client_secret", secret.expose()),
    ];
    outbound.form(token, &fields, None).await
}

pub fn person(issuer: &str, claims: Claims) -> Person {
    Person {
        issuer: issuer.to_owned(),
        subject: claims.subject,
        label: None,
        username: None,
        groups: None,
    }
}

fn client_secret(settings: &Settings, now: DateTime<Utc>) -> Option<Secret> {
    let random = SystemRandom::new();
    let pair = key_pair(&settings.secret, &random)?;
    let header = json!({ "alg": "ES256", "kid": settings.key_id.as_deref()? });
    let issued = now.timestamp();
    let claims = json!({
        "iss": settings.team_id.as_deref()?,
        "sub": settings.client_id,
        "aud": AUDIENCE,
        "iat": issued,
        "exp": issued + LIFETIME_SECONDS,
    });
    let encoded = |part: Value| URL_SAFE_NO_PAD.encode(part.to_string());
    let signed = format!("{}.{}", encoded(header), encoded(claims));
    let signature = pair.sign(&random, signed.as_bytes()).ok()?;
    Some(Secret::new(format!(
        "{signed}.{}",
        URL_SAFE_NO_PAD.encode(signature)
    )))
}

fn key_pair(key: &Secret, random: &SystemRandom) -> Option<EcdsaKeyPair> {
    let (_, rest) = key.expose().split_once(PEM_BEGIN)?;
    let (body, _) = rest.split_once(PEM_END)?;
    let body: String = body.split_whitespace().collect();
    let document = STANDARD.decode(body).ok()?;
    EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &document, random).ok()
}

#[cfg(test)]
pub mod tests {
    use ring::signature::{ECDSA_P256_SHA256_FIXED, KeyPair, UnparsedPublicKey};

    use super::super::settings::Kind;
    use super::*;

    const SCALAR_BEFORE: [u8; 5] = [0x02, 0x01, 0x01, 0x04, 0x20];
    const EC_KEY: [u8; 9] = [0x06, 0x07, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01];
    const P256: [u8; 10] = [0x06, 0x08, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07];

    fn pem(document: &[u8]) -> Secret {
        let body = STANDARD.encode(document);
        let lines: Vec<String> = body
            .as_bytes()
            .chunks(64)
            .map(|line| String::from_utf8_lossy(line).into_owned())
            .collect();
        Secret::new(format!("{PEM_BEGIN}\n{}\n{PEM_END}", lines.join("\n")))
    }

    fn halves() -> (Vec<u8>, Vec<u8>) {
        let random = SystemRandom::new();
        let algorithm = &ECDSA_P256_SHA256_FIXED_SIGNING;
        let document = EcdsaKeyPair::generate_pkcs8(algorithm, &random).expect("a key");
        let document = document.as_ref();
        let pair = EcdsaKeyPair::from_pkcs8(algorithm, document, &random).expect("a key pair");
        let at = document
            .windows(SCALAR_BEFORE.len())
            .position(|window| window == SCALAR_BEFORE)
            .expect("the private half")
            + SCALAR_BEFORE.len();
        (
            document[at..at + 32].to_vec(),
            pair.public_key().as_ref().to_vec(),
        )
    }

    fn tagged(tag: u8, parts: &[&[u8]]) -> Vec<u8> {
        let content = parts.concat();
        let length = u8::try_from(content.len()).expect("a short part");
        let long: &[u8] = if length > 127 { &[0x81] } else { &[] };
        let all: [&[u8]; 4] = [&[tag], long, &[length], &content];
        all.concat()
    }

    fn as_issued(private: &[u8], public: Option<&[u8]>) -> Secret {
        let point = public
            .map(|point| tagged(0xa1, &[&tagged(0x03, &[&[0], point])]))
            .unwrap_or_default();
        let key = tagged(
            0x30,
            &[&SCALAR_BEFORE, private, &tagged(0xa0, &[&P256]), &point],
        );
        pem(&tagged(
            0x30,
            &[
                &[0x02, 0x01, 0x00],
                &tagged(0x30, &[&EC_KEY, &P256]),
                &tagged(0x04, &[&key]),
            ],
        ))
    }

    pub fn private_key() -> (Secret, Vec<u8>) {
        let (private, public) = halves();
        (as_issued(&private, Some(&public)), public)
    }

    pub fn parts(token: &str, public: &[u8]) -> (Value, Value) {
        let (signed, signature) = token.rsplit_once('.').expect("three parts");
        let decoded = |part: &str| URL_SAFE_NO_PAD.decode(part).expect("base64url");
        UnparsedPublicKey::new(&ECDSA_P256_SHA256_FIXED, public)
            .verify(signed.as_bytes(), &decoded(signature))
            .expect("a signature of the key");
        let (header, claims) = signed.split_once('.').expect("three parts");
        let json = |part: &str| {
            keel_sdk::serde_json::from_slice::<Value>(&decoded(part)).expect("a JSON part")
        };
        (json(header), json(claims))
    }

    #[test]
    fn the_client_secret_is_a_short_token_signed_by_the_key_of_the_team() {
        let (key, public) = private_key();
        let mut settings = Settings::sample(Kind::Apple, None);
        settings.secret = key;
        let now = "2026-12-25T09:00:00Z".parse().expect("an instant");
        let secret = client_secret(&settings, now).expect("a client secret");
        let (header, claims) = parts(secret.expose(), &public);
        assert_eq!(header, json!({ "alg": "ES256", "kid": "KEY0000001" }));
        let issued = now.timestamp();
        assert_eq!(
            claims,
            json!({
                "iss": "TEAM000001",
                "sub": "client-1",
                "aud": "https://appleid.apple.com",
                "iat": issued,
                "exp": issued + 300,
            })
        );
        settings.key_id = None;
        assert!(client_secret(&settings, now).is_none());
    }

    #[test]
    fn a_private_key_is_readable_only_whole_and_with_its_public_half() {
        let (private, public) = halves();
        let key = as_issued(&private, Some(&public));
        assert!(readable(&key));
        let pasted = Secret::new(format!("\r\n{}\r\n", key.expose().replace('\n', "\r\n")));
        assert!(readable(&pasted));
        let (_, foreign) = halves();
        for refused in [
            as_issued(&private, None),
            as_issued(&private, Some(&foreign)),
            Secret::new(""),
            Secret::new(key.expose().replace("PRIVATE", "EC PRIVATE")),
            Secret::new(key.expose().replace(PEM_END, "")),
            pem(b"no key"),
        ] {
            assert!(!readable(&refused));
        }
    }
}
