use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::State;
use axum::http::header::{AUTHORIZATION, LOCATION};
use axum::http::{HeaderMap, Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::{Json, Router};
use base64::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use keel_sdk::chrono::{DateTime, Utc};
use keel_sdk::serde_json::{Value, json};
use keel_testkit::TestHttp;
use keel_testkit::tokio::time::sleep;
use reqwest::Url;
use ring::rand::SystemRandom;
use ring::signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair};
use sha2::{Digest, Sha256};

pub const DISCOVERY: &str = "/.well-known/openid-configuration";
pub const SUBJECT: &str = "person-1";
pub const SECRET: &str = "hush-secret";
pub const ACCESS: &str = "hush-access";

type Fields = BTreeMap<String, String>;

#[derive(Clone, Debug)]
pub struct Seen {
    pub method: String,
    pub path: String,
    pub authorization: Option<String>,
    pub query: Fields,
    pub form: Fields,
}

pub struct Idp {
    http: TestHttp,
    script: Arc<Mutex<Script>>,
}

struct Script {
    base: String,
    issuer: String,
    now: DateTime<Utc>,
    secret: Option<String>,
    signer: EcdsaKeyPair,
    published: Vec<Value>,
    header: Value,
    document: Value,
    claims: Value,
    token: Value,
    user: Value,
    grants: Vec<Fields>,
    replies: HashMap<String, Reply>,
    delay: Duration,
    slow: HashMap<String, Duration>,
    seen: Vec<Seen>,
}

#[derive(Clone)]
struct Reply {
    status: u16,
    location: Option<String>,
    body: Value,
}

impl Idp {
    pub async fn serve(now: DateTime<Utc>) -> Self {
        let signer = signer();
        let script = Arc::new(Mutex::new(Script {
            base: String::new(),
            issuer: String::new(),
            now,
            secret: Some(SECRET.to_owned()),
            published: vec![public_key(&signer, Some("k1"))],
            signer,
            header: json!({ "alg": "ES256", "kid": "k1" }),
            document: json!({}),
            claims: json!({}),
            token: json!({}),
            user: json!({}),
            grants: Vec::new(),
            replies: HashMap::new(),
            delay: Duration::ZERO,
            slow: HashMap::new(),
            seen: Vec::new(),
        }));
        let router = Router::new().fallback(answer).with_state(script.clone());
        let http = TestHttp::bind(router).await.expect("a listener");
        let idp = Self { http, script };
        idp.script().base = idp.url("");
        idp.script().issuer = idp.url("");
        idp
    }

    pub fn url(&self, path: &str) -> String {
        self.http.url(path)
    }

    pub fn at(&self, now: DateTime<Utc>) {
        self.script().now = now;
    }

    pub fn issuer(&self, issuer: &str) {
        self.script().issuer = issuer.to_owned();
    }

    pub fn secret(&self, secret: Option<&str>) {
        self.script().secret = secret.map(str::to_owned);
    }

    pub fn document(&self, changes: Value) {
        self.script().document = changes;
    }

    pub fn header(&self, header: Value) {
        self.script().header = header;
    }

    pub fn claims(&self, changes: Value) {
        self.script().claims = changes;
    }

    pub fn token(&self, changes: Value) {
        self.script().token = changes;
    }

    pub fn user(&self, changes: Value) {
        self.script().user = changes;
    }

    pub fn rotate(&self) {
        self.script().signer = signer();
    }

    pub fn publish(&self, kid: &str) {
        let mut script = self.script();
        script.published = vec![public_key(&script.signer, Some(kid))];
    }

    pub fn publish_nameless(&self) {
        let mut script = self.script();
        script.published = vec![public_key(&script.signer, None)];
    }

    pub fn delay(&self, delay: Duration) {
        self.script().delay = delay;
    }

    pub fn slow(&self, path: &str, delay: Duration) {
        self.script().slow.insert(path.to_owned(), delay);
    }

