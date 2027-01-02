use std::sync::Arc;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use keel_sdk::chrono::{DateTime, Utc};
use keel_sdk::serde_json::{Map, Value};
use keel_sdk::{KeelError, Secret};
use reqwest::Url;
use sha2::{Digest, Sha256};
use tokio::time::Instant;

use super::super::api::Places;
use super::documents::{Document, Documents, Fault, Wrong, unanswered};
use super::http::{Failure, Outbound};
use super::jwt::{self, Claims, Reason};
use super::places::{Fixed, fixed};
use super::settings::{Kind, Settings};
use super::{apple, facebook, github, oidc};

const LABEL_CAP: usize = 200;

pub struct Tools<'a> {
    pub documents: &'a Documents,
    pub places: Arc<dyn Places>,
}

pub struct Attempt<'a> {
    pub state: &'a str,
    pub nonce: &'a str,
    pub verifier: &'a str,
}

pub struct Ask<'a> {
    pub settings: &'a Settings,
    pub redirect: &'a str,
    pub attempt: &'a Attempt<'a>,
    pub linking: bool,
}

pub struct Handover<'a> {
    pub redirect: &'a str,
    pub code: &'a Secret,
    pub verifier: &'a str,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Person {
    pub issuer: String,
    pub subject: String,
    pub label: Option<String>,
    pub username: Option<String>,
    pub groups: Option<Vec<String>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trouble {
    Unreachable,
    Refused,
    Answer(Reason),
    GroupUnknown,
}

struct Vouching<'a> {
    issuer: &'a str,
    jwks: &'a Url,
    nonce: &'a str,
    now: DateTime<Utc>,
}

impl Trouble {
    pub fn error(&self, name: &str) -> KeelError {
        let error = match self {
            Trouble::Unreachable => KeelError::unavailable("auth.error.provider_unreachable"),
            Trouble::Refused => KeelError::forbidden("auth.error.provider_refused"),
            Trouble::Answer(reason) => {
                KeelError::forbidden(reason.error_key()).param("reason", reason.as_str())
            }
            Trouble::GroupUnknown => KeelError::forbidden("auth.error.group_unknown"),
        };
        error.param("name", name)
    }
}

impl From<Failure> for Trouble {
    fn from(failure: Failure) -> Self {
        match failure {
            Failure::Format => Trouble::Answer(Reason::Format),
            _ if unanswered(&failure) => Trouble::Unreachable,
            _ => Trouble::Refused,
        }
    }
}

impl From<Fault> for Trouble {
    fn from(fault: Fault) -> Self {
        match fault {
            Fault::Unreachable => Trouble::Unreachable,
            Fault::Wrong(Wrong::Mismatch | Wrong::MultiTenant) => Trouble::Answer(Reason::Issuer),
            Fault::Wrong(Wrong::Url | Wrong::Document) => Trouble::Answer(Reason::Format),
        }
    }
}

impl Tools<'_> {
    fn place(&self, kind: Kind) -> Result<Fixed, Trouble> {
        fixed(&*self.places, kind).ok_or_else(|| misplaced(kind))
    }

    async fn described(&self, ask: &Ask<'_>, now: DateTime<Utc>) -> Result<Arc<Document>, Fault> {
        if ask.linking {
            self.documents.kept(ask.settings, now).await
        } else {
            self.documents.of(ask.settings, now).await
        }
    }
}

impl Ask<'_> {
    pub fn address(&self, authorize: &Url, extra: &[(&str, &str)]) -> Url {
        let mut url = authorize.clone();
        url.query_pairs_mut()
            .extend_pairs([
                ("response_type", "code"),
                ("client_id", self.settings.client_id.as_str()),
                ("redirect_uri", self.redirect),
                ("state", self.attempt.state),
            ])
            .extend_pairs(extra);
        url
    }

    pub fn challenged(&self, authorize: &Url, extra: &[(&str, &str)]) -> Url {
        let digest = Sha256::digest(self.attempt.verifier.as_bytes());
        let mut url = self.address(authorize, extra);
        url.query_pairs_mut().extend_pairs([
            ("code_challenge", URL_SAFE_NO_PAD.encode(digest).as_str()),
            ("code_challenge_method", "S256"),
        ]);
        url
    }
}

pub async fn depart(
    tools: &Tools<'_>,
    settings: &Settings,
    redirect: &str,
    attempt: &Attempt<'_>,
    linking: bool,
    now: DateTime<Utc>,
) -> Result<Url, Trouble> {
    let ask = Ask {
        settings,
        redirect,
        attempt,
        linking,
    };
    match settings.kind {
        Kind::Google | Kind::Microsoft | Kind::Gitlab | Kind::Oidc => {
            let document = tools.described(&ask, now).await?;
            Ok(oidc::depart(&document, &ask))
        }
        Kind::Apple => {
            let document = tools.described(&ask, now).await?;
            Ok(apple::depart(&document, &ask))
        }
        Kind::Github => Ok(github::depart(&tools.place(settings.kind)?, &ask)),
        Kind::Facebook => Ok(facebook::depart(&tools.place(settings.kind)?, &ask)),
    }
}

