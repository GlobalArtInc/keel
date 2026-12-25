use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use chrono::{DateTime, Utc};
use reqwest::header::{AUTHORIZATION, CONTENT_LENGTH, ETAG, HeaderMap, HeaderValue, LAST_MODIFIED};
use reqwest::redirect::Policy;
use reqwest::{Client, Method, Response, StatusCode};
use roxmltree::{Document, Node};
use rustls::ClientConfig;
use rustls_platform_verifier::BuilderVerifierExt;
use sha2::{Digest, Sha256};
use tokio::time::{sleep, timeout};

use crate::body::{Flow, Sum};
use crate::error::code_of;
use crate::pulse::{ANSWER_IDLES, Pulse, aside, watched};
use crate::sign::{INSTANT, Signer, Subject, encode, hex, query};
use crate::target::{Site, ensure, is_word, site};
use crate::{
    Body, Download, Entry, Error, Features, FolderPage, Head, Kept, Limits, Page, Source, Stored,
    Target, name, protection, xml,
};

const ANSWER_MAX: usize = 8 << 20;
const REFUSAL_MAX: usize = 64 << 10;
const SECRET_MAX: usize = 1024;
const PAGES_MAX: usize = 100_000;
const FOLDERS_MAX: usize = 1_000_000;
const PROBE: &str = "keel-storage-probe";

pub(crate) struct S3 {
    http: Client,
    site: Site,
    signer: Signer,
    limits: Limits,
}

struct Ask<'a> {
    method: Method,
    path: String,
    query: String,
    body: Option<(&'a Body, u64, Sum)>,
    whole: bool,
}

struct Failed {
    error: Error,
    code: String,
    again: bool,
}

impl From<Error> for Failed {
    fn from(error: Error) -> Self {
        let again = error == Error::Unreachable;
        Self {
            error,
            code: String::new(),
            again,
        }
    }
}

impl From<Failed> for Error {
    fn from(failed: Failed) -> Self {
        failed.error
    }
}

impl Failed {
    fn lacks_right(&self) -> bool {
        self.error == Error::Denied && self.code == "AccessDenied"
    }

    fn is_unknown_question(&self) -> bool {
        let code = match &self.error {
            Error::Other(code) => code.as_str(),
            _ => return false,
        };
        matches!(
            code,
            "NotImplemented" | "MethodNotAllowed" | "http_501" | "http_405"
        )
    }

    fn confirms_nothing(&self) -> bool {
        self.code == "NoSuchKey"
            || matches!(&self.error, Error::Other(code) if code.starts_with("http_2"))
    }
}

impl S3 {
    pub(crate) fn open(target: Target, limits: Limits) -> Result<Self, Error> {
        let Target::S3 {
            endpoint,
            region,
            bucket,
            prefix,
            path_style,
            key,
            secret,
        } = target
        else {
            return Err(Error::Invalid("target"));
        };
        let site = site(&endpoint, &bucket, &prefix, path_style, &limits)?;
        ensure(is_word(&region, 64), "region")?;
        ensure(is_word(&key, 128), "key")?;
        let spaced = secret.chars().any(|letter| letter.is_whitespace());
        ensure(
            !secret.is_empty() && secret.len() <= SECRET_MAX && !spaced,
            "secret",
        )?;
        Ok(Self {
            http: client(&limits, site.secure)?,
            site,
            signer: Signer::new(region, key, secret),
            limits,
        })
    }

    pub(crate) async fn put(&self, name: &str, body: Body, len: u64) -> Result<Stored, Error> {
        let summed = body.clone();
        let sum = aside(self.limits.idle, move |pulse| {
            summed.each(len, pulse, |_| Ok(()))
        })
        .await?;
        let mut ask = self.object(Method::PUT, name);
        ask.body = Some((&body, len, sum));
        self.ask(&ask).await?;
        Ok(Stored {
            size: len,
            sha256: hex(&sum),
        })
    }

    pub(crate) async fn get(&self, name: &str) -> Result<Download, Error> {
        let (response, _) = self.ask(&self.object(Method::GET, name)).await?;
        let size = length(response.headers())?;
        Ok(Download {
            source: Source::Answer(Box::new(response)),
            size,
            left: size,
            idle: self.limits.idle,
        })
    }

