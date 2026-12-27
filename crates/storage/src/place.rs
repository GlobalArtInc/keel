use std::net::IpAddr;
use std::ops::RangeInclusive;

use reqwest::Url;
use url::Host;

use crate::encode;
use crate::fault::{Fault, Invalid};

pub(crate) const REGION: &str = "us-east-1";
const ENDPOINT_CAP: usize = 1 << 10;
const BUCKET: RangeInclusive<usize> = 3..=63;
const PREFIX_CAP: usize = 512;
const KEY_CAP: usize = 1 << 10;
const REGION_CAP: usize = 64;
const CLASS_CAP: usize = 32;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Style {
    #[default]
    Path,
    Host,
}

impl Style {
    pub(crate) fn other(self) -> Self {
        match self {
            Self::Path => Self::Host,
            Self::Host => Self::Path,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Place {
    endpoint: Url,
    bucket: String,
    prefix: String,
    region: String,
    style: Style,
}

impl Place {
    pub fn new(
        endpoint: &str,
        bucket: &str,
        prefix: &str,
        region: Option<&str>,
        style: Style,
    ) -> Result<Self, Invalid> {
        let endpoint = Url::parse(endpoint)
            .ok()
            .filter(is_usable)
            .ok_or(Invalid::Endpoint)?;
        if !is_bucket(bucket) {
            return Err(Invalid::Bucket);
        }
        if !prefix.is_empty() && (prefix.len() > PREFIX_CAP || !is_name(prefix)) {
            return Err(Invalid::Prefix);
        }
        let region = region.unwrap_or(REGION);
        if !is_region(region) {
            return Err(Invalid::Region);
        }
        let place = Self {
            endpoint,
            bucket: bucket.to_owned(),
            prefix: prefix.to_owned(),
            region: region.to_owned(),
            style: Style::Path,
        };
        place.styled(style).ok_or(Invalid::Style)
    }

    pub fn endpoint(&self) -> &str {
        self.endpoint.as_str()
    }

    pub fn bucket(&self) -> &str {
        &self.bucket
    }

    pub fn prefix(&self) -> &str {
        &self.prefix
    }

    pub fn region(&self) -> &str {
        &self.region
    }

    pub fn style(&self) -> Style {
        self.style
    }

    pub(crate) fn styled(&self, style: Style) -> Option<Self> {
        let holds = style == Style::Path || self.literal().is_none();
        holds.then(|| Self {
            style,
            ..self.clone()
        })
    }

    pub(crate) fn is_plain(&self) -> bool {
        self.endpoint.scheme() == "http"
    }

    pub(crate) fn literal(&self) -> Option<IpAddr> {
        match self.endpoint.host()? {
            Host::Domain(_) => None,
            Host::Ipv4(place) => Some(place.into()),
            Host::Ipv6(place) => Some(place.into()),
        }
    }

    pub(crate) fn name(&self) -> String {
        let name = self.endpoint.host_str().unwrap_or_default();
        match self.style {
            Style::Path => name.to_owned(),
            Style::Host => format!("{}.{name}", self.bucket),
        }
    }

    pub(crate) fn port(&self) -> u16 {
        self.endpoint.port_or_known_default().unwrap_or_default()
    }

    pub(crate) fn host(&self) -> String {
        match self.endpoint.port() {
            Some(port) => format!("{}:{port}", self.name()),
            None => self.name(),
        }
    }

    pub(crate) fn path(&self, key: Option<&str>) -> String {
        let mut path = self.endpoint.path().trim_end_matches('/').to_owned();
        if self.style == Style::Path {
            path.push('/');
            path.push_str(&self.bucket);
        }
        if let Some(key) = key {
            path.push('/');
            path.push_str(&encode::path(key));
        }
        if path.is_empty() {
            path.push('/');
        }
        path
    }

    pub(crate) fn url(&self, path: &str, query: &str) -> Option<Url> {
        let scheme = self.endpoint.scheme();
        let mark = if query.is_empty() { "" } else { "?" };
        let url = format!("{scheme}://{}{path}{mark}{query}", self.host());
        Url::parse(&url).ok().filter(|url| url.path() == path)
    }

    pub(crate) fn full(&self, key: &str) -> String {
        if self.prefix.is_empty() {
            key.to_owned()
        } else {
            format!("{}/{key}", self.prefix)
        }
    }

    pub(crate) fn object(&self, key: &str) -> Result<String, Fault> {
        let full = self.full(key);
        if is_name(key) && full.len() <= KEY_CAP {
            Ok(full)
        } else {
            Err(Fault::Name)
        }
    }

    pub(crate) fn within(&self, prefix: &str) -> Result<String, Fault> {
        if prefix.is_empty() {
            return Ok(self.full(prefix));
        }
        self.object(prefix.strip_suffix('/').unwrap_or(prefix))?;
        Ok(self.full(prefix))
    }

    pub(crate) fn own<'a>(&self, full: &'a str) -> Option<&'a str> {
        if self.prefix.is_empty() {
            Some(full)
        } else {
            full.strip_prefix(&self.prefix)?.strip_prefix('/')
        }
    }
}

fn is_usable(url: &Url) -> bool {
    matches!(url.scheme(), "http" | "https")
        && url.host_str().is_some_and(|host| !host.is_empty())
        && url.username().is_empty()
        && url.password().is_none()
        && url.query().is_none()
        && url.fragment().is_none()
        && url.as_str().len() <= ENDPOINT_CAP
        && !url.path().contains("//")
        && url.path().bytes().all(
            |byte| matches!(byte, b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/'),
        )
}

// https://docs.aws.amazon.com/AmazonS3/latest/userguide/bucketnamingrules.html
fn is_bucket(name: &str) -> bool {
    let is_edge = |byte: &u8| byte.is_ascii_lowercase() || byte.is_ascii_digit();
    let bytes = name.as_bytes();
    BUCKET.contains(&bytes.len())
        && bytes.first().is_some_and(is_edge)
        && bytes.last().is_some_and(is_edge)
        && bytes
            .iter()
            .all(|byte| is_edge(byte) || matches!(byte, b'-' | b'.'))
        && !name.contains("..")
        && name.parse::<IpAddr>().is_err()
}

pub(crate) fn is_name(text: &str) -> bool {
    text.split('/')
        .all(|part| !matches!(part, "" | "." | "..") && !part.contains(char::is_control))
}

pub(crate) fn is_region(text: &str) -> bool {
    (1..=REGION_CAP).contains(&text.len())
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

pub(crate) fn is_class(text: &str) -> bool {
    (1..=CLASS_CAP).contains(&text.len())
        && text
            .bytes()
            .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit() || byte == b'_')
}
