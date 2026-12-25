use std::collections::{BTreeMap, VecDeque};
use std::io;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::{Query, Request, State};
use axum::http::header::{CONTENT_LENGTH, ETAG, LAST_MODIFIED, LOCATION};
use axum::http::request::Parts;
use axum::http::{Method, StatusCode};
use axum::response::{IntoResponse, Response};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use futures::{StreamExt, stream};
use hmac::{Hmac, KeyInit, Mac};
use sha2::{Digest, Sha256};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use tokio::time::sleep;

pub const KEY: &str = "KEYFORTESTS";
pub const SECRET: &str = "secret/for+tests";
pub const REGION: &str = "test-1";
pub const BUCKET: &str = "copies";
const MODIFIED: &str = "Fri, 25 Dec 2026 10:00:00 GMT";

pub enum Reply {
    Refuse(u16, &'static str),
    Redirect(String),
    Say(String),
    CutAnswer,
    CutRequest,
    HalfAnswer,
    Late(Duration),
    Silence,
}

#[derive(Default)]
pub struct Bucket {
    pub objects: BTreeMap<String, Vec<u8>>,
    pub foreign: Vec<&'static str>,
    pub replies: VecDeque<Reply>,
    pub denied: Vec<&'static str>,
    pub versions: bool,
    pub lock: Option<&'static str>,
    pub rules: Option<String>,
    pub asked: Vec<Method>,
}

pub struct FakeS3 {
    pub endpoint: String,
    bucket: Arc<Mutex<Bucket>>,
    task: JoinHandle<()>,
}

impl FakeS3 {
    pub async fn start() -> Self {
        let bucket = Arc::<Mutex<Bucket>>::default();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let app = Router::new().fallback(serve).with_state(bucket.clone());
        let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Self {
            endpoint,
            bucket,
            task,
        }
    }

    pub fn bucket(&self) -> MutexGuard<'_, Bucket> {
        self.bucket.lock().unwrap()
    }

    pub fn reply(&self, replies: impl IntoIterator<Item = Reply>) {
        let mut bucket = self.bucket();
        bucket.asked.clear();
        bucket.replies = replies.into_iter().collect();
    }
}

impl Drop for FakeS3 {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn serve(State(bucket): State<Arc<Mutex<Bucket>>>, request: Request) -> Response {
    let (head, body) = request.into_parts();
    let reply = {
        let mut bucket = bucket.lock().unwrap();
        bucket.asked.push(head.method.clone());
        bucket.replies.pop_front()
    };
    if let Some(Reply::CutRequest) = reply {
        body.into_data_stream().next().await;
        std::panic::resume_unwind(Box::new("the connection is dropped"));
    }
    let body = to_bytes(body, usize::MAX).await.unwrap();
    match reply {
        Some(Reply::Refuse(status, code)) => return refuse(status, code),
        Some(Reply::Redirect(to)) => return (StatusCode::FOUND, [(LOCATION, to)]).into_response(),
        Some(Reply::Say(text)) => return text.into_response(),
        Some(Reply::Late(pause)) => sleep(pause).await,
        Some(Reply::Silence) => std::future::pending().await,
        _ => {}
    }
    if !is_signed(&head, &body) {
        return refuse(403, "SignatureDoesNotMatch");
    }
    let Query(query) = Query::<BTreeMap<String, String>>::try_from_uri(&head.uri).unwrap();
    let question = ["versioning", "object-lock", "lifecycle"]
        .into_iter()
        .find(|name| query.contains_key(*name));
    let mut bucket = bucket.lock().unwrap();
    let action = question.unwrap_or(head.method.as_str());
    if bucket.denied.contains(&action) {
        return refuse(403, "AccessDenied");
    }
    let key = key_of(head.uri.path());
    match (head.method.as_str(), question, key) {
        (_, Some("versioning"), _) => versioning(bucket.versions).into_response(),
        (_, Some("lifecycle"), _) => match &bucket.rules {
            Some(rules) => {
                format!("<LifecycleConfiguration>{rules}</LifecycleConfiguration>").into_response()
            }
            None => refuse(404, "NoSuchLifecycleConfiguration"),
        },
        (_, Some(_), _) => match bucket.lock {
            Some(rule) => object_lock(rule).into_response(),
            None => refuse(404, "ObjectLockConfigurationNotFoundError"),
        },
        ("GET", _, None) => list(&bucket, &query).into_response(),
        ("PUT", _, Some(key)) => {
            let sum = STANDARD.encode(Sha256::digest(&body));
            assert_eq!(head.headers["x-amz-checksum-sha256"], sum.as_str());
            bucket.objects.insert(key, body.into());
            [(ETAG, "\"an opaque mark\"")].into_response()
        }
        ("DELETE", _, Some(key)) => {
            bucket.objects.remove(&key);
            StatusCode::NO_CONTENT.into_response()
        }
        (_, _, Some(key)) => match bucket.objects.get(&key) {
            Some(content) => object(content, reply.as_ref()),
            None => refuse(404, "NoSuchKey"),
        },
        _ => refuse(405, "MethodNotAllowed"),
    }
}

fn object(content: &[u8], reply: Option<&Reply>) -> Response {
    let headers = [
        (CONTENT_LENGTH, content.len().to_string()),
        (LAST_MODIFIED, MODIFIED.to_owned()),
    ];
    let rest = match reply {
        Some(Reply::CutAnswer) => stream::once(async {
            tokio::task::yield_now().await;
            Err(io::Error::other("cut"))
        })
        .boxed(),
        Some(Reply::HalfAnswer) => stream::pending().boxed(),
        _ => return (headers, content.to_vec()).into_response(),
    };
    let half = content[..content.len() / 2].to_vec();
    let parts = stream::iter([Ok(half)]).chain(rest);
    (headers, Body::from_stream(parts)).into_response()
}

fn refuse(status: u16, code: &str) -> Response {
    let text = format!("<Error><Code>{code}</Code><Message>{code}</Message></Error>");
    (StatusCode::from_u16(status).unwrap(), text).into_response()
}

fn versioning(enabled: bool) -> String {
    let status = if enabled {
        "<Status>Enabled</Status>"
    } else {
        ""
    };
    format!("<VersioningConfiguration>{status}</VersioningConfiguration>")
}

fn object_lock(rule: &str) -> String {
    format!(
        "<ObjectLockConfiguration><ObjectLockEnabled>Enabled</ObjectLockEnabled>{rule}</ObjectLockConfiguration>"
    )
}

fn list(bucket: &Bucket, query: &BTreeMap<String, String>) -> String {
    let after = query
        .get("continuation-token")
        .map(|token| token.strip_prefix("after +/=").unwrap());
    let max: usize = query["max-keys"].parse().unwrap();
    let (prefix, delimiter) = (query["prefix"].as_str(), query.get("delimiter"));
    let keys = bucket.objects.iter();
    let mut found: Vec<(&str, Option<usize>)> = keys
        .filter(|(key, _)| key.starts_with(prefix))
        .map(|(key, content)| {
            let rest = &key[prefix.len()..];
            match delimiter.and_then(|delimiter| rest.find(delimiter.as_str())) {
                Some(at) => (&key[..=prefix.len() + at], None),
                None => (key.as_str(), Some(content.len())),
            }
        })
        .filter(|(key, _)| after.is_none_or(|after| *key > after))
        .collect();
    found.dedup();
    let next = found.len() > max;
    found.truncate(max);
    let token = match found.last() {
        Some((last, _)) if next => {
            format!("<NextContinuationToken>after +/={last}</NextContinuationToken>")
        }
        _ => String::new(),
    };
    if after.is_none() {
        let size = delimiter.is_none().then_some(1);
        found.extend(bucket.foreign.iter().map(|key| (*key, size)));
    }
    let rows: String = found.iter().map(|(key, size)| row(key, *size)).collect();
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<ListBucketResult xmlns=\"http://s3.amazonaws.com/doc/2006-03-01/\"><EncodingType>url</EncodingType><IsTruncated>{next}</IsTruncated>{token}{rows}</ListBucketResult>"
    )
}

