use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration as Pause;

use keel_sdk::chrono::{DateTime, Duration, Utc};
use keel_sdk::serde_json::Value;
use reqwest::Url;
use tokio::sync::Mutex as Turn;
use tokio::time::timeout;

use super::http::{self, Failure, Outbound};
use super::settings::{Kind, Settings};

const WELL_KNOWN: &str = "/.well-known/openid-configuration";
const BASIC: &str = "client_secret_basic";
const SHARED_DIRECTORIES: [&str; 2] = ["common", "organizations"];
const KEPT_MINUTES: i64 = 60;
const FAILED_SECONDS: i64 = 30;
const REREAD_SECONDS: i64 = 60;
const REMEMBERED_SECONDS: i64 = 30;
const GLANCE: Pause = Pause::from_millis(100);
const TOO_MANY_REQUESTS: u16 = 429;
const SERVER_ERROR: u16 = 500;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Document {
    pub issuer: String,
    pub authorize: Url,
    pub token: Url,
    pub jwks: Url,
    pub userinfo: Option<Url>,
    pub iss_parameter: bool,
    pub basic: bool,
    pub scopes: Vec<String>,
    pub claims: Vec<String>,
    pub prompts: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wrong {
    Url,
    Document,
    Mismatch,
    MultiTenant,
}

impl Wrong {
    pub const fn as_str(self) -> &'static str {
        match self {
            Wrong::Url => "url",
            Wrong::Document => "document",
            Wrong::Mismatch => "mismatch",
            Wrong::MultiTenant => "multi_tenant",
        }
    }

    pub const fn error_key(self) -> &'static str {
        match self {
            Wrong::Url => "auth.error.issuer_url",
            Wrong::Document => "auth.error.issuer_document",
            Wrong::Mismatch => "auth.error.issuer_mismatch",
            Wrong::MultiTenant => "auth.error.issuer_multi_tenant",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    Unreachable,
    Wrong(Wrong),
}

impl From<Wrong> for Fault {
    fn from(wrong: Wrong) -> Self {
        Fault::Wrong(wrong)
    }
}

impl From<Failure> for Fault {
    fn from(failure: Failure) -> Self {
        if unanswered(&failure) {
            Fault::Unreachable
        } else {
            Fault::Wrong(Wrong::Document)
        }
    }
}

pub fn unanswered(failure: &Failure) -> bool {
    matches!(
        failure,
        Failure::Unreachable
            | Failure::Refused {
                status: TOO_MANY_REQUESTS | SERVER_ERROR..,
                ..
            }
    )
}

#[derive(Default)]
pub struct Documents {
    methods: Mutex<HashMap<String, Method>>,
    remembered: Mutex<HashMap<(&'static str, String), Remembered>>,
}

struct Method {
    revision: i64,
    issuer: Option<String>,
    until: DateTime<Utc>,
    shelf: Arc<Turn<Shelf>>,
}

struct Remembered {
    document: Document,
    until: DateTime<Utc>,
}

#[derive(Default)]
struct Shelf {
    document: Option<Kept<Document>>,
    keys: Option<Kept<Value>>,
    reread: Option<DateTime<Utc>>,
}

struct Kept<T> {
    outcome: Result<Arc<T>, Fault>,
    until: DateTime<Utc>,
}

impl<T> Kept<T> {
    fn new(outcome: Result<Arc<T>, Fault>, now: DateTime<Utc>) -> Self {
        let lifetime = match outcome {
            Ok(_) => Duration::minutes(KEPT_MINUTES),
            Err(_) => Duration::seconds(FAILED_SECONDS),
        };
        Self {
            outcome,
            until: now + lifetime,
        }
    }

    fn standing(slot: Option<&Self>, now: DateTime<Utc>) -> Option<Result<Arc<T>, Fault>> {
        slot.filter(|kept| kept.until > now)
            .map(|kept| kept.outcome.clone())
    }
}

impl Shelf {
    async fn reread(
        &mut self,
        jwks: &Url,
        now: DateTime<Utc>,
    ) -> Result<Option<Arc<Value>>, Fault> {
        let next = self
            .reread
            .map(|last| last + Duration::seconds(REREAD_SECONDS));
        if next.is_some_and(|next| now < next) {
            return Ok(None);
        }
        self.reread = Some(now);
        let keys = Arc::new(read_keys(jwks).await?);
        self.keys = Some(Kept::new(Ok(keys.clone()), now));
        Ok(Some(keys))
    }
}

impl Documents {
    pub async fn of(
        &self,
        settings: &Settings,
        now: DateTime<Utc>,
    ) -> Result<Arc<Document>, Fault> {
        let shelf = self.shelf(settings, now);
        let mut shelf = shelf.lock().await;
        if let Some(outcome) = Kept::standing(shelf.document.as_ref(), now) {
            return outcome;
        }
        let outcome = read_named(settings).await.map(Arc::new);
        shelf.document = Some(Kept::new(outcome.clone(), now));
        outcome
    }

    pub async fn kept(
        &self,
        settings: &Settings,
        now: DateTime<Utc>,
    ) -> Result<Arc<Document>, Fault> {
        let shelf = self.shelf(settings, now);
        let shelf = timeout(GLANCE, shelf.lock())
            .await
            .map_err(|_| Fault::Unreachable)?;
        Kept::standing(shelf.document.as_ref(), now).unwrap_or(Err(Fault::Unreachable))
    }

    pub async fn keys(
        &self,
        settings: &Settings,
        jwks: &Url,
        kid: Option<&str>,
        now: DateTime<Utc>,
    ) -> Result<Arc<Value>, Fault> {
        let shelf = self.shelf(settings, now);
        let mut shelf = shelf.lock().await;
        match Kept::standing(shelf.keys.as_ref(), now) {
            Some(Ok(keys)) if kid.is_some_and(|kid| !names(&keys, kid)) => {
                Ok(shelf.reread(jwks, now).await?.unwrap_or(keys))
            }
            Some(outcome) => outcome,
            None => {
                let outcome = read_keys(jwks).await.map(Arc::new);
                shelf.keys = Some(Kept::new(outcome.clone(), now));
                outcome
            }
        }
    }

    pub async fn newer_keys(
        &self,
        settings: &Settings,
        jwks: &Url,
        stale: &Arc<Value>,
        now: DateTime<Utc>,
    ) -> Result<Option<Arc<Value>>, Fault> {
        let shelf = self.shelf(settings, now);
        let mut shelf = shelf.lock().await;
        match Kept::standing(shelf.keys.as_ref(), now) {
            Some(Ok(keys)) if !Arc::ptr_eq(&keys, stale) => Ok(Some(keys)),
            _ => shelf.reread(jwks, now).await,
        }
    }

    pub fn forget(&self, id: &str) {
        self.methods().remove(id);
    }

    pub fn remember(&self, kind: Kind, entered: &str, document: Document, now: DateTime<Utc>) {
        let mut remembered = self.remembered();
        remembered.retain(|_, held| held.until > now);
        remembered.insert(
            (kind.as_str(), entered.to_owned()),
            Remembered {
                document,
                until: now + Duration::seconds(REMEMBERED_SECONDS),
            },
        );
    }

    pub fn recall(&self, kind: Kind, entered: &str, now: DateTime<Utc>) -> Option<Document> {
        self.remembered()
            .get(&(kind.as_str(), entered.to_owned()))
            .filter(|held| held.until > now)
            .map(|held| held.document.clone())
    }

    fn shelf(&self, settings: &Settings, now: DateTime<Utc>) -> Arc<Turn<Shelf>> {
        let until = now + Duration::minutes(KEPT_MINUTES);
        let mut methods = self.methods();
        methods.retain(|_, method| method.until > now);
        match methods.get_mut(&settings.id) {
            Some(method)
                if method.revision == settings.revision && method.issuer == settings.issuer =>
            {
                method.until = until;
                method.shelf.clone()
            }
            _ => {
                let shelf = Arc::<Turn<Shelf>>::default();
                methods.insert(
                    settings.id.clone(),
                    Method {
                        revision: settings.revision,
                        issuer: settings.issuer.clone(),
                        until,
                        shelf: shelf.clone(),
                    },
                );
                shelf
            }
        }
    }

    fn methods(&self) -> MutexGuard<'_, HashMap<String, Method>> {
        self.methods.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn remembered(&self) -> MutexGuard<'_, HashMap<(&'static str, String), Remembered>> {
        self.remembered
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }
}

pub async fn probe(kind: Kind, entered: &str) -> Result<Document, Fault> {
    let issuer = issuer_url(entered)?;
    if kind == Kind::Microsoft && names_a_shared_directory(&issuer) {
        return Err(Wrong::MultiTenant.into());
    }
    let document = read_document(entered, &issuer).await?;
    settled(kind, entered, &issuer, &document.issuer)?;
    Ok(document)
}

async fn read_named(settings: &Settings) -> Result<Document, Fault> {
    let named = settings.issuer.as_deref().ok_or(Wrong::Url)?;
    let document = read_document(named, &issuer_url(named)?).await?;
    if document.issuer != named {
        return Err(Wrong::Mismatch.into());
    }
    Ok(document)
}

async fn read_document(named: &str, issuer: &Url) -> Result<Document, Fault> {
    let base = named.strip_suffix('/').unwrap_or(named);
    let address = http::allowed(&format!("{base}{WELL_KNOWN}")).ok_or(Wrong::Url)?;
    let members = Outbound::new()?.get(&address, None).await?;
    Ok(parsed(&members, issuer)?)
}

async fn read_keys(jwks: &Url) -> Result<Value, Fault> {
    let keys = Outbound::new()?.get(jwks, None).await?;
    if !keys.get("keys").is_some_and(Value::is_array) {
        return Err(Wrong::Document.into());
    }
    Ok(keys)
}

fn issuer_url(named: &str) -> Result<Url, Wrong> {
    http::allowed(named)
        .filter(|url| url.query().is_none())
        .ok_or(Wrong::Url)
}

fn names_a_shared_directory(issuer: &Url) -> bool {
    let directory = issuer
        .path_segments()
        .and_then(|mut segments| segments.next());
    directory.is_some_and(|directory| {
        SHARED_DIRECTORIES
            .iter()
            .any(|shared| shared.eq_ignore_ascii_case(directory))
    })
}

fn settled(kind: Kind, entered: &str, issuer: &Url, told: &str) -> Result<(), Wrong> {
    if kind == Kind::Microsoft {
        if told.contains('{') {
            return Err(Wrong::MultiTenant);
        }
        let same_host = issuer_url(told).is_ok_and(|told| told.origin() == issuer.origin());
        return same_host.then_some(()).ok_or(Wrong::Mismatch);
    }
    let same = told == entered
        || told.strip_suffix('/') == Some(entered)
        || entered.strip_suffix('/') == Some(told);
    same.then_some(()).ok_or(Wrong::Mismatch)
}

fn parsed(members: &Value, issuer: &Url) -> Result<Document, Wrong> {
    let text = |name: &str| members.get(name).and_then(Value::as_str);
    let address = |name: &str| {
        text(name)
            .and_then(|value| http::allowed_from(value, issuer))
            .ok_or(Wrong::Document)
    };
    let list = |name: &str| {
        let all = members.get(name)?.as_array()?;
        Some(
            all.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect::<Vec<_>>(),
        )
    };
    let userinfo = match members.get("userinfo_endpoint") {
        None | Some(Value::Null) => None,
        Some(_) => Some(address("userinfo_endpoint")?),
    };
    Ok(Document {
        issuer: text("issuer").ok_or(Wrong::Document)?.to_owned(),
        authorize: address("authorization_endpoint")?,
        token: address("token_endpoint")?,
        jwks: address("jwks_uri")?,
        userinfo,
        iss_parameter: members.get("authorization_response_iss_parameter_supported")
            == Some(&Value::Bool(true)),
        basic: list("token_endpoint_auth_methods_supported")
            .is_none_or(|methods| methods.iter().any(|method| method == BASIC)),
        scopes: list("scopes_supported").unwrap_or_default(),
        claims: list("claims_supported").unwrap_or_default(),
        prompts: list("prompt_values_supported").unwrap_or_default(),
    })
}

fn names(keys: &Value, kid: &str) -> bool {
    keys.get("keys")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .any(|key| key.get("kid").and_then(Value::as_str) == Some(kid))
}

#[cfg(test)]
mod tests {
    use std::time::Duration as Pause;

    use keel_sdk::futures::future::join_all;
    use keel_sdk::serde_json::json;
    use keel_testkit::Harness;

    use super::super::idp::{DISCOVERY, Idp};
    use super::*;

    const WRONG_DOCUMENT: Fault = Fault::Wrong(Wrong::Document);
    const MISMATCH: Fault = Fault::Wrong(Wrong::Mismatch);
    const MULTI_TENANT: Fault = Fault::Wrong(Wrong::MultiTenant);

    fn now() -> DateTime<Utc> {
        "2026-12-25T09:00:00Z".parse().expect("an instant")
    }

    async fn serving() -> (Harness, Idp) {
        (Harness::new().boot().await, Idp::serve(now()).await)
    }

    fn oidc(issuer: &str) -> Settings {
        Settings::sample(Kind::Oidc, Some(issuer))
    }

    #[test]
    fn every_way_an_issuer_does_not_fit_has_its_own_message() {
        let text = include_str!("../../../i18n/auth/en.json");
        for wrong in [
            Wrong::Url,
            Wrong::Document,
            Wrong::Mismatch,
            Wrong::MultiTenant,
        ] {
            let key = wrong.error_key();
            assert_eq!(key, format!("auth.error.issuer_{}", wrong.as_str()));
            assert_eq!(
                keel_testkit::unfilled(text, key, &Default::default()),
                Some(Vec::new()),
                "{key}"
            );
        }
    }

    #[keel_testkit::tokio::test]
    async fn a_trailing_slash_is_forgiven_when_a_method_is_made_and_never_at_a_sign_in() {
        let (harness, idp) = serving().await;
        let bare = idp.url("");
        let slashed = format!("{bare}/");
        let documents = Documents::default();
        idp.issuer(&slashed);
        for entered in [&bare, &slashed] {
            let read = probe(Kind::Oidc, entered).await.expect("a document");
            assert_eq!(read.issuer, slashed);
        }
        assert_eq!(documents.of(&oidc(&bare), now()).await, Err(MISMATCH));
        let mut stored = oidc(&slashed);
        stored.revision = 2;
        assert!(documents.of(&stored, now()).await.is_ok());
        for foreign in ["https://id.example", &format!("{slashed}/"), &idp.url("/a")] {
            idp.issuer(foreign);
            assert_eq!(probe(Kind::Oidc, &bare).await, Err(MISMATCH), "{foreign}");
        }
        for entered in ["", "id.example", "http://10.0.0.1", &format!("{bare}?a=b")] {
            let refused = probe(Kind::Oidc, entered).await;
            assert_eq!(refused, Err(Fault::Wrong(Wrong::Url)), "{entered}");
        }
        harness.finish().await;
    }

    #[keel_testkit::tokio::test]
    async fn a_directory_shared_by_many_is_refused_and_a_single_one_keeps_the_issuer_it_names() {
        let (harness, idp) = serving().await;
        let entered = |tenant: &str| idp.url(&format!("/{tenant}/v2.0"));
        for shared in ["common", "organizations", "Common"] {
            let refused = probe(Kind::Microsoft, &entered(shared)).await;
            assert_eq!(refused, Err(MULTI_TENANT), "{shared}");
        }
        assert_eq!(idp.count(DISCOVERY), 0);
        let named = idp.url("/9188040d-6c67-4c5b-b112-36a304b66dad/v2.0");
        idp.issuer(&named);
        let read = probe(Kind::Microsoft, &entered("contoso.example")).await;
        assert_eq!(read.map(|document| document.issuer), Ok(named));
        for (told, wrong) in [
            (idp.url("/{tenantid}/v2.0"), MULTI_TENANT),
            ("https://id.example/a/v2.0".to_owned(), MISMATCH),
        ] {
            idp.issuer(&told);
            let refused = probe(Kind::Microsoft, &entered("contoso.example")).await;
            assert_eq!(refused, Err(wrong), "{told}");
        }
        harness.finish().await;
    }

    #[test]
    fn a_document_names_every_address_and_none_of_them_leads_inside() {
        let issuer = Url::parse("https://id.example").expect("an issuer");
        let with = |name: &str, value: Value| {
            let mut members = json!({
                "issuer": "https://id.example",
                "authorization_endpoint": "https://id.example/authorize",
                "token_endpoint": "https://id.example/token",
                "jwks_uri": "https://keys.example/keys",
            });
            members[name] = value;
            parsed(&members, &issuer)
        };
        let plain = with("userinfo_endpoint", Value::Null).expect("a document");
        assert!(plain.basic && !plain.iss_parameter && plain.userinfo.is_none());
        assert!(plain.scopes.is_empty() && plain.prompts.is_empty());
        for name in [
            "authorization_endpoint",
            "token_endpoint",
            "jwks_uri",
            "userinfo_endpoint",
        ] {
            for inside in [
                "http://127.0.0.1/a",
                "http://10.0.0.1/a",
                "https://a@b.example",
            ] {
                assert_eq!(with(name, json!(inside)), Err(Wrong::Document), "{name}");
            }
        }
        for name in [
            "issuer",
            "authorization_endpoint",
            "token_endpoint",
            "jwks_uri",
        ] {
            assert_eq!(with(name, Value::Null), Err(Wrong::Document), "{name}");
        }
        let methods = |all: Value| with("token_endpoint_auth_methods_supported", all);
        let basic = |all: Value| methods(all).map(|document| document.basic);
        assert_eq!(basic(json!(["client_secret_post", BASIC])), Ok(true));
        assert_eq!(basic(json!(["client_secret_post"])), Ok(false));
    }

    #[keel_testkit::tokio::test]
    async fn a_document_that_leads_inside_the_network_gets_no_further_request() {
        let (harness, idp) = serving().await;
        idp.document(json!({ "token_endpoint": "http://10.0.0.1/token" }));
        let documents = Documents::default();
        let settings = oidc(&idp.url(""));
        assert_eq!(documents.of(&settings, now()).await, Err(WRONG_DOCUMENT));
        assert_eq!(documents.of(&settings, now()).await, Err(WRONG_DOCUMENT));
        assert_eq!(idp.seen().len(), 1);
        let later = now() + Duration::seconds(FAILED_SECONDS);
        idp.document(json!({}));
        assert!(documents.of(&settings, later).await.is_ok());
        harness.finish().await;
    }

    #[keel_testkit::tokio::test]
    async fn twenty_sign_ins_at_once_read_one_document_and_share_its_outcome() {
        let (harness, idp) = serving().await;
        idp.delay(Pause::from_millis(100));
        let documents = Documents::default();
        let settings = oidc(&idp.url(""));
        let all = join_all((0..20).map(|_| documents.of(&settings, now()))).await;
        assert!(all.iter().all(Result::is_ok));
        assert_eq!(idp.count(DISCOVERY), 1);
        idp.reply(DISCOVERY, 503, json!({}));
        let later = now() + Duration::minutes(KEPT_MINUTES);
        let all = join_all((0..20).map(|_| documents.of(&settings, later))).await;
        assert!(all.iter().all(|one| *one == Err(Fault::Unreachable)));
        assert_eq!(idp.count(DISCOVERY), 2);
        harness.finish().await;
    }

    #[keel_testkit::tokio::test]
    async fn a_document_belongs_to_one_revision_and_issuer_and_is_forgotten_on_demand() {
        let (harness, idp) = serving().await;
        let documents = Documents::default();
        let mut settings = oidc(&idp.url(""));
        let almost = now() + Duration::minutes(KEPT_MINUTES) - Duration::seconds(1);
        for at in [now(), almost] {
            documents.of(&settings, at).await.expect("a document");
        }
        assert_eq!(idp.count(DISCOVERY), 1);
        settings.revision += 1;
        documents.of(&settings, now()).await.expect("a document");
        assert_eq!(idp.count(DISCOVERY), 2);
        documents.forget("google");
        documents.of(&settings, now()).await.expect("a document");
        assert_eq!(idp.count(DISCOVERY), 2);
        documents.forget(&settings.id);
        documents.of(&settings, now()).await.expect("a document");
        assert_eq!(idp.count(DISCOVERY), 3);
        let other = idp.url("/other");
        idp.issuer(&other);
        settings.issuer = Some(other.clone());
        let read = documents.of(&settings, now()).await.expect("a document");
        assert_eq!(read.issuer, other);
        assert_eq!(idp.count(DISCOVERY), 4);
        harness.finish().await;
    }

    #[keel_testkit::tokio::test]
    async fn an_address_without_a_document_differs_from_a_service_that_is_down() {
        let (harness, idp) = serving().await;
        let entered = idp.url("");
        for (status, fault) in [
            (404, WRONG_DOCUMENT),
            (429, Fault::Unreachable),
            (500, Fault::Unreachable),
        ] {
            idp.reply(DISCOVERY, status, json!({}));
            assert_eq!(probe(Kind::Oidc, &entered).await, Err(fault), "{status}");
        }
        harness.finish().await;
    }

    #[keel_testkit::tokio::test]
    async fn an_unknown_key_is_looked_for_once_a_minute_and_a_lost_answer_keeps_the_known_ones() {
        let (harness, idp) = serving().await;
        let documents = Documents::default();
        let settings = oidc(&idp.url(""));
        let jwks = Url::parse(&idp.url("/keys")).expect("an address");
        let first = documents.keys(&settings, &jwks, Some("k1"), now()).await;
        let first = first.expect("the keys");
        for _ in 0..2 {
            let kept = documents.keys(&settings, &jwks, Some("k2"), now()).await;
            assert_eq!(kept.as_ref(), Ok(&first));
        }
        assert_eq!(idp.count("/keys"), 2);
        let newer = documents.newer_keys(&settings, &jwks, &first, now()).await;
        let newer = newer.expect("no failure").expect("the keys read since");
        let none = documents.newer_keys(&settings, &jwks, &newer, now()).await;
        assert_eq!(none, Ok(None));
        assert_eq!(idp.count("/keys"), 2);
        let later = now() + Duration::seconds(REREAD_SECONDS);
        idp.reply("/keys", 503, json!({}));
        let lost = documents.keys(&settings, &jwks, Some("k2"), later).await;
        assert_eq!(lost, Err(Fault::Unreachable));
        let known = documents.keys(&settings, &jwks, Some("k1"), later).await;
        assert_eq!(known, Ok(first));
        assert_eq!(idp.count("/keys"), 3);
        harness.finish().await;
    }

    #[test]
    fn a_document_read_ahead_is_remembered_for_half_a_minute_under_its_kind_and_address() {
        let documents = Documents::default();
        let address = Url::parse("https://id.example").expect("an address");
        let document = Document {
            issuer: "https://id.example".to_owned(),
            authorize: address.clone(),
            token: address.clone(),
            jwks: address,
            userinfo: None,
            iss_parameter: false,
            basic: true,
            scopes: Vec::new(),
            claims: Vec::new(),
            prompts: Vec::new(),
        };
        let entered = "https://id.example/";
        documents.remember(Kind::Microsoft, entered, document.clone(), now());
        let recalled = |kind: Kind, entered: &str, seconds: i64| {
            documents.recall(kind, entered, now() + Duration::seconds(seconds))
        };
        assert_eq!(recalled(Kind::Microsoft, entered, 29), Some(document));
        assert_eq!(recalled(Kind::Microsoft, entered, 30), None);
        assert_eq!(recalled(Kind::Microsoft, "https://id.example", 0), None);
        assert_eq!(recalled(Kind::Oidc, entered, 0), None);
    }
}
