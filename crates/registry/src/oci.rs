use std::net::IpAddr;
use std::time::Duration;

use reqwest::header::{HeaderMap, HeaderValue, LINK};
use reqwest::{Method, Response, StatusCode, Url};
use serde::Deserialize;
use tokio::time::timeout;

use crate::challenge::{self, Way};
use crate::client::{
    ANY, Client, JSON, Line, MANIFESTS, digest_of, is_digest, issued, odd, refused,
};
use crate::fault::{Fault, FileFault};
use crate::file::{REDIRECTS, Route, URL_CAP, enters_private, is_redirect};
use crate::login::Login;
use crate::reference::{Repository, is_tag};
use crate::tls;

pub const OCI_LIMIT: Duration = Duration::from_secs(30);
pub const TAG_LIMIT: usize = 10_000;

const PAGE: &str = "n=1000";
const PAGES: usize = 100;
const TAGS_CAP: usize = 4 << 20;
const PART_CAP: usize = 1 << 20;
const AS_IT_IS: &str = "identity";

impl Client {
    pub async fn tags(
        &self,
        repository: &Repository,
        login: Option<&Login>,
        limit: Duration,
    ) -> Result<Vec<String>, FileFault> {
        timeout(limit.min(OCI_LIMIT), self.listed(repository, login))
            .await
            .unwrap_or(Err(FileFault::Slow))
    }

    pub async fn config(
        &self,
        repository: &Repository,
        tag: &str,
        kind: &str,
        login: Option<&Login>,
        limit: Duration,
    ) -> Result<Option<Vec<u8>>, FileFault> {
        let read = self.configured(repository, tag, kind, login);
        timeout(limit.min(OCI_LIMIT), read)
            .await
            .unwrap_or(Err(FileFault::Slow))
    }

    async fn listed(
        &self,
        repository: &Repository,
        login: Option<&Login>,
    ) -> Result<Vec<String>, FileFault> {
        let mut visit = Visit::start(self, repository, login).await?;
        let own = place(repository, "tags/list")?;
        let mut query = PAGE.to_owned();
        let mut tags = Vec::new();
        let mut room = TAGS_CAP;
        for _ in 0..PAGES {
            let mut url = own.clone();
            url.set_query(Some(&query));
            let answer = visit.read(url, JSON).await?;
            let next = next_query(answer.headers())?;
            let body = body_of(answer, room).await?.ok_or(FileFault::TooManyTags)?;
            room -= body.len();
            let page: Page = serde_json::from_slice(&body).map_err(|_| FileFault::NotFile)?;
            tags.extend(page.tags.into_iter().flatten().filter(|tag| is_tag(tag)));
            if tags.len() > TAG_LIMIT {
                return Err(FileFault::TooManyTags);
            }
            match next {
                Some(next) => query = next,
                None => return Ok(tags),
            }
        }
        Err(FileFault::TooManyTags)
    }

    async fn configured(
        &self,
        repository: &Repository,
        tag: &str,
        kind: &str,
        login: Option<&Login>,
    ) -> Result<Option<Vec<u8>>, FileFault> {
        if !is_tag(tag) {
            return Err(FileFault::Address);
        }
        let mut visit = Visit::start(self, repository, login).await?;
        let url = place(repository, &format!("manifests/{tag}"))?;
        let answer = visit.read(url, MANIFESTS).await?;
        let body = body_of(answer, PART_CAP)
            .await?
            .ok_or(FileFault::TooLarge)?;
        let manifest: Manifest = serde_json::from_slice(&body).map_err(|_| FileFault::NotFile)?;
        let Some(config) = manifest.config.filter(|config| config.media_type == kind) else {
            return Ok(None);
        };
        if !is_digest(&config.digest) {
            return Err(FileFault::NotFile);
        }
        let url = place(repository, &format!("blobs/{}", config.digest))?;
        let answer = visit.read(url, ANY).await?;
        let body = body_of(answer, PART_CAP)
            .await?
            .ok_or(FileFault::TooLarge)?;
        if digest_of(&body) != config.digest {
            return Err(FileFault::NotFile);
        }
        Ok(Some(body))
    }
}

#[derive(Deserialize)]
struct Page {
    tags: Option<Vec<String>>,
}

#[derive(Deserialize)]
struct Manifest {
    config: Option<Part>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Part {
    media_type: String,
    digest: String,
}

struct Visit<'a> {
    client: &'a Client,
    repository: &'a Repository,
    login: Option<&'a Login>,
    places: Vec<IpAddr>,
    line: Line,
    pass: Option<HeaderValue>,
}