    pub fn reply(&self, path: &str, status: u16, body: Value) {
        let reply = Reply {
            status,
            location: None,
            body,
        };
        self.script().replies.insert(path.to_owned(), reply);
    }

    pub fn redirect(&self, path: &str, target: &str) {
        let reply = Reply {
            status: 302,
            location: Some(target.to_owned()),
            body: json!({}),
        };
        self.script().replies.insert(path.to_owned(), reply);
    }

    pub fn approve(&self, address: &str) -> String {
        let url = Url::parse(address).expect("an address");
        let mut script = self.script();
        script.grants.push(fields(url.query().unwrap_or_default()));
        format!("hush-code-{}", script.grants.len())
    }

    pub fn seen(&self) -> Vec<Seen> {
        self.script().seen.clone()
    }

    pub fn last(&self, path: &str) -> Seen {
        let seen = self.seen().into_iter().rfind(|seen| seen.path == path);
        seen.expect("a request")
    }

    pub fn count(&self, path: &str) -> usize {
        self.script()
            .seen
            .iter()
            .filter(|seen| seen.path.ends_with(path))
            .count()
    }

    fn script(&self) -> MutexGuard<'_, Script> {
        locked(&self.script)
    }
}

impl Script {
    fn respond(&self, seen: &Seen) -> Response {
        if let Some(reply) = self.replies.get(&seen.path) {
            return reply.clone().into_response();
        }
        let known = seen.authorization == Some(format!("Bearer {ACCESS}"));
        match seen.path.as_str() {
            path if path.ends_with(DISCOVERY) => Json(self.described()).into_response(),
            "/keys" => Json(json!({ "keys": self.published })).into_response(),
            "/token" => self.exchanged(seen),
            "/userinfo" | "/user" if known => {
                let user = json!({ "sub": SUBJECT, "id": 4711, "login": "octocat" });
                Json(merged(user, &self.user)).into_response()
            }
            "/userinfo" | "/user" => refusal(401, "invalid_token"),
            _ => refusal(404, "not_found"),
        }
    }

    fn described(&self) -> Value {
        let base = &self.base;
        let document = json!({
            "issuer": self.issuer,
            "authorization_endpoint": format!("{base}/authorize"),
            "token_endpoint": format!("{base}/token"),
            "jwks_uri": format!("{base}/keys"),
            "userinfo_endpoint": format!("{base}/userinfo"),
            "scopes_supported": ["openid", "email", "profile"],
        });
        merged(document, &self.document)
    }

    fn exchanged(&self, seen: &Seen) -> Response {
        let given = if seen.method == "GET" {
            &seen.query
        } else {
            &seen.form
        };
        let text = |name: &str| given.get(name).map(String::as_str);
        let client = match (basic(seen), text("client_id"), text("client_secret")) {
            (Some(client), None, None) => Some(client),
            (None, Some(id), Some(secret)) => Some((id.to_owned(), secret.to_owned())),
            _ => None,
        };
        let Some((client, secret)) = client else {
            return refusal(401, "invalid_client");
        };
        if self.secret.as_ref().is_some_and(|known| *known != secret) {
            return refusal(401, "invalid_client");
        }
        let grant = text("code")
            .and_then(|code| code.strip_prefix("hush-code-"))
            .and_then(|number| number.parse::<usize>().ok())
            .and_then(|number| self.grants.get(number.checked_sub(1)?));
        let Some(grant) = grant else {
            return refusal(400, "invalid_grant");
        };
        let asked = |name: &str| grant.get(name).map(String::as_str);
        let challenge = text("code_verifier")
            .map(|verifier| URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes())));
        let same = asked("client_id") == Some(client.as_str())
            && asked("redirect_uri") == text("redirect_uri")
            && asked("code_challenge") == challenge.as_deref();
        if !same {
            return refusal(400, "invalid_grant");
        }
        let issued = self.now.timestamp();
        let claims = json!({
            "iss": self.issuer,
            "aud": client,
            "sub": SUBJECT,
            "nonce": asked("nonce"),
            "iat": issued,
            "exp": issued + 3600,
        });
        let answer = json!({
            "access_token": ACCESS,
            "token_type": "Bearer",
            "id_token": self.signed(&merged(claims, &self.claims)),
        });
        Json(merged(answer, &self.token)).into_response()
    }

    fn signed(&self, claims: &Value) -> String {
        let encoded = |part: &Value| URL_SAFE_NO_PAD.encode(part.to_string());
        let signed = format!("{}.{}", encoded(&self.header), encoded(claims));
        let signature = self
            .signer
            .sign(&SystemRandom::new(), signed.as_bytes())
            .expect("a signature");
        format!("{signed}.{}", URL_SAFE_NO_PAD.encode(signature))
    }
}

