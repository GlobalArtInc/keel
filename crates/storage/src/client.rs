use std::fmt;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use bytes::Bytes;
use chrono::{DateTime, Utc};
use reqwest::header::{AUTHORIZATION, CONTENT_LENGTH, HOST, HeaderMap};
use reqwest::redirect::Policy;
use reqwest::{Method, Response};
use tokio::time::{Instant, sleep, timeout};

use crate::address::{self, CONNECT, LookUp, Network};
use crate::answer;
use crate::encode;
use crate::fault::{Failed, Fault, Invalid};
use crate::keys::Keys;
use crate::object::{Edition, Object};
use crate::place::{Place, is_class};
use crate::sign::{self, Request};
use crate::{tls, xml};

const AGENT: &str = "keel-storage";
const LIMIT: Duration = Duration::from_secs(60);
const SPAN: Duration = Duration::from_secs(60);
const FINISH: Duration = Duration::from_secs(600);
const GRACE: Duration = Duration::from_secs(10);
const SLOWEST: u64 = 32 << 10;
const PART: u64 = 16 << 20;
pub const PAUSES: &[Duration] = &[
    Duration::from_secs(1),
    Duration::from_secs(4),
    Duration::from_secs(15),
    Duration::from_secs(60),
    Duration::from_secs(120),
];
const HASH: &str = "x-amz-content-sha256";
const DATE: &str = "x-amz-date";
const CLASS: &str = "x-amz-storage-class";
const IF_MATCH: &str = "if-match";
const RANGE: &str = "range";

#[derive(Clone)]
pub struct Client {
    http: reqwest::Client,
    pub(crate) network: Network,
    pub(crate) place: Place,
    keys: Keys,
    pub(crate) class: Option<String>,
    region: Arc<Mutex<String>>,
    pub(crate) limit: Duration,
    pub(crate) span: Duration,
    pub(crate) finish: Duration,
    pub(crate) grace: Duration,
    pub(crate) pauses: &'static [Duration],
    pub(crate) part: u64,
    pub(crate) now: fn() -> DateTime<Utc>,
}

impl fmt::Debug for Client {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Client")
            .field("place", &self.place)
            .field("keys", &self.keys)
            .finish_non_exhaustive()
    }
}

pub(crate) struct Payload {
    pub bytes: Bytes,
    pub hash: String,
}

impl Payload {
    pub(crate) fn of(bytes: Bytes) -> Self {
        let hash = sign::hash_of(&bytes);
        Self { bytes, hash }
    }
}

pub(crate) struct Ask<'a> {
    pub method: Method,
    pub key: Option<String>,
    pub query: Vec<(&'static str, &'a str)>,
    pub class: Option<&'a str>,
    pub rest: Option<[(&'static str, &'a str); 2]>,
    pub body: Payload,
}

impl<'a> Ask<'a> {
    pub(crate) fn new(
        method: Method,
        key: Option<String>,
        query: Vec<(&'static str, &'a str)>,
    ) -> Self {
        Self {
            method,
            key,
            query,
            class: None,
            rest: None,
            body: Payload::of(Bytes::new()),
        }
    }

    pub(crate) fn with(self, body: Payload) -> Self {
        Self { body, ..self }
    }

    pub(crate) fn classed(self, class: Option<&'a str>) -> Self {
        Self { class, ..self }
    }

    fn rest(self, tag: &'a str, range: &'a str) -> Self {
        Self {
            rest: Some([(IF_MATCH, tag), (RANGE, range)]),
            ..self
        }
    }
}

impl Client {
    pub fn new(place: Place, keys: Keys, ca: Option<&str>) -> Result<Self, Invalid> {
        Self::assembled(place, keys, ca, address::of_the_system())
    }

