use std::fs::File;
use std::io;
use std::net::IpAddr;
use std::time::Duration;

use reqwest::header::{
    ACCEPT, ACCEPT_ENCODING, AUTHORIZATION, ETAG, HeaderMap, HeaderValue, IF_NONE_MATCH, LOCATION,
};
use reqwest::{Response, StatusCode, Url};
use tokio::io::{AsyncSeekExt as _, AsyncWriteExt as _};
use tokio::task::spawn_blocking;
use tokio::time::timeout;

use crate::address;
use crate::challenge;
use crate::client::{ANY, Client, odd};
use crate::fault::{Fault, FileFault};
use crate::login::Login;
use crate::tls;

pub const FILE_CAP: u64 = 64 << 20;
pub const FILE_LIMIT: Duration = Duration::from_secs(60);

pub(crate) const REDIRECTS: usize = 3;
pub(crate) const URL_CAP: usize = 8 << 10;
const ETAG_CAP: usize = 1 << 10;
const GZIP: &str = "gzip";

#[derive(Debug)]
pub enum Fetched {
    NotModified,
    File { etag: Option<String>, body: File },
}

pub(crate) struct Route<'a> {
    pub url: Url,
    pub from: Vec<IpAddr>,
    pub pass: Option<&'a HeaderValue>,
    pub accept: &'static str,
    pub coding: &'static str,
}

impl Route<'_> {
    pub(crate) fn turn(
        &mut self,
        headers: &HeaderMap,
        places: Vec<IpAddr>,
    ) -> Result<(), FileFault> {
        let next = target(&self.url, headers).ok_or(FileFault::Redirect)?;
        if next.origin() != self.url.origin() {
            self.pass = None;
        }
        self.url = next;
        self.from = places;
        Ok(())
    }
}

impl Client {
    pub async fn admits(&self, url: &str) -> Result<(), FileFault> {
        let url = Url::parse(url)
            .ok()
            .filter(is_usable)
            .ok_or(FileFault::Address)?;
        match timeout(self.limit, self.file_places(&url)).await {
            Ok(places) => places.map(drop).map_err(FileFault::from),
            Err(_) => Err(FileFault::Slow),
        }
    }

    pub async fn file(
        &self,
        url: &str,
        etag: Option<&str>,
        login: Option<&Login>,
        cap: u64,
        limit: Duration,
    ) -> Result<Fetched, FileFault> {
        let url = Url::parse(url)
            .ok()
            .filter(is_usable)
            .ok_or(FileFault::Address)?;
        let etag = etag
            .filter(|etag| is_etag(etag))
            .and_then(|etag| HeaderValue::from_str(etag).ok());
        timeout(
            limit.min(FILE_LIMIT),
            self.fetched(url, etag.as_ref(), login, cap.min(FILE_CAP)),
        )
        .await
        .unwrap_or(Err(FileFault::Slow))
    }

    async fn fetched(
        &self,
        url: Url,
        etag: Option<&HeaderValue>,
        login: Option<&Login>,
        cap: u64,
    ) -> Result<Fetched, FileFault> {
        let mut route = Route {
            url,
            from: Vec::new(),
            pass: login.map(Login::basic),
            accept: ANY,
            coding: GZIP,
        };
        let answer = self.follow(&mut route, etag, REDIRECTS).await?;
        match answer.status() {
            StatusCode::OK => Ok(Fetched::File {
                etag: etag_of(answer.headers()),
                body: kept(answer, cap).await?,
            }),
            StatusCode::NOT_MODIFIED if etag.is_some() => Ok(Fetched::NotModified),
            StatusCode::UNAUTHORIZED => Err(refused(answer.headers(), login, route.pass)),
            StatusCode::FORBIDDEN => Err(FileFault::Denied),
            StatusCode::NOT_FOUND | StatusCode::GONE => Err(FileFault::NotFound),
            status => Err(odd(status).into()),
        }
    }

    pub(crate) async fn follow(
        &self,
        route: &mut Route<'_>,
        etag: Option<&HeaderValue>,
        redirects: usize,
    ) -> Result<Response, FileFault> {
        for _ in 0..=redirects {
            let places = match self.file_places(&route.url).await {
                Err(Fault::Forbidden) if !route.from.is_empty() => {
                    return Err(FileFault::Redirect);
                }
                found => found?,
            };
            if enters_private(&route.from, &places) {
                return Err(FileFault::Redirect);
            }
            let answer = self.ask(route, places.clone(), etag).await?;
            if !is_redirect(answer.status()) {
                return Ok(answer);
            }
            route.turn(answer.headers(), places)?;
        }
        Err(FileFault::Redirects)
    }