    pub(crate) async fn head(&self, name: &str) -> Result<Option<Head>, Error> {
        match self.ask(&self.object(Method::HEAD, name)).await {
            Ok((response, _)) => Ok(Some(Head {
                size: length(response.headers())?,
                modified: modified(response.headers()),
            })),
            Err(failed) if failed.error == Error::Missing => Ok(None),
            Err(failed) => Err(failed.error),
        }
    }

    pub(crate) async fn delete(&self, name: &str) -> Result<(), Error> {
        match self.ask(&self.object(Method::DELETE, name)).await {
            Err(failed) if failed.code == "NoSuchKey" => Ok(()),
            outcome => outcome.map(|_| ()).map_err(Error::from),
        }
    }

    pub(crate) async fn features(&self) -> Result<Features, Error> {
        let versions = match self.document(&[("versioning", "")]).await {
            Ok(text) => protection::versions(&xml::document(&text)?),
            Err(failed) if failed.lacks_right() => None,
            Err(failed) if failed.is_unknown_question() => Some(false),
            Err(failed) => return Err(failed.error),
        };
        let old_versions = match versions {
            Some(true) => self.old_versions().await?,
            _ => None,
        };
        let (object_lock, lock) = match self.document(&[("object-lock", "")]).await {
            Ok(text) => {
                let document = xml::document(&text)?;
                let locked = xml::within(&document, "ObjectLockEnabled") == Some("Enabled");
                if xml::is(&document, "ObjectLockConfiguration") {
                    let lock = protection::lock(&document).filter(|_| locked);
                    (Some(locked), lock)
                } else {
                    (None, None)
                }
            }
            Err(failed) if failed.lacks_right() => (None, None),
            Err(failed) if failed.error == Error::Missing || failed.is_unknown_question() => {
                (Some(false), None)
            }
            Err(failed) => return Err(failed.error),
        };
        let can_delete = match self.ask(&self.object(Method::DELETE, PROBE)).await {
            Ok((response, _)) => (response.status() == StatusCode::NO_CONTENT).then_some(true),
            Err(failed) if failed.lacks_right() || failed.error == Error::Locked => Some(false),
            Err(failed) if failed.confirms_nothing() => None,
            Err(failed) => return Err(failed.error),
        };
        Ok(Features {
            versions,
            object_lock,
            lock,
            old_versions,
            can_delete,
        })
    }

    async fn old_versions(&self) -> Result<Option<Kept>, Error> {
        match self.document(&[("lifecycle", "")]).await {
            Ok(text) => Ok(xml::document(&text)
                .ok()
                .and_then(|rules| protection::old_versions(&rules, &self.site.prefix))),
            Err(failed) if failed.again => Err(failed.error),
            Err(failed) => {
                let no_rules =
                    failed.error == Error::Missing && failed.code == "NoSuchLifecycleConfiguration";
                Ok(no_rules.then_some(Kept::Forever))
            }
        }
    }

    async fn page(
        &self,
        prefix: &str,
        delimiter: Option<&str>,
        cursor: &Cursor,
    ) -> Result<Option<String>, Error> {
        let token = match cursor {
            Cursor::Start => None,
            Cursor::After(token) => Some(token.as_str()),
            Cursor::End => return Ok(None),
        };
        let full = format!("{}{prefix}", self.site.prefix);
        let mut pairs = vec![
            ("encoding-type", "url"),
            ("list-type", "2"),
            ("max-keys", "1000"),
            ("prefix", full.as_str()),
        ];
        pairs.extend(delimiter.map(|delimiter| ("delimiter", delimiter)));
        pairs.extend(token.map(|token| ("continuation-token", token)));
        Ok(Some(self.document(&pairs).await?))
    }