    pub(crate) fn assembled(
        place: Place,
        keys: Keys,
        ca: Option<&str>,
        look_up: LookUp,
    ) -> Result<Self, Invalid> {
        let network = Network::new(look_up, place.is_plain());
        let http = reqwest::Client::builder()
            .user_agent(AGENT)
            .tls_backend_preconfigured(tls::config(ca)?)
            .https_only(!place.is_plain())
            .no_proxy()
            .dns_resolver(network.clone())
            .redirect(Policy::none())
            .referer(false)
            .retry(reqwest::retry::never())
            .http1_only()
            .no_gzip()
            .no_brotli()
            .no_deflate()
            .no_zstd()
            .connect_timeout(CONNECT)
            .build()
            .map_err(|_| Invalid::Trust)?;
        Ok(Self {
            http,
            network,
            region: Arc::new(Mutex::new(place.region().to_owned())),
            place,
            keys,
            class: None,
            limit: LIMIT,
            span: SPAN,
            finish: FINISH,
            grace: GRACE,
            pauses: PAUSES,
            part: PART,
            now: Utc::now,
        })
    }

    pub fn with_class(self, class: Option<&str>) -> Result<Self, Invalid> {
        if class.is_some_and(|class| !is_class(class)) {
            return Err(Invalid::Class);
        }
        Ok(Self {
            class: class.map(str::to_owned),
            ..self
        })
    }

