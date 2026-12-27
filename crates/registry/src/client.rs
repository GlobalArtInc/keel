use std::fmt;
use std::future;
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use futures::future::BoxFuture;
use keel_types::net;
use reqwest::dns::{self, Addrs, Resolve, Resolving};
use reqwest::header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE, HeaderValue};
use reqwest::redirect::Policy;
use reqwest::{ClientBuilder, Method, Response, StatusCode, Url};
use rustls::ClientConfig;
use serde::Deserialize;
use serde::de::IgnoredAny;
use sha2::{Digest as _, Sha256};
use tokio::time::timeout;
use zeroize::Zeroizing;

use crate::address;
use crate::challenge::{self, Way};
use crate::fault::{Fault, Refused};
use crate::login::{Login, bearer};
use crate::reference::{Host, Reference};
use crate::tls;

pub const LIMIT: Duration = Duration::from_secs(10);

const AGENT: &str = "keel-registry";
const BODY_CAP: usize = 1 << 20;
const VERSION: &str = "docker-distribution-api-version";
const VERSION_TWO: &str = "registry/2";
const DIGEST: &str = "docker-content-digest";
const DIGEST_SCHEME: &str = "sha256:";
const DIGEST_DIGITS: usize = 64;
pub(crate) const ANY: &str = "*/*";
pub(crate) const JSON: &str = "application/json";
pub(crate) const MANIFESTS: &str = "application/vnd.oci.image.index.v1+json, application/vnd.docker.distribution.manifest.list.v2+json, application/vnd.oci.image.manifest.v1+json, application/vnd.docker.distribution.manifest.v2+json";

pub(crate) type LookUp =
    Arc<dyn Fn(String, u16) -> BoxFuture<'static, io::Result<Vec<IpAddr>>> + Send + Sync>;

pub struct Client {
    tls: ClientConfig,
    pub(crate) limit: Duration,
    look_up: LookUp,
    closed: fn(IpAddr) -> bool,
}

impl fmt::Debug for Client {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Client")
            .field("limit", &self.limit)
            .finish_non_exhaustive()
    }
}

impl Client {
    pub fn new(limit: Duration) -> Result<Self, Fault> {
        Ok(Self::assembled(
            tls::of_the_system()?,
            limit,
            Arc::new(|name, port| Box::pin(address::look_up(name, port))),
            net::is_closed,
        ))
    }

    pub(crate) fn assembled(
        tls: ClientConfig,
        limit: Duration,
        look_up: LookUp,
        closed: fn(IpAddr) -> bool,
    ) -> Self {
        Self {
            tls,
            limit: limit.min(LIMIT),
            look_up,
            closed,
        }
    }

    pub async fn check(
        &self,
        host: &Host,
        login_host: Option<&Host>,
        login: Option<&Login>,
    ) -> Result<(), Fault> {
        self.in_time(self.checked(host, login_host, login)).await
    }

    pub async fn digest(
        &self,
        reference: &Reference,
        login_host: Option<&Host>,
        login: Option<&Login>,
    ) -> Result<String, Fault> {
        self.in_time(self.digested(reference, login_host, login))
            .await
    }

    async fn in_time<T>(&self, asked: impl Future<Output = Result<T, Fault>>) -> Result<T, Fault> {
        timeout(self.limit, asked)
            .await
            .unwrap_or(Err(Fault::Unreachable))
    }

    async fn checked(
        &self,
        host: &Host,
        login_host: Option<&Host>,
        login: Option<&Login>,
    ) -> Result<(), Fault> {
        let asked = Asked {
            host,
            login_host,
            url: host.url("").map_err(|_| Fault::NotRegistry)?,
            accept: ANY,
            scope: None,
            login,
        };
        let line = self.line(host.door(), host.port()).await?;
        let mut answer = line
            .send(Method::GET, &asked.url, asked.accept, None)
            .await?;
        let mut told = false;
        if answer.status().is_success() {
            let Some(login) = login else {
                return is_registry(answer).await;
            };
            if !is_version_two(&answer) {
                return Err(Fault::NotRegistry);
            }
            answer = line
                .send(Method::GET, &asked.url, asked.accept, Some(login.basic()))
                .await?;
            told = true;
        }
        let open_by_token = login.is_none()
            && answer.status() == StatusCode::UNAUTHORIZED
            && matches!(
                challenge::way(host, login_host, answer.headers()),
                Ok(Way::Token { .. })
            );
        match self.settled(&line, Method::GET, &asked, answer, told).await {
            Ok(answer) => is_registry(answer).await,
            Err(Fault::LoginRefused(Refused::Missing)) if open_by_token => Ok(()),
            Err(Fault::NotFound) => Err(Fault::NotRegistry),
            Err(fault) => Err(fault),
        }
    }

