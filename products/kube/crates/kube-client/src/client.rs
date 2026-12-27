use std::error::Error as StdError;
use std::fmt;
use std::future;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use futures::stream::{self, StreamExt, TryStreamExt};
use reqwest::dns::{self, Addrs, Resolve, Resolving};
use reqwest::header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE, HeaderMap};
use reqwest::redirect::Policy;
use reqwest::tls::TlsInfo;
use reqwest::{Method, Response};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use tokio::time::{Instant, timeout_at};
use zeroize::Zeroizing;

use crate::address::{Namespace, ObjectName, Path, Pinned, Resource, Scope, Server};
use crate::credential::{Bearer, Credential};
use crate::erased::Erased;
use crate::error::{Error, clip, left_out, refused};
use crate::model::Page;
use crate::pages::{HEAVY_PAGE, MARK_CAP, METADATA, METADATA_KIND, PAGE, Placed, Tries};
use crate::tls::{self, Authority, Certificate, Names};

pub(crate) const JSON: &str = "application/json";
pub(crate) const ANY: &str = "*/*";
pub(crate) const MERGE_PATCH: &str = "application/merge-patch+json";
pub(crate) const STRATEGIC_PATCH: &str = "application/strategic-merge-patch+json";
pub const FIELD_MANAGER: &str = "keel";
const AGENT: &str = "keel-kube-client";
const REVIEWS: Resource = Resource::new("authorization.k8s.io", "v1", "selfsubjectaccessreviews");
const REVIEWS_AT_ONCE: usize = 8;
const ERROR_BODY_CAP: usize = 256 << 10;

#[derive(Clone, Copy)]
pub(crate) struct Limits {
    pub connect: Duration,
    pub answer: Duration,
    pub idle: Duration,
    pub silence: Duration,
    pub follow_silence: Duration,
    pub list: Duration,
    pub open: Duration,
    pub ping: Duration,
    pub pong: Duration,
    pub parting: Duration,
    pub body: usize,
    pub values: usize,
    pub list_bytes: usize,
    pub list_items: usize,
    pub list_pages: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            connect: Duration::from_secs(5),
            answer: Duration::from_secs(20),
            idle: Duration::from_secs(20),
            silence: Duration::from_secs(20),
            follow_silence: Duration::from_secs(300),
            list: Duration::from_secs(120),
            open: Duration::from_secs(15),
            ping: Duration::from_secs(30),
            pong: Duration::from_secs(90),
            parting: Duration::from_secs(5),
            body: 32 << 20,
            values: 1_000_000,
            list_bytes: 128 << 20,
            list_items: 50_000,
            list_pages: 1000,
        }
    }
}

pub struct Client {
    pub(crate) wire: Arc<Wire>,
}

impl fmt::Debug for Client {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Client({})", self.wire.server)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Version {
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Access {
    pub verb: String,
    pub group: String,
    pub resource: String,
    pub subresource: Option<String>,
    pub namespace: Option<Namespace>,
    pub name: Option<ObjectName>,
}

impl Access {
    pub fn new(verb: &str, group: &str, resource: &str) -> Self {
        Self {
            verb: verb.to_owned(),
            group: group.to_owned(),
            resource: resource.to_owned(),
            subresource: None,
            namespace: None,
            name: None,
        }
    }

    pub fn subresource(mut self, subresource: &str) -> Self {
        self.subresource = Some(subresource.to_owned());
        self
    }

    pub fn within(mut self, namespace: &Namespace) -> Self {
        self.namespace = Some(namespace.clone());
        self
    }