impl<'a> Visit<'a> {
    async fn start(
        client: &'a Client,
        repository: &'a Repository,
        login: Option<&'a Login>,
    ) -> Result<Self, FileFault> {
        let places = client.file_places(&place(repository, "")?).await?;
        Ok(Self {
            client,
            repository,
            login,
            line: client.line_to(places.clone())?,
            places,
            pass: None,
        })
    }

    async fn ask(&mut self, url: &Url, accept: &'static str) -> Result<Response, Fault> {
        let answer = self
            .line
            .send(Method::GET, url, accept, self.pass.as_ref())
            .await?;
        if answer.status() != StatusCode::UNAUTHORIZED {
            return Ok(answer);
        }
        let way = challenge::way(self.repository.host(), None, answer.headers())?;
        let pass = match (way, self.login) {
            (Way::Basic, Some(login)) if self.pass.is_none() => login.basic().clone(),
            (Way::Basic, login) => return Err(refused(login, true)),
            (Way::Token { realm, service }, _) => self.token(realm, service.as_deref()).await?,
        };
        let pass = &*self.pass.insert(pass);
        self.line.send(Method::GET, url, accept, Some(pass)).await
    }

    async fn token(&self, realm: Url, service: Option<&str>) -> Result<HeaderValue, Fault> {
        let scope = self.repository.scope();
        if realm.host_str() == Some(self.repository.host().door()) {
            return issued(&self.line, realm, service, Some(&scope), self.login).await;
        }
        let places = self.client.file_places(&realm).await?;
        if enters_private(&self.places, &places) {
            return Err(Fault::Forbidden);
        }
        let line = self.client.line_to(places)?;
        issued(&line, realm, service, Some(&scope), self.login).await
    }

    async fn read(&mut self, url: Url, accept: &'static str) -> Result<Response, FileFault> {
        let answer = self.ask(&url, accept).await?;
        if !is_redirect(answer.status()) {
            return given(answer, self.login);
        }
        let mut route = Route {
            url,
            from: Vec::new(),
            pass: self.pass.as_ref(),
            accept,
            coding: AS_IT_IS,
        };
        route.turn(answer.headers(), self.places.clone())?;
        let answer = self.client.follow(&mut route, None, REDIRECTS - 1).await?;
        if answer.status() == StatusCode::UNAUTHORIZED && route.pass.is_none() {
            return Err(match self.login {
                Some(_) => FileFault::LoginElsewhere,
                None => FileFault::LoginMissing,
            });
        }
        given(answer, self.login)
    }
}

fn place(repository: &Repository, path: &str) -> Result<Url, FileFault> {
    repository.url(path).map_err(|_| FileFault::Address)
}

fn given(answer: Response, login: Option<&Login>) -> Result<Response, FileFault> {
    match answer.status() {
        StatusCode::OK => Ok(answer),
        StatusCode::UNAUTHORIZED => Err(refused(login, true).into()),
        StatusCode::FORBIDDEN => Err(FileFault::Denied),
        StatusCode::NOT_FOUND | StatusCode::GONE => Err(FileFault::NotFound),
        status => Err(odd(status).into()),
    }
}

fn next_query(headers: &HeaderMap) -> Result<Option<String>, FileFault> {
    for value in headers.get_all(LINK) {
        let mut rest = value.to_str().map_err(|_| FileFault::NotFile)?;
        while let Some((_, link)) = rest.split_once('<') {
            let (target, after) = link.split_once('>').ok_or(FileFault::NotFile)?;
            let params = after.split('<').next().unwrap_or_default();
            if is_next(params) {
                return target
                    .split_once('?')
                    .and_then(|(_, query)| query.split('#').next())
                    .filter(|query| !query.is_empty() && query.len() <= URL_CAP)
                    .map(|query| Some(query.to_owned()))
                    .ok_or(FileFault::NotFile);
            }
            rest = after;
        }
    }
    Ok(None)
}

fn is_next(params: &str) -> bool {
    params
        .split([';', ','])
        .filter_map(|param| param.split_once('='))
        .filter(|(name, _)| name.trim().eq_ignore_ascii_case("rel"))
        .flat_map(|(_, value)| value.trim().trim_matches('"').split(' '))
        .any(|relation| relation.eq_ignore_ascii_case("next"))
}

async fn body_of(mut answer: Response, cap: usize) -> Result<Option<Vec<u8>>, FileFault> {
    let announced = answer.content_length().unwrap_or_default();
    if usize::try_from(announced).unwrap_or(usize::MAX) > cap {
        return Ok(None);
    }
    let mut body = Vec::new();
    while let Some(chunk) = answer
        .chunk()
        .await
        .map_err(|error| FileFault::from(tls::fault(&error)))?
    {
        if chunk.len() > cap - body.len() {
            return Ok(None);
        }
        body.extend_from_slice(&chunk);
    }
    Ok(Some(body))
}