fn row(key: &str, size: Option<usize>) -> String {
    let key: String = key.bytes().map(written).collect();
    match size {
        Some(size) => format!(
            "<Contents><Key>{key}</Key><LastModified>2026-12-25T10:00:00.000Z</LastModified><Size>{size}</Size></Contents>"
        ),
        None => format!("<CommonPrefixes><Prefix>{key}</Prefix></CommonPrefixes>"),
    }
}

fn written(byte: u8) -> String {
    match byte {
        b' ' => "+".to_owned(),
        byte if byte.is_ascii_alphanumeric() || b"-_./".contains(&byte) => {
            char::from(byte).to_string()
        }
        byte => format!("%{byte:02X}"),
    }
}

fn key_of(path: &str) -> Option<String> {
    let key = path.strip_prefix(&format!("/{BUCKET}/"))?;
    let mut bytes = key.bytes();
    let mut plain = Vec::new();
    while let Some(byte) = bytes.next() {
        plain.push(if byte == b'%' {
            let pair = [bytes.next().unwrap(), bytes.next().unwrap()];
            u8::from_str_radix(std::str::from_utf8(&pair).unwrap(), 16).unwrap()
        } else {
            byte
        });
    }
    Some(String::from_utf8(plain).unwrap())
}

fn is_signed(head: &Parts, body: &[u8]) -> bool {
    let header = |name: &str| match head.headers.get(name) {
        Some(value) => value.to_str().unwrap(),
        None => "",
    };
    let signed = header("authorization");
    let field = |name: &str| {
        let mut parts = signed.split([' ', ',']);
        parts
            .find_map(|part| part.strip_prefix(name)?.strip_prefix('='))
            .unwrap_or_default()
    };
    let names = field("SignedHeaders");
    let lines: String = names
        .split(';')
        .map(|name| format!("{name}:{}\n", header(name)))
        .collect();
    let mut query: Vec<&str> = head.uri.query().unwrap_or_default().split('&').collect();
    query.sort_unstable();
    let payload = header("x-amz-content-sha256");
    let request = format!(
        "{}\n{}\n{}\n{lines}\n{names}\n{payload}",
        head.method,
        head.uri.path(),
        query.join("&"),
    );
    let at = header("x-amz-date");
    let day = at.split('T').next().unwrap_or_default();
    let scope = format!("{day}/{REGION}/s3/aws4_request");
    let sum = hex(&Sha256::digest(request.as_bytes()));
    let text = format!("AWS4-HMAC-SHA256\n{at}\n{scope}\n{sum}");
    let mut key = mac(format!("AWS4{SECRET}").as_bytes(), day);
    for part in [REGION, "s3", "aws4_request", &text] {
        key = mac(&key, part);
    }
    payload == hex(&Sha256::digest(body))
        && field("Credential") == format!("{KEY}/{scope}")
        && field("Signature") == hex(&key)
}

fn mac(key: &[u8], message: &str) -> Vec<u8> {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).unwrap();
    mac.update(message.as_bytes());
    mac.finalize().into_bytes().to_vec()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}