    pub fn named(mut self, name: &ObjectName) -> Self {
        self.name = Some(name.clone());
        self
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct VersionAnswer {
    git_version: String,
}

#[derive(Deserialize)]
struct Review {
    status: ReviewStatus,
}

#[derive(Deserialize)]
struct ReviewStatus {
    allowed: bool,
}

struct Verified(Vec<IpAddr>);

impl Resolve for Verified {
    fn resolve(&self, _: dns::Name) -> Resolving {
        let places: Vec<SocketAddr> = self
            .0
            .iter()
            .map(|address| SocketAddr::new(*address, 0))
            .collect();
        let places: Addrs = Box::new(places.into_iter());
        Box::pin(future::ready(Ok(places)))
    }
}

impl Client {
    pub fn new(
        server: Pinned,
        authority: &Authority,
        credential: Credential,
    ) -> Result<Self, Error> {
        Self::named(server, authority, credential, Names::Address)
    }

    pub fn named(
        server: Pinned,
        authority: &Authority,
        credential: Credential,
        names: Names,
    ) -> Result<Self, Error> {
        Self::limited(server, authority, credential, names, Limits::default())
    }

    pub(crate) fn limited(
        server: Pinned,
        authority: &Authority,
        credential: Credential,
        names: Names,
        limits: Limits,
    ) -> Result<Self, Error> {
        let tls = tls::config(authority, &credential, names).map_err(Error::Certificate)?;
        let bearer = match &credential {
            Credential::Token(token) => Some(Bearer::of(token).ok_or_else(|| {
                Error::invalid("token", "the token is empty or holds foreign signs")
            })?),
            Credential::ClientCertificate { .. } => None,
        };
        let http = reqwest::Client::builder()
            .user_agent(AGENT)
            .tls_backend_preconfigured(tls)
            .tls_info(true)
            .https_only(true)
            .no_proxy()
            .dns_resolver(Verified(server.addresses))
            .redirect(Policy::none())
            .referer(false)
            .retry(reqwest::retry::never())
            .http1_only()
            .connect_timeout(limits.connect)
            .pool_idle_timeout(limits.idle)
            .build()
            .map_err(|_| Error::Unreachable {
                sent: false,
                text: "the connection cannot be set up".to_owned(),
            })?;
        Ok(Self {
            wire: Arc::new(Wire {
                http,
                server: server.server,
                bearer,
                limits,
            }),
        })
    }

    pub fn server(&self) -> &Server {
        &self.wire.server
    }

    pub async fn version(&self) -> Result<Version, Error> {
        let answer: VersionAnswer = self.wire.read(Path::version()).await?;
        Ok(Version {
            text: clip(answer.git_version.trim_start_matches('v')),
        })
    }

    pub async fn certificate(&self) -> Result<Certificate, Error> {
        let call = Call::new(Method::GET, "get", Path::version());
        let response = self.wire.accepted(call, self.wire.limits.answer).await?;
        response
            .extensions()
            .get::<TlsInfo>()
            .and_then(TlsInfo::peer_certificate)
            .and_then(Certificate::read)
            .ok_or_else(|| Error::broken("the certificate of the cluster is not readable"))
    }

    pub async fn can_i(&self, accesses: &[Access]) -> Result<Vec<bool>, Error> {
        let asked: Vec<Value> = accesses.iter().map(review).collect();
        stream::iter(asked)
            .map(|body| async move {
                let call =
                    Call::new(Method::POST, "create", Path::of(REVIEWS, None)).json(JSON, &body)?;
                let review: Review = self.wire.decode(&self.wire.answer(call).await?)?;
                Ok(review.status.allowed)
            })
            .buffered(REVIEWS_AT_ONCE)
            .try_collect()
            .await
    }
}

fn review(access: &Access) -> Value {
    let mut attributes = json!({
        "verb": access.verb,
        "group": access.group,
        "resource": access.resource,
    });
    if let Some(subresource) = &access.subresource {
        attributes["subresource"] = json!(subresource);
    }
    if let Some(namespace) = &access.namespace {
        attributes["namespace"] = json!(namespace.as_str());
    }
    if let Some(name) = &access.name {
        attributes["name"] = json!(name.as_str());
    }
    json!({
        "apiVersion": "authorization.k8s.io/v1",
        "kind": "SelfSubjectAccessReview",
        "spec": { "resourceAttributes": attributes },
    })
}

pub(crate) struct Call {
    method: Method,
    verb: &'static str,
    path: Path,
    accept: &'static str,
    headers: HeaderMap,
    content: Option<(&'static str, Bytes)>,
    is_wordless: bool,
}

impl Call {
    pub(crate) fn new(method: Method, verb: &'static str, path: Path) -> Self {
        Self {
            method,
            verb,
            path,
            accept: JSON,
            headers: HeaderMap::new(),
            content: None,
            is_wordless: false,
        }
    }

    pub(crate) fn accept(mut self, accept: &'static str) -> Self {
        self.accept = accept;
        self
    }

    pub(crate) fn headers(mut self, headers: HeaderMap) -> Self {
        self.headers = headers;
        self
    }

    pub(crate) fn json(mut self, kind: &'static str, body: &Value) -> Result<Self, Error> {
        let body = serde_json::to_vec(body)
            .map_err(|_| Error::invalid("body", "the request cannot be written as JSON"))?;
        self.content = Some((kind, body.into()));
        Ok(self)
    }

    pub(crate) fn sealed(mut self, body: Bytes) -> Self {
        self.content = Some((JSON, body));
        self.is_wordless = true;
        self
    }
}

pub(crate) struct Wire {
    http: reqwest::Client,
    server: Server,
    bearer: Option<Bearer>,
    pub(crate) limits: Limits,
}

#[derive(Clone, Copy)]
struct Budget {
    until: Instant,
    bytes: usize,
    items: usize,
}

#[derive(Clone, Copy)]
struct Listing {
    accept: &'static str,
    page: usize,
    is_open: bool,
}

const WHOLE: Listing = Listing {
    accept: JSON,
    page: PAGE,
    is_open: false,
};
const HEAVY: Listing = Listing {
    accept: JSON,
    page: HEAVY_PAGE,
    is_open: false,
};
const NAMES: Listing = Listing {
    accept: METADATA,
    page: PAGE,
    is_open: false,
};

pub(crate) struct Opened<T> {
    pub items: Vec<T>,
    pub closed: Vec<(Namespace, Error)>,
}

impl Wire {
    pub(crate) async fn read<T: DeserializeOwned>(&self, path: Path) -> Result<T, Error> {
        self.decode(&self.answer(Call::new(Method::GET, "get", path)).await?)
    }

    pub(crate) async fn read_if_allowed<T: DeserializeOwned>(
        &self,
        path: Path,
    ) -> Result<Option<T>, Error> {
        match self.read(path).await {
            Ok(found) => Ok(Some(found)),
            Err(Error::NotFound { .. } | Error::Forbidden { .. }) => Ok(None),
            Err(error) => Err(error),
        }
    }

    pub(crate) async fn change(&self, call: Call) -> Result<(), Error> {
        self.accepted(call, self.limits.answer).await.map(drop)
    }

    pub(crate) async fn answer(&self, call: Call) -> Result<Zeroizing<Vec<u8>>, Error> {
        self.headed(call).await.map(|(_, body)| body)
    }

    pub(crate) async fn headed(
        &self,
        call: Call,
    ) -> Result<(HeaderMap, Zeroizing<Vec<u8>>), Error> {
        let until = Instant::now() + self.limits.answer;
        let response = self.accepted(call, self.limits.answer).await?;
        let headers = response.headers().clone();
        let body = timeout_at(until, self.body(response, self.limits.body))
            .await
            .unwrap_or(Err(Error::Timeout { sent: true }))?;
        Ok((headers, body))
    }

    pub(crate) async fn accepted(&self, call: Call, patience: Duration) -> Result<Response, Error> {
        let (asked, is_wordless) = (call.path.asked(call.verb), call.is_wordless);
        let response = self.sent(call, Instant::now() + patience).await?;
        let status = response.status();
        if status.is_success() {
            return Ok(response);
        }
        let body = self
            .refusal(response, Instant::now() + self.limits.answer)
            .await;
        Err(if is_wordless {
            refused(status, &body, asked, left_out).wordless()
        } else {
            refused(status, &body, asked, |text| self.say(text))
        })
    }

    pub(crate) async fn sent(&self, call: Call, until: Instant) -> Result<Response, Error> {
        let mut request = self
            .http
            .request(call.method, call.path.on(&self.server)?)
            .header(ACCEPT, call.accept)
            .headers(call.headers);
        if let Some(bearer) = &self.bearer {
            request = request.header(AUTHORIZATION, bearer.header());
        }
        if let Some((kind, body)) = call.content {
            request = request.header(CONTENT_TYPE, kind).body(body);
        }
        timeout_at(until, request.send())
            .await
            .map_err(|_| Error::Timeout { sent: true })?
            .map_err(|error| self.failed(&error))
    }

    pub(crate) async fn refusal(&self, response: Response, until: Instant) -> Zeroizing<Vec<u8>> {
        timeout_at(until, self.body(response, ERROR_BODY_CAP))
            .await
            .unwrap_or(Err(Error::Timeout { sent: true }))
            .unwrap_or_default()
    }

    pub(crate) fn failed(&self, error: &reqwest::Error) -> Error {
        match tls::fault(error) {
            Some(fault) => Error::Certificate(fault),
            None => self.cut(error, !error.is_connect()),
        }
    }

    pub(crate) fn torn(&self, error: &reqwest::Error) -> Error {
        self.cut(error, true)
    }

    fn cut(&self, error: &reqwest::Error, sent: bool) -> Error {
        if error.is_timeout() {
            return Error::Timeout { sent };
        }
        let mut deepest: &(dyn StdError + 'static) = error;
        while let Some(next) = tls::inner(deepest) {
            deepest = next;
        }
        Error::Unreachable {
            sent,
            text: self.say(&deepest.to_string()),
        }
    }

    pub(crate) fn say(&self, text: &str) -> String {
        clip(&self.scrubbed(text))
    }

    fn scrubbed(&self, text: &str) -> Zeroizing<String> {
        match &self.bearer {
            Some(bearer) => bearer.scrub(text),
            None => Zeroizing::new(text.to_owned()),
        }
    }

    async fn body(&self, mut response: Response, cap: usize) -> Result<Zeroizing<Vec<u8>>, Error> {
        let announced = response.content_length().unwrap_or_default();
        let announced = usize::try_from(announced).unwrap_or(usize::MAX);
        if announced > cap {
            return Err(Error::TooLarge);
        }
        let mut body = Erased::with_capacity(announced);
        while let Some(chunk) = response.chunk().await.map_err(|error| self.torn(&error))? {
            if body.len() + chunk.len() > cap {
                return Err(Error::TooLarge);
            }
            body.push(&chunk);
        }
        Ok(body.into_inner())
    }

    pub(crate) async fn list<T: DeserializeOwned + Placed>(
        &self,
        scope: &Scope,
        path: impl Fn(Option<&Namespace>) -> Path,
    ) -> Result<Vec<T>, Error> {
        let found = self.pages(scope, path, WHOLE).await?;
        Ok(found.items)
    }

    pub(crate) async fn list_heavy<T: DeserializeOwned + Placed>(
        &self,
        scope: &Scope,
        path: impl Fn(Option<&Namespace>) -> Path,
    ) -> Result<Vec<T>, Error> {
        let found = self.pages(scope, path, HEAVY).await?;
        Ok(found.items)
    }

    pub(crate) async fn list_metadata<T: DeserializeOwned + Placed>(
        &self,
        scope: &Scope,
        path: impl Fn(Option<&Namespace>) -> Path,
    ) -> Result<Vec<T>, Error> {
        let found = self.pages(scope, path, NAMES).await?;
        Ok(found.items)
    }

    pub(crate) async fn list_open<T: DeserializeOwned + Placed>(
        &self,
        scope: &Scope,
        path: impl Fn(Option<&Namespace>) -> Path,
    ) -> Result<Opened<T>, Error> {
        let listing = Listing {
            is_open: true,
            ..WHOLE
        };
        self.pages(scope, path, listing).await
    }

    pub(crate) async fn list_open_metadata<T: DeserializeOwned + Placed>(
        &self,
        scope: &Scope,
        path: impl Fn(Option<&Namespace>) -> Path,
    ) -> Result<Opened<T>, Error> {
        let listing = Listing {
            is_open: true,
            ..NAMES
        };
        self.pages(scope, path, listing).await
    }

    async fn pages<T: DeserializeOwned + Placed>(
        &self,
        scope: &Scope,
        path: impl Fn(Option<&Namespace>) -> Path,
        listing: Listing,
    ) -> Result<Opened<T>, Error> {
        let mut budget = Budget {
            until: Instant::now() + self.limits.list,
            bytes: self.limits.list_bytes,
            items: self.limits.list_items,
        };
        let hiding = scope.hiding();
        let places = scope.places();
        let mut found = Opened {
            items: Vec::new(),
            closed: Vec::new(),
        };
        for namespace in &places {
            let before = budget;
            let mut tries = Tries::of(hiding.as_deref());
            let walked: Result<Vec<T>, Error> = loop {
                let path = || tries.choose(path(*namespace));
                let walked = self.walk(path, listing, &mut budget).await;
                match &walked {
                    Err(error) if tries.again(error) => budget = before,
                    _ => break walked,
                }
            };
            match (walked, namespace) {
                (Err(error @ Error::Forbidden { .. }), Some(namespace)) if listing.is_open => {
                    found.closed.push(((*namespace).clone(), error));
                }
                (walked, _) => {
                    let walked = walked?.into_iter();
                    found.items.extend(walked.filter(|item| scope.admits(item)));
                }
            }
        }
        if !places.is_empty() && found.closed.len() == places.len() {
            return Err(found.closed.swap_remove(0).1);
        }
        Ok(found)
    }

    async fn walk<T: DeserializeOwned>(
        &self,
        path: impl Fn() -> Path,
        listing: Listing,
        budget: &mut Budget,
    ) -> Result<Vec<T>, Error> {
        let mut found = Vec::new();
        let mut next: Option<String> = None;
        for _ in 0..self.limits.list_pages {
            let mut path = path().query("limit", listing.page.to_string());
            if let Some(next) = next.take() {
                path = path.query("continue", next);
            }
            let call = Call::new(Method::GET, "list", path).accept(listing.accept);
            let body = timeout_at(budget.until, self.answer(call))
                .await
                .unwrap_or(Err(Error::Timeout { sent: true }))?;
            budget.bytes = budget
                .bytes
                .checked_sub(body.len())
                .ok_or(Error::TooLarge)?;
            let page: Page<T> = self.decode(&body)?;
            if listing.accept == METADATA && page.kind.as_deref() != Some(METADATA_KIND) {
                return Err(Error::broken(
                    "the cluster sent whole objects instead of their names",
                ));
            }
            let items = page.items.unwrap_or_default();
            budget.items = budget
                .items
                .checked_sub(items.len())
                .ok_or(Error::TooLarge)?;
            found.extend(items);
            next = page
                .metadata
                .and_then(|metadata| metadata.r#continue)
                .filter(|next| !next.is_empty());
            match &next {
                None => return Ok(found),
                Some(next) if next.len() > MARK_CAP => {
                    return Err(Error::broken("the mark of the next page is too long"));
                }
                Some(_) => {}
            }
        }
        Err(Error::TooLarge)
    }

    pub(crate) fn decode<T: DeserializeOwned>(&self, body: &[u8]) -> Result<T, Error> {
        let values = body
            .iter()
            .filter(|byte| matches!(byte, b',' | b'[' | b'{'))
            .count();
        if values > self.limits.values {
            return Err(Error::TooLarge);
        }
        serde_json::from_slice(body)
            .map_err(|_| Error::broken("the answer is not the object that was asked for"))
    }
}