pub async fn document(
    tools: &Tools<'_>,
    settings: &Settings,
    now: DateTime<Utc>,
) -> Result<Option<Arc<Document>>, Trouble> {
    match settings.kind {
        Kind::Google | Kind::Microsoft | Kind::Gitlab | Kind::Oidc | Kind::Apple => {
            Ok(Some(tools.documents.of(settings, now).await?))
        }
        Kind::Github | Kind::Facebook => Ok(None),
    }
}

pub async fn warm(
    tools: &Tools<'_>,
    settings: &Settings,
    now: DateTime<Utc>,
) -> Result<(), Trouble> {
    let jwks = match (document(tools, settings, now).await?, settings.kind) {
        (Some(document), _) => document.jwks.clone(),
        (None, Kind::Github) => return Ok(()),
        (None, kind) => tools.place(kind)?.jwks.ok_or_else(|| misplaced(kind))?,
    };
    tools
        .documents
        .keys(settings, &jwks, None, now)
        .await
        .map_err(keyless)?;
    Ok(())
}

pub async fn arrive(
    tools: &Tools<'_>,
    settings: &Settings,
    handover: &Handover<'_>,
    nonce: &str,
    name_until: Instant,
    now: DateTime<Utc>,
) -> Result<Person, Trouble> {
    let outbound = Outbound::new()?;
    match settings.kind {
        Kind::Google | Kind::Microsoft | Kind::Gitlab | Kind::Oidc => {
            let document = tools.documents.of(settings, now).await?;
            let (token, basic) = (&document.token, document.basic);
            let answer = exchange(&outbound, settings, token, basic, handover, now).await?;
            let issuer = issuer_of(settings)?;
            let vouching = Vouching {
                issuer,
                jwks: &document.jwks,
                nonce,
                now,
            };
            let claims = vouched(tools, settings, &vouching, &answer).await?;
            let told =
                oidc::told(&outbound, settings, &document, &answer, &claims, name_until).await?;
            Ok(oidc::person(settings.kind, issuer, claims, told))
        }
        Kind::Apple => {
            let document = tools.documents.of(settings, now).await?;
            let token = &document.token;
            let answer = exchange(&outbound, settings, token, false, handover, now).await?;
            let issuer = issuer_of(settings)?;
            let vouching = Vouching {
                issuer,
                jwks: &document.jwks,
                nonce,
                now,
            };
            let claims = vouched(tools, settings, &vouching, &answer).await?;
            Ok(apple::person(issuer, claims))
        }
        Kind::Github => {
            let place = tools.place(settings.kind)?;
            let token = &place.token;
            let answer = exchange(&outbound, settings, token, false, handover, now).await?;
            github::person(&outbound, place, &answer).await
        }
        Kind::Facebook => {
            let place = tools.place(settings.kind)?;
            let token = &place.token;
            let answer = exchange(&outbound, settings, token, false, handover, now).await?;
            let vouching = Vouching {
                issuer: &place.issuer,
                jwks: place
                    .jwks
                    .as_ref()
                    .ok_or_else(|| misplaced(settings.kind))?,
                nonce,
                now,
            };
            let claims = vouched(tools, settings, &vouching, &answer).await?;
            Ok(facebook::person(place.issuer, claims))
        }
    }
}

pub async fn exchange(
    outbound: &Outbound,
    settings: &Settings,
    token: &Url,
    basic: bool,
    handover: &Handover<'_>,
    now: DateTime<Utc>,
) -> Result<Value, Failure> {
    match settings.kind {
        Kind::Google | Kind::Microsoft | Kind::Gitlab | Kind::Oidc => {
            oidc::exchange(outbound, settings, token, basic, handover).await
        }
        Kind::Apple => apple::exchange(outbound, settings, token, handover, now).await,
        Kind::Github => github::exchange(outbound, settings, token, handover).await,
        Kind::Facebook => facebook::exchange(outbound, settings, token, handover).await,
    }
}

pub fn expected_iss(settings: &Settings, document: Option<&Document>) -> Option<(String, bool)> {
    match settings.kind {
        Kind::Google | Kind::Microsoft | Kind::Gitlab | Kind::Oidc => {
            let required = document.is_none_or(|document| document.iss_parameter);
            settings.issuer.clone().map(|issuer| (issuer, required))
        }
        Kind::Github => Some((github::RESPONSE_ISSUER.to_owned(), false)),
        Kind::Apple | Kind::Facebook => None,
    }
}

pub fn access_token(answer: &Value) -> Result<Secret, Trouble> {
    answer
        .get("access_token")
        .and_then(Value::as_str)
        .filter(|token| !token.is_empty())
        .map(Secret::new)
        .ok_or(Trouble::Answer(Reason::Format))
}

pub fn label(members: &Map<String, Value>, names: &[&str]) -> Option<String> {
    names
        .iter()
        .filter_map(|name| members.get(*name).and_then(Value::as_str))
        .map(|text| {
            let plain: String = text
                .chars()
                .filter(|sign| !sign.is_control() && !is_invisible(*sign))
                .collect();
            plain.trim().chars().take(LABEL_CAP).collect::<String>()
        })
        .find(|text| !text.is_empty())
}