    pub fn region(&self) -> String {
        self.region
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    pub async fn put(&self, key: &str, bytes: Bytes) -> Result<(), Fault> {
        self.placed(key, Payload::of(bytes))
            .await
            .map_err(Fault::from)
    }

    pub(crate) async fn placed(&self, key: &str, body: Payload) -> Result<(), Failed> {
        let key = self.place.object(key)?;
        let ask = Ask::new(Method::PUT, Some(key), Vec::new())
            .classed(self.class.as_deref())
            .with(body);
        self.settled(&ask, self.patience_for(&ask)).await.map(drop)
    }

    pub async fn get(&self, key: &str) -> Result<Object, Fault> {
        self.retried(|| self.get_once(key))
            .await
            .map_err(Fault::from)
    }

    pub async fn get_once(&self, key: &str) -> Result<Object, Fault> {
        let ask = Ask::new(Method::GET, Some(self.place.object(key)?), Vec::new());
        let answer = self.answered(&ask, self.limit).await?;
        let size = answer.content_length().ok_or(Fault::NotStorage)?;
        Ok(Object::whole(answer, size, self.patience(size)))
    }

    pub async fn get_from(
        &self,
        key: &str,
        from: u64,
        mark: &Edition,
        patience: Duration,
    ) -> Result<Object, Fault> {
        let range = format!("bytes={from}-");
        let ask = Ask::new(Method::GET, Some(self.place.object(key)?), Vec::new())
            .rest(mark.tag(), &range);
        let asked = Instant::now();
        let answer = self
            .answered(&ask, self.limit.min(patience))
            .await
            .map_err(|fault| match fault {
                Fault::Refused {
                    status: 412 | 416, ..
                } => Fault::Replaced,
                fault => fault,
            })?;
        let patience = patience.saturating_sub(asked.elapsed());
        Object::rest(answer, from, mark, patience)
    }

    async fn answered(&self, ask: &Ask<'_>, limit: Duration) -> Result<Response, Fault> {
        timeout(limit, self.once(ask))
            .await
            .unwrap_or(Err(Fault::Slow))
    }

    pub async fn head(&self, key: &str) -> Result<Option<u64>, Fault> {
        let ask = Ask::new(Method::HEAD, Some(self.place.object(key)?), Vec::new());
        match self.told(&ask).await {
            Ok((headers, _)) => headers
                .get(CONTENT_LENGTH)
                .and_then(|size| size.to_str().ok())
                .and_then(|size| size.parse().ok())
                .map(Some)
                .ok_or(Fault::NotStorage),
            Err(Fault::Missing) => Ok(None),
            Err(fault) => Err(fault),
        }
    }

    pub async fn delete(&self, key: &str) -> Result<(), Fault> {
        let ask = Ask::new(Method::DELETE, Some(self.place.object(key)?), Vec::new());
        self.gone(&ask).await
    }

    pub(crate) async fn gone(&self, ask: &Ask<'_>) -> Result<(), Fault> {
        match self.told(ask).await {
            Ok(_) | Err(Fault::Missing) => Ok(()),
            Err(fault) => Err(fault),
        }
    }

    pub(crate) async fn told(&self, ask: &Ask<'_>) -> Result<(HeaderMap, String), Fault> {
        self.settled(ask, self.patience_for(ask))
            .await
            .map_err(Fault::from)
    }

    pub(crate) async fn settled(
        &self,
        ask: &Ask<'_>,
        limit: Duration,
    ) -> Result<(HeaderMap, String), Failed> {
        self.retried(|| async move {
            let told = async {
                let answer = self.once(ask).await?;
                let headers = answer.headers().clone();
                let text = xml::text(answer).await?;
                answer::hidden(&text)?;
                Ok((headers, text))
            };
            timeout(limit, told).await.unwrap_or(Err(Fault::Slow))
        })
        .await
    }

    fn patience_for(&self, ask: &Ask<'_>) -> Duration {
        self.patience(u64::try_from(ask.body.bytes.len()).unwrap_or(u64::MAX))
    }

    fn patience(&self, size: u64) -> Duration {
        self.limit + Duration::from_secs(size / SLOWEST)
    }

    async fn retried<T, F>(&self, attempt: impl Fn() -> F) -> Result<T, Failed>
    where
        F: Future<Output = Result<T, Fault>>,
    {
        let mut pauses = self.pauses.iter();
        let mut unsure = false;
        loop {
            let fault = match attempt().await {
                Ok(done) => return Ok(done),
                Err(fault) => fault,
            };
            unsure |= fault.is_unsure();
            match pauses.next() {
                Some(pause) if fault.is_passing() => sleep(*pause).await,
                _ => return Err(Failed { fault, unsure }),
            }
        }
    }

    async fn once(&self, ask: &Ask<'_>) -> Result<Response, Fault> {
        let used = self.region();
        match self.sent(ask, &used).await {
            Err(Fault::Region { found: Some(found) }) if found != used => {
                let answer = self.sent(ask, &found).await;
                if !matches!(answer, Err(Fault::Region { .. })) {
                    *self.region.lock().unwrap_or_else(PoisonError::into_inner) = found;
                }
                answer
            }
            settled => settled,
        }
    }

    async fn sent(&self, ask: &Ask<'_>, region: &str) -> Result<Response, Fault> {
        if let Some(place) = self.place.literal() {
            self.network.admits(&[place])?;
        }
        let host = self.place.host();
        let path = self.place.path(ask.key.as_deref());
        let query = encode::query(&ask.query);
        let url = self.place.url(&path, &query).ok_or(Fault::Name)?;
        let time = (self.now)();
        let date = sign::moment(time);
        let mut headers = vec![("host", host.as_str())];
        headers.extend(ask.rest.into_iter().flatten());
        headers.extend([(HASH, ask.body.hash.as_str()), (DATE, date.as_str())]);
        headers.extend(ask.class.map(|class| (CLASS, class)));
        let pass = sign::authorization(
            &self.keys,
            region,
            time,
            &Request {
                method: ask.method.as_str(),
                path: &path,
                query: &query,
                headers: &headers,
                payload: &ask.body.hash,
            },
        );
        let pass = sign::sensitive(pass).ok_or(Fault::AccessKey)?;
        let mut request = self
            .http
            .request(ask.method.clone(), url)
            .header(HOST, &host)
            .header(HASH, &ask.body.hash)
            .header(DATE, &date)
            .header(AUTHORIZATION, pass);
        for (name, value) in ask.rest.into_iter().flatten() {
            request = request.header(name, value);
        }
        if let Some(class) = ask.class {
            request = request.header(CLASS, class);
        }
        if matches!(ask.method, Method::PUT | Method::POST) {
            request = request
                .header(CONTENT_LENGTH, ask.body.bytes.len())
                .body(ask.body.bytes.clone());
        }
        let answer = request.send().await.map_err(|error| tls::fault(&error))?;
        if answer.status().is_success() {
            Ok(answer)
        } else {
            Err(answer::fault(answer, ask, region).await)
        }
    }
}