    async fn digested(
        &self,
        reference: &Reference,
        login_host: Option<&Host>,
        login: Option<&Login>,
    ) -> Result<String, Fault> {
        let host = reference.host();
        let asked = Asked {
            host,
            login_host,
            url: reference.url().map_err(|_| Fault::NotRegistry)?,
            accept: MANIFESTS,
            scope: Some(reference.scope()),
            login,
        };
        let line = self.line(host.door(), host.port()).await?;
        match self.asked(&line, Method::HEAD, &asked).await {
            Ok(answer) => {
                if let Some(told) = answer.headers().get(DIGEST) {
                    return told
                        .to_str()
                        .ok()
                        .filter(|text| is_digest(text))
                        .map(str::to_owned)
                        .ok_or(Fault::NotRegistry);
                }
            }
            Err(Fault::NotRegistry) => {}
            Err(fault) => return Err(fault),
        }
        let answer = self.asked(&line, Method::GET, &asked).await?;
        if !is_manifest(&answer) {
            return Err(Fault::NotRegistry);
        }
        Ok(digest_of(&read(answer).await?))
    }

    async fn asked(
        &self,
        line: &Line,
        method: Method,
        asked: &Asked<'_>,
    ) -> Result<Response, Fault> {
        let answer = line
            .send(method.clone(), &asked.url, asked.accept, None)
            .await?;
        self.settled(line, method, asked, answer, false).await
    }

    async fn settled(
        &self,
        line: &Line,
        method: Method,
        asked: &Asked<'_>,
        mut answer: Response,
        mut told: bool,
    ) -> Result<Response, Fault> {
        if answer.status() == StatusCode::UNAUTHORIZED {
            let way = challenge::way(asked.host, asked.login_host, answer.headers());
            if told && matches!(way, Ok(Way::Basic) | Err(Fault::NotRegistry)) {
                return Err(Fault::LoginRefused(Refused::Wrong));
            }
            let pass = match way? {
                Way::Basic => asked
                    .login
                    .ok_or(Fault::LoginRefused(Refused::Missing))?
                    .basic()
                    .clone(),
                Way::Token { realm, service } => {
                    self.token(line, asked, realm, service.as_deref()).await?
                }
            };
            told = asked.login.is_some();
            answer = line
                .send(method, &asked.url, asked.accept, Some(&pass))
                .await?;
        }
        match answer.status() {
            status if status.is_success() => Ok(answer),
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => Err(refused(asked.login, told)),
            StatusCode::NOT_FOUND => Err(Fault::NotFound),
            status => Err(odd(status)),
        }
    }

    async fn token(
        &self,
        line: &Line,
        asked: &Asked<'_>,
        realm: Url,
        service: Option<&str>,
    ) -> Result<HeaderValue, Fault> {
        let name = realm.host_str().ok_or(Fault::NotRegistry)?;
        let port = realm.port_or_known_default().ok_or(Fault::NotRegistry)?;
        let other = if name == asked.host.door() {
            None
        } else {
            Some(self.line(name, port).await?)
        };
        let line = other.as_ref().unwrap_or(line);
        issued(line, realm, service, asked.scope.as_deref(), asked.login).await
    }

    async fn line(&self, name: &str, port: u16) -> Result<Line, Fault> {
        let places = self.places(name, port).await?;
        self.line_to(places)
    }

    pub(crate) fn line_to(&self, places: Vec<IpAddr>) -> Result<Line, Fault> {
        let http = self
            .http(places)
            .build()
            .map_err(|error| tls::fault(&error))?;
        Ok(Line(http))
    }

    pub(crate) async fn places(&self, name: &str, port: u16) -> Result<Vec<IpAddr>, Fault> {
        if net::is_local_name(name) {
            return Err(Fault::Forbidden);
        }
        let places = match name.parse::<IpAddr>() {
            Ok(place) => vec![place],
            Err(_) => (self.look_up)(name.to_owned(), port)
                .await
                .map_err(|_| Fault::Unreachable)?,
        };
        if places.is_empty() {
            return Err(Fault::Unreachable);
        }
        if places.iter().any(|place| (self.closed)(*place)) {
            return Err(Fault::Forbidden);
        }
        Ok(places)
    }

    pub(crate) fn http(&self, places: Vec<IpAddr>) -> ClientBuilder {
        reqwest::Client::builder()
            .user_agent(AGENT)
            .tls_backend_preconfigured(self.tls.clone())
            .https_only(true)
            .no_proxy()
            .dns_resolver(Judged(places))
            .redirect(Policy::none())
            .referer(false)
            .retry(reqwest::retry::never())
            .http1_only()
            .connect_timeout(self.limit / 2)
    }
}