pub fn misplaced(kind: Kind) -> Trouble {
    tracing::error!(
        kind = kind.as_str(),
        "the fixed addresses of an outside service cannot be used"
    );
    Trouble::Unreachable
}

fn issuer_of(settings: &Settings) -> Result<&str, Fault> {
    settings.issuer.as_deref().ok_or(Fault::Wrong(Wrong::Url))
}

pub fn is_invisible(sign: char) -> bool {
    matches!(
        sign,
        '\u{61c}'
            | '\u{200b}'..='\u{200f}'
            | '\u{2028}'..='\u{202e}'
            | '\u{2060}'..='\u{2069}'
            | '\u{feff}'
    )
}

async fn vouched(
    tools: &Tools<'_>,
    settings: &Settings,
    vouching: &Vouching<'_>,
    answer: &Value,
) -> Result<Claims, Trouble> {
    let Vouching {
        issuer,
        jwks,
        nonce,
        now,
    } = *vouching;
    let token = answer
        .get("id_token")
        .and_then(Value::as_str)
        .ok_or(Trouble::Answer(Reason::Format))?;
    let header = jwt::header(token).map_err(Trouble::Answer)?;
    let expected = jwt::Expected {
        issuer,
        audience: &settings.client_id,
        nonce,
        now,
    };
    let documents = tools.documents;
    let keys = documents
        .keys(settings, jwks, header.kid.as_deref(), now)
        .await
        .map_err(keyless)?;
    let outcome = jwt::verify(token, &keys, &expected);
    let outdated = match outcome {
        Err(Reason::Key) => true,
        Err(Reason::Signature) => header.kid.is_none(),
        _ => false,
    };
    if !outdated {
        return outcome.map_err(Trouble::Answer);
    }
    let newer = documents
        .newer_keys(settings, jwks, &keys, now)
        .await
        .map_err(keyless)?;
    newer
        .map_or(outcome, |keys| jwt::verify(token, &keys, &expected))
        .map_err(Trouble::Answer)
}

