use std::time::Duration;

use keel_sdk::Secret;
use keel_sdk::serde_json::{self, Map, Value};
use reqwest::header::{ACCEPT, CONTENT_TYPE};
use reqwest::redirect::Policy;
use reqwest::{RequestBuilder, Response, StatusCode, Url};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(2);
const TIMEOUT: Duration = Duration::from_secs(3);
const BODY_CAP: usize = 256 << 10;
const CODE_CAP: usize = 64;
const JSON: &str = "application/json";
const FORM: &str = "application/x-www-form-urlencoded";
const ERROR_MEMBER: &str = "error";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Failure {
    Unreachable,
    Refused { status: u16, code: Option<String> },
    Format,
}

pub struct Outbound {
    client: reqwest::Client,
}

enum Unread {
    Broken(reqwest::Error),
    TooLarge,
}

impl Outbound {
    pub fn new() -> Result<Self, Failure> {
        let client = reqwest::Client::builder()
            .user_agent(format!("keel/{}", crate::VERSION))
            .connect_timeout(CONNECT_TIMEOUT)
            .timeout(TIMEOUT)
            .redirect(Policy::none())
            .build()
            .map_err(|error| unreachable("client", error))?;
        Ok(Self { client })
    }

    pub async fn get(&self, url: &Url, bearer: Option<&Secret>) -> Result<Value, Failure> {
        let mut request = self.client.get(url.clone());
        if let Some(token) = bearer {
            request = request.bearer_auth(token.expose());
        }
        answer("get", request).await
    }

    pub async fn get_secret(&self, url: Url) -> Result<Value, Failure> {
        answer("get_secret", self.client.get(url)).await
    }

    pub async fn form(
        &self,
        url: &Url,
        fields: &[(&str, &str)],
        basic: Option<(&str, &Secret)>,
    ) -> Result<Value, Failure> {
        let mut request = self
            .client
            .post(url.clone())
            .header(CONTENT_TYPE, FORM)
            .body(encoded_pairs(url, fields));
        if let Some((id, secret)) = basic {
            request = request.basic_auth(
                encoded_word(url, id),
                Some(encoded_word(url, secret.expose())),
            );
        }
        answer("form", request).await
    }
}

pub fn allowed(value: &str) -> Option<Url> {
    let url = Url::parse(value).ok()?;
    let host = url.host_str()?;
    let scheme = match url.scheme() {
        "https" => true,
        "http" => cfg!(debug_assertions) && matches!(host, "localhost" | "127.0.0.1" | "[::1]"),
        _ => false,
    };
    let bare = url.username().is_empty() && url.password().is_none() && url.fragment().is_none();
    (scheme && bare).then_some(url)
}

pub fn allowed_from(value: &str, issuer: &Url) -> Option<Url> {
    allowed(value).filter(|url| url.scheme() == "https" || issuer.scheme() == "http")
}

async fn answer(operation: &'static str, request: RequestBuilder) -> Result<Value, Failure> {
    let response = request
        .header(ACCEPT, JSON)
        .send()
        .await
        .map_err(|error| unreachable(operation, error))?;
    let status = response.status();
    if status.is_redirection() {
        return Err(refused(operation, status, None));
    }
    let body = read(response).await;
    if !status.is_success() {
        let code = body
            .ok()
            .and_then(|body| members(&body))
            .and_then(|members| code_of(&members));
        return Err(refused(operation, status, code));
    }
    let members = match body {
        Ok(body) => members(&body),
        Err(Unread::TooLarge) => None,
        Err(Unread::Broken(error)) => return Err(unreachable(operation, error)),
    };
    let Some(members) = members else {
        tracing::warn!(
            operation,
            status = status.as_u16(),
            "an outside service answered with something other than a small JSON object"
        );
        return Err(Failure::Format);
    };
    if members.contains_key(ERROR_MEMBER) {
        return Err(refused(operation, status, code_of(&members)));
    }
    Ok(Value::Object(members))
}