impl IntoResponse for Reply {
    fn into_response(self) -> Response {
        let status = StatusCode::from_u16(self.status).expect("a status");
        let mut response = (status, Json(self.body)).into_response();
        if let Some(location) = self.location {
            let location = location.parse().expect("a header value");
            response.headers_mut().insert(LOCATION, location);
        }
        response
    }
}

async fn answer(
    State(script): State<Arc<Mutex<Script>>>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let seen = Seen {
        method: method.to_string(),
        path: uri.path().to_owned(),
        authorization: headers
            .get(AUTHORIZATION)
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned),
        query: fields(uri.query().unwrap_or_default()),
        form: fields(&String::from_utf8_lossy(&body)),
    };
    let (delay, response) = {
        let mut script = locked(&script);
        script.seen.push(seen.clone());
        let delay = script.slow.get(&seen.path).copied();
        (delay.unwrap_or(script.delay), script.respond(&seen))
    };
    sleep(delay).await;
    response
}

fn locked(script: &Mutex<Script>) -> MutexGuard<'_, Script> {
    script.lock().unwrap_or_else(PoisonError::into_inner)
}

fn signer() -> EcdsaKeyPair {
    let random = SystemRandom::new();
    let algorithm = &ECDSA_P256_SHA256_FIXED_SIGNING;
    let document = EcdsaKeyPair::generate_pkcs8(algorithm, &random).expect("a key");
    EcdsaKeyPair::from_pkcs8(algorithm, document.as_ref(), &random).expect("a key pair")
}

fn public_key(signer: &EcdsaKeyPair, kid: Option<&str>) -> Value {
    let point = signer.public_key().as_ref();
    let key = json!({
        "kty": "EC",
        "crv": "P-256",
        "x": URL_SAFE_NO_PAD.encode(&point[1..33]),
        "y": URL_SAFE_NO_PAD.encode(&point[33..]),
    });
    merged(key, &json!({ "kid": kid }))
}

fn refusal(status: u16, code: &str) -> Response {
    Reply {
        status,
        location: None,
        body: json!({ "error": code }),
    }
    .into_response()
}

fn basic(seen: &Seen) -> Option<(String, String)> {
    let encoded = seen.authorization.as_deref()?.strip_prefix("Basic ")?;
    let pair = String::from_utf8(STANDARD.decode(encoded).ok()?).ok()?;
    let (id, secret) = pair.split_once(':')?;
    let fields = fields(&format!("id={id}&secret={secret}"));
    Some((fields.get("id")?.clone(), fields.get("secret")?.clone()))
}

fn fields(encoded: &str) -> Fields {
    let url = Url::parse(&format!("http://idp.example/?{encoded}")).expect("a query");
    url.query_pairs().into_owned().collect()
}

fn merged(mut members: Value, changes: &Value) -> Value {
    let kept = members.as_object_mut().expect("an object");
    for (name, value) in changes.as_object().expect("an object") {
        if value.is_null() {
            kept.remove(name);
        } else {
            kept.insert(name.clone(), value.clone());
        }
    }
    members
}