fn keyless(fault: Fault) -> Trouble {
    match fault {
        Fault::Unreachable => Trouble::Unreachable,
        Fault::Wrong(_) => Trouble::Answer(Reason::Key),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::time::Duration as Pause;

    use keel_sdk::chrono::Duration;
    use keel_sdk::serde_json::json;
    use keel_testkit::Harness;

    use super::super::super::api::Place;
    use super::super::apple::tests::{parts, private_key};
    use super::super::idp::{DISCOVERY, Idp, SECRET, SUBJECT};
    use super::*;

    const REDIRECT: &str = "https://panel.example/auth/callback/one";
    const STATE: &str = "state-1";
    const NONCE: &str = "nonce-1";
    const VERIFIER: &str = "5f1c3b0e9a7d4c2f8e6b1a0d3c5e7f9012345678abcdef0123456789abcdef01";
    const CHALLENGE: &str = "Ydzb8KPqPMjvc7z6uh_nKIZQIp-yztjOpVd4j409sxY";
    const FACEBOOK: &str = "https://www.facebook.com";

    struct Beside {
        base: String,
    }

    impl Places for Beside {
        fn issuer(&self, _: &str, _: Option<&str>) -> Option<String> {
            None
        }

        fn place(&self, kind: &str) -> Option<Place> {
            let issuer = match Kind::named(kind)? {
                Kind::Github => "https://github.com",
                Kind::Facebook => FACEBOOK,
                _ => return None,
            };
            Some(Place {
                issuer: issuer.to_owned(),
                authorize: format!("{}/authorize", self.base),
                token: format!("{}/token", self.base),
                user: Some(format!("{}/user", self.base)),
                jwks: Some(format!("{}/keys", self.base)),
            })
        }
    }

    struct Bench {
        harness: Harness,
        idp: Idp,
        documents: Documents,
    }

    impl Bench {
        async fn new() -> Self {
            Self {
                harness: Harness::new().boot().await,
                idp: Idp::serve(now()).await,
                documents: Documents::default(),
            }
        }

        fn settings(&self, kind: Kind) -> Settings {
            let issuer = self.idp.url("");
            let documented = !matches!(kind, Kind::Github | Kind::Facebook);
            self.idp.issuer(if documented { &issuer } else { FACEBOOK });
            Settings::sample(kind, documented.then_some(issuer.as_str()))
        }

        fn tools(&self) -> Tools<'_> {
            Tools {
                documents: &self.documents,
                places: Arc::new(Beside {
                    base: self.idp.url(""),
                }),
            }
        }

        async fn leave(&self, settings: &Settings, linking: bool) -> Result<Url, Trouble> {
            let attempt = Attempt {
                state: STATE,
                nonce: NONCE,
                verifier: VERIFIER,
            };
            let tools = self.tools();
            depart(&tools, settings, REDIRECT, &attempt, linking, now()).await
        }

        async fn back(&self, settings: &Settings, code: &str) -> Result<Person, Trouble> {
            self.back_within(settings, code, Pause::from_secs(30)).await
        }

        async fn back_within(
            &self,
            settings: &Settings,
            code: &str,
            wait: Pause,
        ) -> Result<Person, Trouble> {
            let handover = Handover {
                redirect: REDIRECT,
                code: &Secret::new(code),
                verifier: VERIFIER,
            };
            let tools = self.tools();
            let name_until = Instant::now() + wait;
            arrive(&tools, settings, &handover, NONCE, name_until, now()).await
        }

        async fn round(&self, settings: &Settings) -> Result<Person, Trouble> {
            let url = self.leave(settings, false).await?;
            self.back(settings, &self.idp.approve(url.as_str())).await
        }

        async fn finish(self) {
            self.harness.finish().await;
        }
    }

    fn now() -> DateTime<Utc> {
        "2026-12-25T09:00:00Z".parse().expect("an instant")
    }

    fn query(url: &Url) -> BTreeMap<String, String> {
        url.query_pairs().into_owned().collect()
    }

    #[keel_testkit::tokio::test]
    async fn a_service_with_a_document_names_the_person_by_the_subject_of_its_token() {
        let bench = Bench::new().await;
        for (kind, label, username) in [
            (Kind::Google, Some("anna@example.org"), None),
            (Kind::Microsoft, Some("anna@example.org"), None),
            (Kind::Gitlab, Some("anna@example.org"), None),
            (Kind::Oidc, Some("anna@example.org"), Some("anna")),
        ] {
            let settings = bench.settings(kind);
            bench.idp.claims(json!({
                "email": "anna@example.org",
                "preferred_username": "anna",
                "name": "Anna",
            }));
            let person = Person {
                issuer: bench.idp.url(""),
                subject: SUBJECT.to_owned(),
                label: label.map(str::to_owned),
                username: username.map(str::to_owned),
                groups: None,
            };
            assert_eq!(bench.round(&settings).await, Ok(person), "{kind:?}");
        }
        assert_eq!(bench.idp.count("/userinfo"), 0);
        let mut settings = bench.settings(Kind::Oidc);
        settings.revision += 1;
        bench.idp.document(json!({
            "token_endpoint_auth_methods_supported": ["client_secret_post"],
        }));
        assert!(bench.round(&settings).await.is_ok());
        let posted = bench.idp.last("/token");
        assert_eq!(posted.authorization, None);
        assert_eq!(posted.form["client_secret"], SECRET);
        bench.finish().await;
    }

    #[keel_testkit::tokio::test]
    async fn apple_gets_a_secret_signed_for_the_call_and_gives_a_person_without_a_label() {
        let bench = Bench::new().await;
        let (key, public) = private_key();
        let mut settings = bench.settings(Kind::Apple);
        settings.secret = key;
        bench.idp.secret(None);
        bench.idp.claims(json!({ "email": "anna@example.org" }));
        let person = bench.round(&settings).await.expect("a person");
        assert_eq!(person.issuer, bench.idp.url(""));
        assert_eq!((person.subject.as_str(), person.label), (SUBJECT, None));
        let form = bench.idp.last("/token").form;
        assert!(!form.contains_key("code_verifier"));
        let (_, claims) = parts(&form["client_secret"], &public);
        assert_eq!(claims["sub"], json!("client-1"));
        settings.secret = Secret::new("hush, not a key");
        assert_eq!(bench.round(&settings).await, Err(Trouble::Unreachable));
        bench.finish().await;
    }

    #[keel_testkit::tokio::test]
    async fn github_names_the_person_by_a_whole_number_and_never_by_the_login() {
        let bench = Bench::new().await;
        let settings = bench.settings(Kind::Github);
        let person = Person {
            issuer: "https://github.com".to_owned(),
            subject: "4711".to_owned(),
            label: Some("octocat".to_owned()),
            username: None,
            groups: None,
        };
        assert_eq!(bench.round(&settings).await, Ok(person));
        for id in [
            json!("4711"),
            json!(4711.5),
            json!(-1),
            json!(0),
            Value::Null,
        ] {
            bench.idp.user(json!({ "id": id }));
            assert_eq!(
                bench.round(&settings).await,
                Err(Trouble::Answer(Reason::Subject)),
                "{id}"
            );
        }
        bench.idp.token(json!({ "access_token": null }));
        assert_eq!(
            bench.round(&settings).await,
            Err(Trouble::Answer(Reason::Format))
        );
        bench.finish().await;
    }

    #[keel_testkit::tokio::test]
    async fn facebook_names_the_person_only_by_a_signed_token() {
        let bench = Bench::new().await;
        let settings = bench.settings(Kind::Facebook);
        let claims = json!({ "sub": "1000200030004000", "name": "Anna", "email": "a@example.org" });
        bench.idp.claims(claims);
        let person = Person {
            issuer: FACEBOOK.to_owned(),
            subject: "1000200030004000".to_owned(),
            label: Some("Anna".to_owned()),
            username: None,
            groups: None,
        };
        assert_eq!(bench.round(&settings).await, Ok(person));
        bench.idp.token(json!({ "id_token": null }));
        assert_eq!(
            bench.round(&settings).await,
            Err(Trouble::Answer(Reason::Format))
        );
        assert_eq!(bench.idp.count("/user"), 0);
        let spent = bench.back(&settings, "hush-code-0").await;
        assert_eq!(spent, Err(Trouble::Refused));
        bench.finish().await;
    }

    #[keel_testkit::tokio::test]
    async fn an_address_carries_what_its_service_needs_and_never_the_secret_or_the_verifier() {
        let bench = Bench::new().await;
        bench.idp.document(json!({
            "authorization_endpoint": bench.idp.url("/authorize?kept=1"),
            "scopes_supported": ["openid", "groups", "email", "phone"],
        }));
        let oidc = [("kept", "1"), ("nonce", NONCE)];
        let apple = [("response_mode", "query")];
        let both = |scope: &'static str| vec![oidc[0], oidc[1], ("scope", scope)];
        for (kind, expected, prompt) in [
            (Kind::Google, both("openid email"), Some("select_account")),
            (
                Kind::Microsoft,
                both("openid profile email"),
                Some("select_account"),
            ),
            (Kind::Gitlab, both("openid email"), Some("login")),
            (Kind::Oidc, both("openid email groups"), Some("login")),
            (Kind::Apple, vec![oidc[0], oidc[1], apple[0]], None),
            (Kind::Github, vec![], Some("select_account")),
            (
                Kind::Facebook,
                vec![oidc[1], ("scope", "openid public_profile")],
                None,
            ),
        ] {
            let settings = bench.settings(kind);
            let mut expected: BTreeMap<String, String> = expected
                .into_iter()
                .chain([
                    ("response_type", "code"),
                    ("client_id", "client-1"),
                    ("redirect_uri", REDIRECT),
                    ("state", STATE),
                ])
                .chain(
                    [
                        ("code_challenge", CHALLENGE),
                        ("code_challenge_method", "S256"),
                    ]
                    .into_iter()
                    .filter(|_| kind != Kind::Apple),
                )
                .map(|(name, value)| (name.to_owned(), value.to_owned()))
                .collect();
            let plain = bench.leave(&settings, false).await.expect("an address");
            assert_eq!(query(&plain), expected, "{kind:?}");
            assert!(!plain.as_str().contains(SECRET) && !plain.as_str().contains(VERIFIER));
            let linking = bench.leave(&settings, true).await.expect("an address");
            expected.extend(prompt.map(|prompt| ("prompt".to_owned(), prompt.to_owned())));
            assert_eq!(query(&linking), expected, "{kind:?}");
        }
        bench.finish().await;
    }

    #[keel_testkit::tokio::test]
    async fn a_link_asks_an_own_provider_for_the_account_choice_only_where_it_is_listed() {
        let bench = Bench::new().await;
        let listed = json!({ "prompt_values_supported": ["login", "select_account"] });
        let unlisted = json!({ "prompt_values_supported": ["login", "Select_Account"] });
        for (revision, kind, document, prompt) in [
            (1, Kind::Oidc, &listed, "select_account"),
            (2, Kind::Oidc, &unlisted, "login"),
            (3, Kind::Oidc, &json!({}), "login"),
            (1, Kind::Gitlab, &listed, "login"),
        ] {
            bench.idp.document(document.clone());
            let mut settings = bench.settings(kind);
            settings.revision = revision;
            let plain = bench.leave(&settings, false).await.expect("an address");
            assert_eq!(query(&plain).get("prompt"), None, "{kind:?} {document}");
            let linking = bench.leave(&settings, true).await.expect("an address");
            assert_eq!(query(&linking)["prompt"], prompt, "{kind:?} {document}");
        }
        bench.finish().await;
    }

    #[keel_testkit::tokio::test]
    async fn a_link_leaves_with_the_document_in_memory_and_never_waits_for_the_service() {
        let bench = Bench::new().await;
        let settings = bench.settings(Kind::Oidc);
        assert_eq!(
            bench.leave(&settings, true).await,
            Err(Trouble::Unreachable)
        );
        assert_eq!(bench.idp.count(DISCOVERY), 0);
        bench.idp.delay(Pause::from_millis(500));
        let (read, waited) =
            keel_testkit::tokio::join!(bench.leave(&settings, false), bench.leave(&settings, true));
        assert!(read.is_ok());
        assert_eq!(waited, Err(Trouble::Unreachable));
        assert!(bench.leave(&settings, true).await.is_ok());
        assert_eq!(bench.idp.count(DISCOVERY), 1);
        bench.finish().await;
    }

    #[keel_testkit::tokio::test]
    async fn a_token_for_someone_else_is_refused_with_its_reason() {
        let bench = Bench::new().await;
        let settings = bench.settings(Kind::Oidc);
        for (claims, reason) in [
            (json!({ "nonce": "nonce-2" }), Reason::Nonce),
            (json!({ "aud": "client-2" }), Reason::Audience),
            (json!({ "iss": "https://id.example" }), Reason::Issuer),
            (json!({ "exp": 1 }), Reason::Expired),
            (json!({ "sub": null }), Reason::Subject),
        ] {
            bench.idp.claims(claims);
            assert_eq!(
                bench.round(&settings).await,
                Err(Trouble::Answer(reason)),
                "{reason:?}"
            );
        }
        bench.idp.claims(json!({}));
        bench.idp.header(json!({ "alg": "HS256", "kid": "k1" }));
        assert_eq!(
            bench.round(&settings).await,
            Err(Trouble::Answer(Reason::Algorithm))
        );
        bench.idp.header(json!({ "alg": "ES256", "kid": "k1" }));
        bench.idp.rotate();
        assert_eq!(
            bench.round(&settings).await,
            Err(Trouble::Answer(Reason::Signature))
        );
        bench.idp.token(json!({ "id_token": null }));
        assert_eq!(
            bench.round(&settings).await,
            Err(Trouble::Answer(Reason::Format))
        );
        assert_eq!(bench.idp.count("/keys"), 1);
        bench.finish().await;
    }

    #[keel_testkit::tokio::test]
    async fn a_key_the_service_changed_is_read_again_and_one_it_never_showed_only_once() {
        let bench = Bench::new().await;
        let settings = bench.settings(Kind::Oidc);
        assert!(bench.round(&settings).await.is_ok());
        bench.idp.rotate();
        bench.idp.publish("k2");
        bench.idp.header(json!({ "alg": "ES256", "kid": "k2" }));
        assert!(bench.round(&settings).await.is_ok());
        assert_eq!(bench.idp.count("/keys"), 2);
        bench.idp.header(json!({ "alg": "ES256", "kid": "k3" }));
        for _ in 0..2 {
            assert_eq!(
                bench.round(&settings).await,
                Err(Trouble::Answer(Reason::Key))
            );
        }
        assert_eq!(bench.idp.count("/keys"), 2);
        bench.finish().await;
    }

    #[keel_testkit::tokio::test]
    async fn a_token_that_names_no_key_is_tried_with_the_set_read_again() {
        let bench = Bench::new().await;
        let settings = bench.settings(Kind::Oidc);
        bench.idp.header(json!({ "alg": "ES256" }));
        assert!(bench.round(&settings).await.is_ok());
        bench.documents.forget(&settings.id);
        bench.idp.reply("/keys", 200, json!({ "keys": [] }));
        assert_eq!(
            bench.round(&settings).await,
            Err(Trouble::Answer(Reason::Key))
        );
        assert_eq!(bench.idp.count("/keys"), 3);
        bench.finish().await;
    }

    #[keel_testkit::tokio::test]
    async fn a_lone_key_without_a_name_is_read_again_when_its_signature_no_longer_fits() {
        let bench = Bench::new().await;
        let settings = bench.settings(Kind::Oidc);
        bench.idp.header(json!({ "alg": "ES256" }));
        for keys in [1, 2] {
            bench.idp.rotate();
            bench.idp.publish_nameless();
            assert!(bench.round(&settings).await.is_ok());
            assert_eq!(bench.idp.count("/keys"), keys);
        }
        bench.idp.rotate();
        assert_eq!(
            bench.round(&settings).await,
            Err(Trouble::Answer(Reason::Signature))
        );
        assert_eq!(bench.idp.count("/keys"), 2);
        bench.finish().await;
    }

    #[keel_testkit::tokio::test]
    async fn a_user_name_missing_in_the_token_is_asked_at_userinfo_and_is_not_required() {
        let bench = Bench::new().await;
        let mut settings = bench.settings(Kind::Oidc);
        settings.group = Some("staff".to_owned());
        let staff = Some(vec!["staff".to_owned()]);
        let told = |username: Option<&str>| Ok((username.map(str::to_owned), staff.clone()));
        let full = json!({ "groups": ["staff"], "preferred_username": "anna" });
        let grouped = json!({ "groups": ["staff"] });
        let named = json!({ "preferred_username": "berta" });
        for (claims, user, outcome, asked) in [
            (&full, json!({ "sub": "person-2" }), told(Some("anna")), 0),
            (&grouped, named.clone(), told(Some("berta")), 1),
            (&grouped, json!({ "groups": ["other"] }), told(None), 1),
            (
                &grouped,
                json!({ "sub": "person-2", "preferred_username": "berta" }),
                Err(Trouble::Answer(Reason::Subject)),
                1,
            ),
            (&named, full.clone(), told(Some("berta")), 1),
            (&json!({}), full.clone(), told(Some("anna")), 1),
        ] {
            let case = format!("{claims} {user}");
            let before = bench.idp.count("/userinfo");
            bench.idp.claims(claims.clone());
            bench.idp.user(user);
            let found = bench.round(&settings).await;
            let found = found.map(|person| (person.username, person.groups));
            assert_eq!(found, outcome, "{case}");
            assert_eq!(bench.idp.count("/userinfo") - before, asked, "{case}");
        }
        bench.idp.claims(grouped);
        bench.idp.user(named);
        for (delay, wait) in [(400, 600), (1200, 30_000)] {
            let url = bench.leave(&settings, false).await.expect("an address");
            let code = bench.idp.approve(url.as_str());
            bench.idp.delay(Pause::from_millis(delay));
            let wait = Pause::from_millis(wait);
            let person = bench.back_within(&settings, &code, wait).await;
            bench.idp.delay(Pause::ZERO);
            let person = person.expect("a person");
            assert_eq!((person.username, person.groups), (None, staff.clone()));
        }
        bench.idp.reply("/userinfo", 503, json!({}));
        let person = bench.round(&settings).await.expect("a person");
        assert_eq!((person.username, person.groups), (None, staff.clone()));
        bench.idp.document(json!({ "userinfo_endpoint": null }));
        bench.documents.forget(&settings.id);
        let person = bench.round(&settings).await.expect("a person");
        assert_eq!((person.username, person.groups), (None, staff));
        bench.finish().await;
    }

    #[keel_testkit::tokio::test]
    async fn groups_come_from_the_token_or_from_the_same_person_at_userinfo() {
        let bench = Bench::new().await;
        let mut settings = bench.settings(Kind::Oidc);
        settings.group = Some("staff".to_owned());
        let groups = |names: &[&str]| {
            Ok(Some(
                names
                    .iter()
                    .map(|name| (*name).to_owned())
                    .collect::<Vec<_>>(),
            ))
        };
        for (claims, user, outcome) in [
            (
                json!({ "groups": ["staff", "/Staff"] }),
                json!({ "groups": ["other"] }),
                groups(&["staff", "/Staff"]),
            ),
            (json!({ "groups": "staff" }), json!({}), groups(&["staff"])),
            (
                json!({}),
                json!({ "groups": ["staff"] }),
                groups(&["staff"]),
            ),
            (
                json!({}),
                json!({ "groups": ["staff"], "sub": "person-2" }),
                Err(Trouble::Answer(Reason::Subject)),
            ),
            (
                json!({}),
                json!({ "groups": ["staff"], "sub": null }),
                Err(Trouble::Answer(Reason::Subject)),
            ),
            (json!({}), json!({}), Err(Trouble::GroupUnknown)),
            (
                json!({ "groups": ["staff", 7] }),
                json!({ "groups": ["staff"] }),
                Err(Trouble::GroupUnknown),
            ),
            (
                json!({ "_claim_names": { "groups": "src1" } }),
                json!({ "groups": ["staff"] }),
                Err(Trouble::GroupUnknown),
            ),
            (
                json!({}),
                json!({ "_claim_names": {}, "groups": ["staff"] }),
                Err(Trouble::GroupUnknown),
            ),
        ] {
            let case = format!("{claims} {user}");
            bench.idp.claims(claims);
            bench.idp.user(user);
            let found = bench.round(&settings).await.map(|person| person.groups);
            assert_eq!(found, outcome, "{case}");
        }
        bench.idp.document(json!({ "userinfo_endpoint": null }));
        bench.documents.forget(&settings.id);
        bench.idp.claims(json!({}));
        assert_eq!(bench.round(&settings).await, Err(Trouble::GroupUnknown));
        bench.finish().await;
    }

    #[keel_testkit::tokio::test]
    async fn a_service_that_refuses_redirects_or_falls_silent_brings_nobody_in() {
        let bench = Bench::new().await;
        let settings = bench.settings(Kind::Oidc);
        let spent = bench.back(&settings, "hush-code-0").await;
        assert_eq!(spent, Err(Trouble::Refused));
        bench.idp.redirect("/token", "/elsewhere");
        assert_eq!(bench.round(&settings).await, Err(Trouble::Refused));
        assert_eq!(bench.idp.count("/elsewhere"), 0);
        bench.idp.reply("/token", 200, json!(["no object"]));
        assert_eq!(
            bench.round(&settings).await,
            Err(Trouble::Answer(Reason::Format))
        );
        bench.idp.delay(Pause::from_secs(20));
        assert_eq!(bench.round(&settings).await, Err(Trouble::Unreachable));
        bench.idp.delay(Pause::ZERO);
        let later = Settings {
            revision: 2,
            ..settings
        };
        bench.idp.reply(DISCOVERY, 200, json!({}));
        assert_eq!(
            bench.round(&later).await,
            Err(Trouble::Answer(Reason::Format))
        );
        bench.finish().await;
    }

    #[keel_testkit::tokio::test]
    async fn an_overloaded_service_is_unreachable_and_any_other_refusal_is_a_refusal() {
        let bench = Bench::new().await;
        let mut oidc = bench.settings(Kind::Oidc);
        oidc.group = Some("staff".to_owned());
        let github = Settings::sample(Kind::Github, None);
        for (path, settings) in [("/userinfo", &oidc), ("/user", &github), ("/token", &oidc)] {
            for (status, trouble) in [
                (403, Trouble::Refused),
                (429, Trouble::Unreachable),
                (500, Trouble::Unreachable),
                (503, Trouble::Unreachable),
            ] {
                bench.idp.reply(path, status, json!({}));
                let outcome = bench.round(settings).await;
                assert_eq!(outcome, Err(trouble), "{path} {status}");
            }
        }
        bench.finish().await;
    }

    #[test]
    fn every_answer_that_does_not_pass_has_its_own_message_and_fills_it() {
        let text = include_str!("../../../i18n/auth/en.json");
        for reason in [
            Reason::Format,
            Reason::Algorithm,
            Reason::Key,
            Reason::Signature,
            Reason::Issuer,
            Reason::Audience,
            Reason::Expired,
            Reason::Nonce,
            Reason::Subject,
        ] {
            let error = Trouble::Answer(reason).error("Staff");
            let key = format!("auth.error.provider_answer_{}", reason.as_str());
            assert_eq!(error.key(), key);
            let missing = keel_sdk::types::unfilled(text, &key, error.params());
            assert!(
                missing.is_none_or(|missing| missing.is_empty()),
                "{error:?}"
            );
        }
    }

    #[test]
    fn a_trouble_is_a_known_error_that_names_the_service() {
        for (trouble, status, key) in [
            (Trouble::Unreachable, 503, "provider_unreachable"),
            (Trouble::Refused, 403, "provider_refused"),
            (Trouble::Answer(Reason::Nonce), 403, "provider_answer_nonce"),
            (Trouble::GroupUnknown, 403, "group_unknown"),
        ] {
            let error = trouble.error("Staff");
            assert_eq!(error.status(), status);
            assert_eq!(error.key(), format!("auth.error.{key}"));
            assert_eq!(error.params()["name"], json!("Staff"));
            let reason = error.params().get("reason").cloned();
            let named = matches!(trouble, Trouble::Answer(_)).then(|| json!("nonce"));
            assert_eq!(reason, named);
        }
    }

    #[test]
    fn the_response_names_the_issuer_where_the_service_promised_it() {
        let address = Url::parse("https://id.example").expect("an address");
        let document = |iss_parameter: bool| Document {
            issuer: "https://id.example".to_owned(),
            authorize: address.clone(),
            token: address.clone(),
            jwks: address.clone(),
            userinfo: None,
            iss_parameter,
            basic: true,
            scopes: Vec::new(),
            claims: Vec::new(),
            prompts: Vec::new(),
        };
        let oidc = Settings::sample(Kind::Oidc, Some("https://id.example"));
        let expected = |required: bool| Some(("https://id.example".to_owned(), required));
        assert_eq!(expected_iss(&oidc, Some(&document(true))), expected(true));
        assert_eq!(expected_iss(&oidc, Some(&document(false))), expected(false));
        assert_eq!(expected_iss(&oidc, None), expected(true));
        let of = |kind: Kind| expected_iss(&Settings::sample(kind, None), None);
        let github = "https://github.com/login/oauth".to_owned();
        assert_eq!(of(Kind::Github), Some((github, false)));
        assert_eq!((of(Kind::Facebook), of(Kind::Apple)), (None, None));
    }

    #[test]
    fn a_person_keeps_the_issuer_of_the_method_and_a_short_printable_label() {
        let person = |claims: Value| {
            let claims = Claims {
                subject: SUBJECT.to_owned(),
                all: claims.as_object().cloned().expect("an object"),
            };
            let told = oidc::Told {
                username: None,
                groups: None,
            };
            oidc::person(Kind::Oidc, "https://accounts.google.com", claims, told)
        };
        let bare = person(json!({ "iss": "accounts.google.com", "email": " \n", "name": "Anna" }));
        assert_eq!(bare.issuer, "https://accounts.google.com");
        assert_eq!(bare.label.as_deref(), Some("Anna"));
        let long = format!(" a\u{0}b\n{}", "é".repeat(300));
        let label = person(json!({ "email": long })).label.expect("a label");
        assert_eq!(label.chars().count(), LABEL_CAP);
        assert!(label.starts_with("abé"));
        assert_eq!(person(json!({ "email": 7, "name": "" })).label, None);
        let hidden =
            "\u{61c}\u{200b}\u{200f}\u{2028}\u{2029}\u{202a}\u{202e}\u{2060}\u{2069}\u{feff}";
        let turned = format!("\u{202e}an{hidden}na@example.org\u{2066}");
        let label = person(json!({ "email": hidden, "name": turned })).label;
        assert_eq!(label.as_deref(), Some("anna@example.org"));
    }

    #[keel_testkit::tokio::test]
    async fn a_second_sign_in_within_the_hour_reads_neither_the_document_nor_the_keys() {
        let bench = Bench::new().await;
        let settings = bench.settings(Kind::Google);
        for _ in 0..2 {
            assert!(bench.round(&settings).await.is_ok());
        }
        assert_eq!(bench.idp.count(DISCOVERY), 1);
        assert_eq!(bench.idp.count("/keys"), 1);
        let hour = now() + Duration::hours(1);
        let kept = bench.documents.of(&settings, hour).await;
        assert!(kept.is_ok());
        assert_eq!(bench.idp.count(DISCOVERY), 2);
        bench.finish().await;
    }
}