    fn objects(&self, list: &List<'_, '_>, prefix: &str) -> Page {
        let mut page = Page::default();
        for node in xml::named(list.root, "Contents") {
            let name = xml::child(node, "Key")
                .and_then(|key| list.written(key))
                .and_then(|key| key.strip_prefix(&self.site.prefix).map(str::to_owned))
                .filter(|name| name.starts_with(prefix) && name::admitted(name));
            let size = xml::child(node, "Size").and_then(|size| size.parse().ok());
            let (Some(name), Some(size)) = (name, size) else {
                page.skipped += 1;
                continue;
            };
            let modified = xml::child(node, "LastModified")
                .and_then(|at| DateTime::parse_from_rfc3339(at).ok())
                .map(|at| at.with_timezone(&Utc));
            page.entries.push(Entry {
                name,
                size,
                modified,
            });
        }
        page
    }

    fn folders(&self, list: &List<'_, '_>, prefix: &str) -> Result<FolderPage, Error> {
        let mut page = FolderPage::default();
        for node in xml::named(list.root, "Contents") {
            let Some(key) = xml::child(node, "Key").and_then(|key| list.written(key)) else {
                page.skipped += 1;
                continue;
            };
            let inside = key.strip_prefix(&self.site.prefix);
            let inside = inside.and_then(|name| name.strip_prefix(prefix));
            if inside.is_some_and(|name| name.contains('/')) {
                return Err(xml::unreadable());
            }
        }
        let groups = xml::named(list.root, "CommonPrefixes");
        for node in groups.flat_map(|group| xml::named(group, "Prefix")) {
            let key = node.text().and_then(|key| list.written(key));
            let name = key.as_deref().and_then(|key| {
                let folder = key.strip_prefix(&self.site.prefix)?.strip_suffix('/')?;
                let name = folder.strip_prefix(prefix)?;
                (name::admitted(folder) && !name.contains('/')).then(|| name.to_owned())
            });
            match name {
                Some(name) => page.names.push(name),
                None => page.skipped += 1,
            }
        }
        Ok(page)
    }

    fn object(&self, method: Method, name: &str) -> Ask<'static> {
        let key = format!("{}{name}", self.site.prefix);
        Ask {
            method,
            path: format!("{}/{}", self.site.root, encode(&key, b"/")),
            query: String::new(),
            body: None,
            whole: false,
        }
    }

    async fn document(&self, pairs: &[(&str, &str)]) -> Result<String, Failed> {
        let root = self.site.root.as_str();
        let ask = Ask {
            method: Method::GET,
            path: if root.is_empty() { "/" } else { root }.to_owned(),
            query: query(pairs),
            body: None,
            whole: true,
        };
        let (_, text) = self.ask(&ask).await?;
        String::from_utf8(text).map_err(|_| xml::unreadable().into())
    }

    async fn ask(&self, ask: &Ask<'_>) -> Result<(Response, Vec<u8>), Failed> {
        let attempts = match ask.method {
            Method::DELETE => 1,
            _ => self.limits.attempts,
        };
        let mut attempt = 1;
        loop {
            let failed = match self.once(ask).await {
                Ok(answer) => return Ok(answer),
                Err(failed) => failed,
            };
            tracing::debug!(method = %ask.method, attempt, error = %failed.error, "the storage refused");
            if !failed.again || attempt >= attempts {
                return Err(failed);
            }
            sleep(
                self.limits
                    .backoff
                    .saturating_mul(1 << (attempt - 1).min(5)),
            )
            .await;
            attempt += 1;
        }
    }

    async fn once(&self, ask: &Ask<'_>) -> Result<(Response, Vec<u8>), Failed> {
        let sum = ask
            .body
            .map_or_else(|| Sha256::digest(b"").into(), |(_, _, sum)| sum);
        let payload = hex(&sum);
        let now = Utc::now();
        let mut headers = BTreeMap::from([
            ("host", self.site.host.clone()),
            ("x-amz-content-sha256", payload.clone()),
            ("x-amz-date", now.format(INSTANT).to_string()),
        ]);
        if ask.body.is_some() {
            headers.insert("x-amz-checksum-sha256", STANDARD.encode(sum));
        }
        let subject = Subject {
            method: ask.method.as_str(),
            path: &ask.path,
            query: &ask.query,
            headers: &headers,
            payload: &payload,
        };
        let signed = self.signer.authorization(now, &subject)?;
        let mut signed = HeaderValue::from_str(&signed).map_err(|_| Error::Invalid("key"))?;
        signed.set_sensitive(true);
        let mark = if ask.query.is_empty() { "" } else { "?" };
        let url = format!("{}{}{mark}{}", self.site.base, ask.path, ask.query);
        let mut request = self.http.request(ask.method.clone(), url);
        for (name, value) in &headers {
            request = request.header(*name, value);
        }
        request = request.header(AUTHORIZATION, signed);
        let pulse = Arc::new(Pulse::default());
        if let Some((body, len, _)) = ask.body {
            let flow = Flow::new(body.clone(), len, pulse.clone());
            request = request
                .header(CONTENT_LENGTH, len)
                .body(reqwest::Body::wrap(flow));
        }
        let mut response = watched(self.limits.idle, &pulse, request.send())
            .await?
            .map_err(broken)?;
        let status = response.status();
        if !status.is_success() {
            let text = self
                .gather(&mut response, REFUSAL_MAX)
                .await
                .unwrap_or_default();
            return Err(refused(status.as_u16(), &String::from_utf8_lossy(&text)));
        }
        if !self.is_confirmed(&ask.method, &mut response).await? {
            return Err(Error::answered(status.as_u16(), "", "").into());
        }
        let text = if ask.whole {
            self.gather(&mut response, ANSWER_MAX).await?
        } else {
            Vec::new()
        };
        Ok((response, text))
    }

    async fn is_confirmed(&self, method: &Method, response: &mut Response) -> Result<bool, Error> {
        Ok(match (method.as_str(), response.status()) {
            ("GET" | "HEAD", StatusCode::OK) | ("DELETE", StatusCode::NO_CONTENT) => true,
            ("PUT", StatusCode::OK) => response.headers().contains_key(ETAG),
            ("DELETE", StatusCode::OK) => {
                let chunk = next_chunk(response, self.limits.idle).await?;
                chunk.is_none()
            }
            _ => false,
        })
    }

    async fn gather(&self, response: &mut Response, max: usize) -> Result<Vec<u8>, Error> {
        let mut text = Vec::new();
        let whole = async {
            while let Some(chunk) = next_chunk(response, self.limits.idle).await? {
                if text.len() + chunk.len() > max {
                    return Err(Error::other("answer_too_long"));
                }
                text.extend_from_slice(&chunk);
            }
            Ok(())
        };
        timeout(self.limits.idle.saturating_mul(ANSWER_IDLES), whole)
            .await
            .map_err(|_| Error::Unreachable)??;
        Ok(text)
    }
}