struct Asked<'a> {
    host: &'a Host,
    login_host: Option<&'a Host>,
    url: Url,
    accept: &'static str,
    scope: Option<String>,
    login: Option<&'a Login>,
}

#[derive(Deserialize)]
struct Issued {
    token: Option<String>,
    access_token: Option<String>,
}

pub(crate) struct Line(reqwest::Client);

impl Line {
    pub(crate) async fn send(
        &self,
        method: Method,
        url: &Url,
        accept: &'static str,
        pass: Option<&HeaderValue>,
    ) -> Result<Response, Fault> {
        let mut request = self.0.request(method, url.clone()).header(ACCEPT, accept);
        if let Some(pass) = pass {
            request = request.header(AUTHORIZATION, pass);
        }
        request.send().await.map_err(|error| tls::fault(&error))
    }
}

struct Judged(Vec<IpAddr>);

impl Resolve for Judged {
    fn resolve(&self, _: dns::Name) -> Resolving {
        let places: Vec<SocketAddr> = self
            .0
            .iter()
            .map(|place| SocketAddr::new(*place, 0))
            .collect();
        let places: Addrs = Box::new(places.into_iter());
        Box::pin(future::ready(Ok(places)))
    }
}

pub(crate) async fn issued(
    line: &Line,
    mut realm: Url,
    service: Option<&str>,
    scope: Option<&str>,
    login: Option<&Login>,
) -> Result<HeaderValue, Fault> {
    let wanted = [
        ("service", service),
        ("scope", scope),
        ("account", login.map(Login::user)),
    ];
    realm.query_pairs_mut().extend_pairs(
        wanted
            .into_iter()
            .filter_map(|(name, value)| value.map(|value| (name, value))),
    );
    let answer = line
        .send(Method::GET, &realm, JSON, login.map(Login::basic))
        .await?;
    match answer.status() {
        status if status.is_success() => {}
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => return Err(refused(login, true)),
        status => return Err(odd(status)),
    }
    let body = read(answer).await?;
    let issued: Issued = serde_json::from_slice(&body).map_err(|_| Fault::NotRegistry)?;
    [issued.token, issued.access_token]
        .into_iter()
        .flatten()
        .map(Zeroizing::new)
        .find_map(|token| bearer(&token))
        .ok_or(Fault::NotRegistry)
}

pub(crate) fn refused(login: Option<&Login>, told: bool) -> Fault {
    match login {
        None => Fault::LoginRefused(Refused::Missing),
        Some(_) if told => Fault::LoginRefused(Refused::Wrong),
        Some(_) => Fault::NotRegistry,
    }
}

pub(crate) fn odd(status: StatusCode) -> Fault {
    if status.is_server_error()
        || matches!(
            status,
            StatusCode::REQUEST_TIMEOUT | StatusCode::TOO_MANY_REQUESTS
        )
    {
        Fault::Unreachable
    } else {
        Fault::NotRegistry
    }
}

fn is_version_two(answer: &Response) -> bool {
    answer
        .headers()
        .get(VERSION)
        .and_then(|version| version.to_str().ok())
        .is_some_and(|version| version.trim().starts_with(VERSION_TWO))
}

async fn is_registry(answer: Response) -> Result<(), Fault> {
    if is_version_two(&answer) {
        return Ok(());
    }
    let body = read(answer).await?;
    if body.is_empty() || serde_json::from_slice::<IgnoredAny>(&body).is_ok() {
        Ok(())
    } else {
        Err(Fault::NotRegistry)
    }
}

fn is_manifest(answer: &Response) -> bool {
    let kind = answer
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|kind| kind.to_str().ok())
        .and_then(|kind| kind.split(';').next())
        .map(str::trim);
    kind.is_some_and(|kind| MANIFESTS.split(", ").any(|known| known == kind))
}

pub(crate) fn is_digest(text: &str) -> bool {
    text.strip_prefix(DIGEST_SCHEME).is_some_and(|digits| {
        digits.len() == DIGEST_DIGITS
            && digits
                .bytes()
                .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
    })
}

pub(crate) fn digest_of(body: &[u8]) -> String {
    let digits: String = Sha256::digest(body)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    format!("{DIGEST_SCHEME}{digits}")
}

async fn read(mut answer: Response) -> Result<Zeroizing<Vec<u8>>, Fault> {
    let announced = answer.content_length().unwrap_or_default();
    let announced = usize::try_from(announced).unwrap_or(usize::MAX);
    if announced > BODY_CAP {
        return Err(Fault::NotRegistry);
    }
    let mut body = Zeroizing::new(Vec::with_capacity(announced));
    while let Some(chunk) = answer.chunk().await.map_err(|error| tls::fault(&error))? {
        if body.len() + chunk.len() > BODY_CAP {
            return Err(Fault::NotRegistry);
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}