async fn read(mut response: Response) -> Result<Vec<u8>, Unread> {
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(Unread::Broken)? {
        if body.len() + chunk.len() > BODY_CAP {
            return Err(Unread::TooLarge);
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

fn members(body: &[u8]) -> Option<Map<String, Value>> {
    serde_json::from_slice(body).ok()
}

fn code_of(members: &Map<String, Value>) -> Option<String> {
    members
        .get(ERROR_MEMBER)
        .and_then(Value::as_str)
        .filter(|code| {
            (1..=CODE_CAP).contains(&code.len())
                && code
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte == b'_')
        })
        .map(str::to_owned)
}

fn refused(operation: &'static str, status: StatusCode, code: Option<String>) -> Failure {
    let status = status.as_u16();
    tracing::warn!(
        operation,
        status,
        code = code.as_deref(),
        "an outside service refused a request"
    );
    Failure::Refused { status, code }
}

fn unreachable(operation: &'static str, error: reqwest::Error) -> Failure {
    tracing::warn!(
        operation,
        timeout = error.is_timeout(),
        connect = error.is_connect(),
        error = %error.without_url(),
        "an outside service could not be reached"
    );
    Failure::Unreachable
}

fn encoded_pairs(url: &Url, fields: &[(&str, &str)]) -> String {
    let mut carrier = url.clone();
    carrier.set_query(None);
    carrier.query_pairs_mut().extend_pairs(fields);
    carrier.query().unwrap_or_default().to_owned()
}

fn encoded_word(url: &Url, word: &str) -> String {
    let mut carrier = url.clone();
    carrier.set_query(None);
    carrier.query_pairs_mut().append_key_only(word);
    carrier.query().unwrap_or_default().to_owned()
}

#[cfg(test)]
mod tests {
    use std::convert::Infallible;
    use std::fmt::{self, Write};
    use std::sync::{Arc, Mutex, PoisonError};

    use axum::Router;
    use axum::body::{Body, Bytes};
    use axum::http::HeaderMap;
    use axum::routing::{any, get, post};
    use futures::{StreamExt, stream};
    use keel_sdk::serde_json::json;
    use keel_testkit::tokio::sync::mpsc;
    use keel_testkit::tokio::time::timeout;
    use keel_testkit::{Harness, TestHttp};
    use tracing::field::{Field, Visit};
    use tracing::span::{Attributes, Id, Record};
    use tracing::{Dispatch, Event, Metadata, Subscriber};

    use super::*;

    const PATIENCE: Duration = Duration::from_secs(20);
    const SILENCE: Duration = Duration::from_secs(10);

    #[derive(Clone, Default)]
    struct Lines(Arc<Mutex<String>>);

    impl Lines {
        fn text(&self) -> String {
            self.0
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone()
        }
    }

    impl Visit for Lines {
        fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
            let mut text = self.0.lock().unwrap_or_else(PoisonError::into_inner);
            writeln!(text, "{field}={value:?}").expect("a line");
        }
    }

    impl Subscriber for Lines {
        fn enabled(&self, metadata: &Metadata<'_>) -> bool {
            metadata.target().starts_with("keel_system")
        }

        fn new_span(&self, _: &Attributes<'_>) -> Id {
            Id::from_u64(1)
        }

        fn record(&self, _: &Id, _: &Record<'_>) {}

        fn record_follows_from(&self, _: &Id, _: &Id) {}

        fn event(&self, event: &Event<'_>) {
            event.record(&mut self.clone());
        }

        fn enter(&self, _: &Id) {}

        fn exit(&self, _: &Id) {}
    }

    struct Ended(mpsc::UnboundedSender<()>);

    impl Drop for Ended {
        fn drop(&mut self) {
            self.0.send(()).expect("the test listens");
        }
    }

    async fn serving(router: Router) -> (Harness, TestHttp, Outbound) {
        let harness = Harness::new().boot().await;
        let http = TestHttp::bind(router).await.expect("a listener");
        let outbound = Outbound::new().expect("a client");
        (harness, http, outbound)
    }

    fn url(http: &TestHttp, path: &str) -> Url {
        allowed(&http.url(path)).expect("a loopback address")
    }

    #[test]
    fn an_address_is_https_without_credentials_or_a_fragment_and_http_only_on_loopback() {
        for accepted in [
            "https://id.example",
            "https://id.example:8443/keys?p=1",
            "http://localhost:9000",
            "http://127.0.0.1:9000/keys",
            "http://[::1]:9000",
        ] {
            assert!(allowed(accepted).is_some(), "{accepted}");
        }
        for refused in [
            "",
            "id.example",
            "file:///etc/keel",
            "ftp://id.example",
            "http://id.example",
            "http://10.0.0.1",
            "http://127.0.0.2",
            "http://localhost.evil",
            "https://user@id.example",
            "https://:secret@id.example",
            "https://id.example/#top",
        ] {
            assert!(allowed(refused).is_none(), "{refused}");
        }
        let outside = allowed("https://id.example").expect("an issuer");
        let inside = allowed("http://127.0.0.1:9000").expect("an issuer");
        assert!(allowed_from("http://127.0.0.1", &outside).is_none());
        assert!(allowed_from("https://keys.example", &outside).is_some());
        assert!(allowed_from("http://127.0.0.1", &inside).is_some());
        assert!(allowed_from("http://10.0.0.1", &inside).is_none());
    }

    #[keel_testkit::tokio::test]
    async fn a_redirect_is_a_refusal_and_is_not_followed() {
        let (followed, mut follows) = mpsc::unbounded_channel();
        let router = Router::new()
            .route(
                "/start",
                any(|| async { (StatusCode::FOUND, [("location", "/target")], "{}") }),
            )
            .route(
                "/target",
                any(move || async move {
                    followed.send(()).expect("the test listens");
                    "{}"
                }),
            );
        let (harness, http, outbound) = serving(router).await;
        let start = url(&http, "/start");
        let refusal = Err(Failure::Refused {
            status: 302,
            code: None,
        });
        assert_eq!(outbound.get(&start, None).await, refusal);
        assert_eq!(outbound.get_secret(start.clone()).await, refusal);
        assert_eq!(outbound.form(&start, &[], None).await, refusal);
        assert!(follows.try_recv().is_err());
        harness.finish().await;
    }

    #[keel_testkit::tokio::test]
    async fn an_endless_answer_is_refused_at_the_cap_and_its_connection_is_closed() {
        let (sending, mut dropped) = mpsc::unbounded_channel();
        let router = Router::new()
            .route(
                "/endless",
                get(move || async move {
                    let chunks = stream::unfold(Ended(sending), |ended| async move {
                        let chunk = Bytes::from_static(&[b' '; 4096]);
                        Some((Ok::<_, Infallible>(chunk), ended))
                    });
                    Body::from_stream(chunks)
                }),
            )
            .route(
                "/brim",
                get(|| async { format!("{{}}{}", " ".repeat(BODY_CAP - 2)) }),
            )
            .route("/list", get(|| async { "[]" }));
        let (harness, http, outbound) = serving(router).await;
        assert_eq!(
            outbound.get(&url(&http, "/endless"), None).await,
            Err(Failure::Format)
        );
        let ended = timeout(PATIENCE, dropped.recv()).await;
        assert_eq!(ended.expect("the body is dropped"), Some(()));
        assert_eq!(
            outbound.get(&url(&http, "/brim"), None).await,
            Ok(json!({}))
        );
        assert_eq!(
            outbound.get(&url(&http, "/list"), None).await,
            Err(Failure::Format)
        );
        harness.finish().await;
    }

    #[keel_testkit::tokio::test]
    async fn an_answer_that_falls_silent_after_its_first_piece_is_unreachable_in_time() {
        let router = Router::new().route(
            "/silent",
            get(|| async {
                let first = stream::iter([Ok::<_, Infallible>(Bytes::from_static(b"{"))]);
                Body::from_stream(first.chain(stream::pending()))
            }),
        );
        let (harness, http, outbound) = serving(router).await;
        let silent = url(&http, "/silent");
        let answered = timeout(SILENCE, outbound.get(&silent, None)).await;
        assert_eq!(
            answered.expect("the request has its own limit"),
            Err(Failure::Unreachable)
        );
        harness.finish().await;
    }

    #[keel_testkit::tokio::test]
    async fn a_failure_and_its_log_line_name_neither_the_address_nor_the_words_of_the_service() {
        let router = Router::new()
            .route(
                "/bad",
                any(|| async {
                    (
                        StatusCode::BAD_REQUEST,
                        r#"{"error":"invalid_grant","error_description":"hush-words"}"#,
                    )
                }),
            )
            .route(
                "/fine",
                any(|| async { r#"{"error":"hush words","error_description":"hush-words"}"# }),
            );
        let (harness, http, outbound) = serving(router).await;
        let lines = Lines::default();
        let beside = Dispatch::new(lines.clone());
        let watching = tracing::subscriber::set_default(lines.clone());
        let secret = Secret::new("hush-secret");
        let bad = outbound
            .form(
                &url(&http, "/bad"),
                &[("code", "hush-code")],
                Some(("client", &secret)),
            )
            .await
            .expect_err("a refusal");
        let fine = outbound
            .get(&url(&http, "/fine?key=hush-query"), Some(&secret))
            .await
            .expect_err("a refusal");
        let closed = allowed("http://127.0.0.1:1/?key=hush-query").expect("an address");
        let nobody = outbound.get_secret(closed).await.expect_err("no listener");
        drop((watching, beside));
        assert_eq!(
            bad,
            Failure::Refused {
                status: 400,
                code: Some("invalid_grant".to_owned())
            }
        );
        assert_eq!(
            fine,
            Failure::Refused {
                status: 200,
                code: None
            }
        );
        assert_eq!(nobody, Failure::Unreachable);
        let logged = lines.text();
        assert!(logged.contains("code=\"invalid_grant\""), "{logged}");
        assert!(logged.contains("operation=\"get_secret\""), "{logged}");
        assert!(logged.contains("connect=true"), "{logged}");
        assert!(logged.contains("timeout=false"), "{logged}");
        let seen = format!("{logged}{bad:?}{fine:?}{nobody:?}");
        assert!(
            !seen.contains("hush") && !seen.contains("127.0.0.1"),
            "{seen}"
        );
        harness.finish().await;
    }

    #[keel_testkit::tokio::test]
    async fn a_client_name_and_its_secret_are_form_encoded_before_basic() {
        let echo = |headers: HeaderMap, body: String| async move {
            let text = |name: &str| {
                headers
                    .get(name)
                    .and_then(|value| value.to_str().ok())
                    .map(str::to_owned)
            };
            axum::Json(json!({
                "authorization": text("authorization"),
                "accept": text("accept"),
                "type": text("content-type"),
                "agent": text("user-agent"),
                "body": body,
            }))
        };
        let (harness, http, outbound) = serving(Router::new().route("/token", post(echo))).await;
        let answered = outbound
            .form(
                &url(&http, "/token?kept=1"),
                &[("code", "a b&c=d"), ("scope", "é")],
                Some(("id:1", &Secret::new("p+q %"))),
            )
            .await;
        assert_eq!(
            answered,
            Ok(json!({
                "authorization": "Basic aWQlM0ExOnAlMkJxKyUyNQ==",
                "accept": "application/json",
                "type": "application/x-www-form-urlencoded",
                "agent": format!("keel/{}", crate::VERSION),
                "body": "code=a+b%26c%3Dd&scope=%C3%A9",
            }))
        );
        harness.finish().await;
    }
}