pub(crate) async fn next_chunk(
    response: &mut Response,
    idle: Duration,
) -> Result<Option<bytes::Bytes>, Error> {
    timeout(idle, response.chunk())
        .await
        .map_err(|_| Error::Unreachable)?
        .map_err(broken)
}

fn broken(error: reqwest::Error) -> Error {
    let error = error.without_url();
    let mut reason = error.to_string();
    let mut source = std::error::Error::source(&error);
    while let Some(cause) = source {
        reason = format!("{reason}: {cause}");
        source = cause.source();
    }
    tracing::warn!(reason, "the storage does not answer");
    Error::Unreachable
}

fn refused(status: u16, text: &str) -> Failed {
    let document = xml::document(text).ok();
    let field = |name| {
        document
            .as_ref()
            .and_then(|document| xml::within(document, name))
    };
    let code = code_of(field("Code").unwrap_or_default());
    let busy = matches!(code, "RequestTimeout" | "OperationAborted");
    Failed {
        error: Error::answered(status, code, field("Message").unwrap_or_default()),
        code: code.to_owned(),
        again: busy || matches!(status, 429 | 500 | 502 | 503 | 504),
    }
}

fn length(headers: &HeaderMap) -> Result<u64, Error> {
    headers
        .get(CONTENT_LENGTH)
        .and_then(|length| length.to_str().ok()?.parse().ok())
        .ok_or_else(|| Error::other("no_length"))
}

fn modified(headers: &HeaderMap) -> Option<DateTime<Utc>> {
    let at = headers.get(LAST_MODIFIED)?.to_str().ok()?;
    Some(DateTime::parse_from_rfc2822(at).ok()?.with_timezone(&Utc))
}