    pub(crate) async fn file_places(&self, url: &Url) -> Result<Vec<IpAddr>, Fault> {
        let name = url.host_str().ok_or(Fault::Forbidden)?;
        let port = url.port_or_known_default().ok_or(Fault::Forbidden)?;
        let name = name
            .strip_prefix('[')
            .and_then(|name| name.strip_suffix(']'))
            .unwrap_or(name);
        let places = self.places(name, port).await?;
        if places.iter().any(|place| address::is_metadata(*place)) {
            return Err(Fault::Forbidden);
        }
        Ok(places)
    }

    async fn ask(
        &self,
        route: &Route<'_>,
        places: Vec<IpAddr>,
        etag: Option<&HeaderValue>,
    ) -> Result<Response, Fault> {
        let http = self
            .http(places)
            .no_gzip()
            .no_brotli()
            .no_deflate()
            .no_zstd()
            .build()
            .map_err(|error| tls::fault(&error))?;
        let mut request = http
            .get(route.url.clone())
            .header(ACCEPT, route.accept)
            .header(ACCEPT_ENCODING, route.coding);
        if let Some(etag) = etag {
            request = request.header(IF_NONE_MATCH, etag);
        }
        if let Some(pass) = route.pass {
            request = request.header(AUTHORIZATION, pass);
        }
        request.send().await.map_err(|error| tls::fault(&error))
    }
}

pub(crate) fn enters_private(from: &[IpAddr], to: &[IpAddr]) -> bool {
    from.iter().any(|place| !address::is_private(*place))
        && to.iter().any(|place| address::is_private(*place))
}

fn is_usable(url: &Url) -> bool {
    url.scheme() == "https"
        && url.username().is_empty()
        && url.password().is_none()
        && url.fragment().is_none()
        && url.as_str().len() <= URL_CAP
}

pub(crate) fn is_redirect(status: StatusCode) -> bool {
    matches!(
        status,
        StatusCode::MOVED_PERMANENTLY
            | StatusCode::FOUND
            | StatusCode::SEE_OTHER
            | StatusCode::TEMPORARY_REDIRECT
            | StatusCode::PERMANENT_REDIRECT
    )
}

fn target(url: &Url, headers: &HeaderMap) -> Option<Url> {
    let place = headers.get(LOCATION)?.to_str().ok()?;
    url.join(place).ok().filter(is_usable)
}

fn refused(headers: &HeaderMap, login: Option<&Login>, sent: Option<&HeaderValue>) -> FileFault {
    if challenge::is_for_tokens(headers) {
        FileFault::LoginToken
    } else if sent.is_some() {
        FileFault::LoginWrong
    } else if login.is_some() {
        FileFault::LoginElsewhere
    } else {
        FileFault::LoginMissing
    }
}

fn etag_of(headers: &HeaderMap) -> Option<String> {
    let etag = headers.get(ETAG)?.to_str().ok()?;
    is_etag(etag).then(|| etag.to_owned())
}

fn is_etag(text: &str) -> bool {
    text.len() <= ETAG_CAP
        && text
            .strip_prefix("W/")
            .unwrap_or(text)
            .strip_prefix('"')
            .and_then(|rest| rest.strip_suffix('"'))
            .is_some_and(|tag| tag.bytes().all(|byte| matches!(byte, b'!' | b'#'..=b'~')))
}

async fn kept(mut answer: Response, cap: u64) -> Result<File, FileFault> {
    if answer.content_length().is_some_and(|length| length > cap) {
        return Err(FileFault::TooLarge);
    }
    let file = spawn_blocking(tempfile::tempfile)
        .await
        .map_err(|_| FileFault::Storage(io::ErrorKind::Other))?
        .map_err(|error| unkept(&error))?;
    let mut file = tokio::fs::File::from_std(file);
    let mut room = cap;
    while let Some(chunk) = answer
        .chunk()
        .await
        .map_err(|error| FileFault::from(tls::fault(&error)))?
    {
        room = u64::try_from(chunk.len())
            .ok()
            .and_then(|length| room.checked_sub(length))
            .ok_or(FileFault::TooLarge)?;
        file.write_all(&chunk)
            .await
            .map_err(|error| unkept(&error))?;
    }
    file.flush().await.map_err(|error| unkept(&error))?;
    file.rewind().await.map_err(|error| unkept(&error))?;
    Ok(file.into_std().await)
}

fn unkept(error: &io::Error) -> FileFault {
    FileFault::Storage(error.kind())
}