fn client(limits: &Limits, secure: bool) -> Result<Client, Error> {
    let failed = |error: &dyn std::error::Error| {
        tracing::warn!(%error, "the client of the storage cannot be built");
        Error::other("no_client")
    };
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let mut tls = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .and_then(BuilderVerifierExt::with_platform_verifier)
        .map_err(|error| failed(&error))?
        .with_no_client_auth();
    tls.alpn_protocols = vec![b"http/1.1".to_vec()];
    let mut builder = Client::builder()
        .user_agent(concat!(
            env!("CARGO_PKG_NAME"),
            "/",
            env!("CARGO_PKG_VERSION")
        ))
        .connect_timeout(limits.connect)
        .redirect(Policy::none())
        .pool_max_idle_per_host(0)
        .tls_backend_preconfigured(tls);
    if !secure {
        builder = builder.no_proxy();
    }
    builder.build().map_err(|error| failed(&error))
}

struct List<'a, 'input> {
    root: Node<'a, 'input>,
    encoded: bool,
    next: Option<String>,
}

impl<'a, 'input> List<'a, 'input> {
    fn read(document: &'a Document<'input>) -> Result<Self, Error> {
        if !xml::is(document, "ListBucketResult") {
            return Err(xml::unreadable());
        }
        let root = document.root_element();
        let next = xml::child(root, "NextContinuationToken").map(str::to_owned);
        let next = match (xml::child(root, "IsTruncated"), next) {
            (Some("false"), _) => None,
            (Some("true"), Some(next)) => Some(next),
            _ => return Err(xml::unreadable()),
        };
        Ok(Self {
            root,
            encoded: xml::child(root, "EncodingType") == Some("url"),
            next,
        })
    }

    fn written(&self, text: &str) -> Option<String> {
        if self.encoded {
            xml::decode(text)
        } else {
            Some(text.to_owned())
        }
    }
}

#[derive(Default)]
struct Pages {
    cursor: Cursor,
    seen: HashSet<Sum>,
}

#[derive(Default)]
enum Cursor {
    #[default]
    Start,
    After(String),
    End,
}

impl Pages {
    fn turn(&mut self, next: Option<String>) -> Result<(), Error> {
        self.cursor = match next {
            None => Cursor::End,
            Some(next) => {
                let is_new = self.seen.insert(Sha256::digest(&next).into());
                if !is_new || self.seen.len() > PAGES_MAX {
                    return Err(Error::other("endless_list"));
                }
                Cursor::After(next)
            }
        };
        Ok(())
    }
}

pub(crate) struct Keys {
    s3: Arc<S3>,
    prefix: String,
    pages: Pages,
}

impl Keys {
    pub(crate) fn new(s3: Arc<S3>, prefix: String) -> Self {
        Self {
            s3,
            prefix,
            pages: Pages::default(),
        }
    }

    pub(crate) async fn next(&mut self) -> Result<Option<Page>, Error> {
        let asked = self.s3.page(&self.prefix, None, &self.pages.cursor);
        let Some(text) = asked.await? else {
            return Ok(None);
        };
        let document = xml::document(&text)?;
        let list = List::read(&document)?;
        let page = self.s3.objects(&list, &self.prefix);
        self.pages.turn(list.next)?;
        Ok(Some(page))
    }
}

pub(crate) struct Folders {
    s3: Arc<S3>,
    prefix: String,
    pages: Pages,
    given: HashSet<Sum>,
}

impl Folders {
    pub(crate) fn new(s3: Arc<S3>, prefix: String) -> Self {
        Self {
            s3,
            prefix,
            pages: Pages::default(),
            given: HashSet::new(),
        }
    }

    pub(crate) async fn next(&mut self) -> Result<Option<FolderPage>, Error> {
        let asked = self.s3.page(&self.prefix, Some("/"), &self.pages.cursor);
        let Some(text) = asked.await? else {
            return Ok(None);
        };
        let document = xml::document(&text)?;
        let list = List::read(&document)?;
        let mut page = self.s3.folders(&list, &self.prefix)?;
        if self.given.len() + page.names.len() > FOLDERS_MAX {
            return Err(Error::other("endless_list"));
        }
        self.pages.turn(list.next)?;
        page.names
            .retain(|name| self.given.insert(Sha256::digest(name).into()));
        Ok(Some(page))
    }
}
