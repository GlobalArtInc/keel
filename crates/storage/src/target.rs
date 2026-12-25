use std::fmt;
use std::net::{IpAddr, Ipv4Addr};
use std::path::PathBuf;
use std::time::Duration;

use reqwest::Url;

use crate::Error;

const PREFIX_MAX: usize = 500;
const HIDDEN: &str = "***";

#[derive(Clone)]
#[non_exhaustive]
pub enum Target {
    S3 {
        endpoint: String,
        region: String,
        bucket: String,
        prefix: String,
        path_style: bool,
        key: String,
        secret: String,
    },
    Folder {
        path: PathBuf,
    },
}

impl fmt::Debug for Target {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::S3 {
                endpoint,
                region,
                bucket,
                prefix,
                path_style,
                ..
            } => f
                .debug_struct("S3")
                .field(
                    "endpoint",
                    &address(endpoint).map_or(HIDDEN, |_| endpoint.as_str()),
                )
                .field("region", region)
                .field("bucket", bucket)
                .field("prefix", prefix)
                .field("path_style", path_style)
                .field("key", &HIDDEN)
                .field("secret", &HIDDEN)
                .finish(),
            Self::Folder { path } => f.debug_struct("Folder").field("path", path).finish(),
        }
    }
}

#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct Limits {
    pub connect: Duration,
    pub idle: Duration,
    pub attempts: u32,
    pub backoff: Duration,
    pub plain_loopback: bool,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            connect: Duration::from_secs(10),
            idle: Duration::from_secs(60),
            attempts: 3,
            backoff: Duration::from_millis(500),
            plain_loopback: false,
        }
    }
}

pub(crate) struct Site {
    pub base: String,
    pub host: String,
    pub root: String,
    pub prefix: String,
    pub secure: bool,
}

pub(crate) fn site(
    endpoint: &str,
    bucket: &str,
    prefix: &str,
    path_style: bool,
    limits: &Limits,
) -> Result<Site, Error> {
    let url = address(endpoint)?;
    let host = url.host_str().unwrap_or_default();
    let secure = url.scheme() == "https";
    let loopback = limits.plain_loopback && host == Ipv4Addr::LOCALHOST.to_string();
    ensure(secure || loopback, "endpoint")?;
    ensure(is_bucket(bucket), "bucket")?;
    let numeric = host.starts_with('[') || host.parse::<IpAddr>().is_ok();
    ensure(path_style || !numeric, "path_style")?;
    let authority = match url.port() {
        Some(port) => format!("{host}:{port}"),
        None => host.to_owned(),
    };
    let (host, root) = if path_style {
        (authority, format!("/{bucket}"))
    } else {
        (format!("{bucket}.{authority}"), String::new())
    };
    Ok(Site {
        base: format!("{}://{host}", url.scheme()),
        host,
        root,
        prefix: folder_of(prefix)?,
        secure,
    })
}

fn address(endpoint: &str) -> Result<Url, Error> {
    let url = Url::parse(endpoint).map_err(|_| Error::Invalid("endpoint"))?;
    let bare = matches!(url.scheme(), "http" | "https")
        && url.has_host()
        && url.username().is_empty()
        && url.password().is_none()
        && url.path() == "/"
        && url.query().is_none()
        && url.fragment().is_none();
    ensure(bare, "endpoint").map(|()| url)
}

pub(crate) fn ensure(holds: bool, what: &'static str) -> Result<(), Error> {
    if holds {
        Ok(())
    } else {
        Err(Error::Invalid(what))
    }
}

fn is_bucket(bucket: &str) -> bool {
    let edge = |byte: Option<&u8>| byte.is_some_and(u8::is_ascii_alphanumeric);
    let bytes = bucket.as_bytes();
    (3..=63).contains(&bytes.len())
        && edge(bytes.first())
        && edge(bytes.last())
        && bytes
            .iter()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || b".-".contains(byte))
        && !bucket.contains("..")
        && bucket.parse::<Ipv4Addr>().is_err()
}

pub(crate) fn is_word(text: &str, max: usize) -> bool {
    (1..=max).contains(&text.len())
        && text
            .bytes()
            .all(|byte| byte.is_ascii_graphic() && !b"/,".contains(&byte))
}

fn folder_of(prefix: &str) -> Result<String, Error> {
    let inner = prefix.trim_matches('/');
    if inner.is_empty() {
        return Ok(String::new());
    }
    let plain = inner.len() <= PREFIX_MAX
        && !inner.chars().any(char::is_control)
        && inner
            .split('/')
            .all(|segment| !["", ".", ".."].contains(&segment));
    ensure(plain, "prefix").map(|()| format!("{inner}/"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bucket_stands_in_the_host_or_in_the_path_and_a_prefix_ends_with_one_slash() {
        for (endpoint, prefix, path_style, base, root, folder) in [
            (
                "https://s3.example.net",
                "",
                false,
                "https://copies.s3.example.net",
                "",
                "",
            ),
            (
                "https://S3.example.net:8443/",
                "/a b/c/",
                false,
                "https://copies.s3.example.net:8443",
                "",
                "a b/c/",
            ),
            (
                "https://192.0.2.1:443",
                "a",
                true,
                "https://192.0.2.1",
                "/copies",
                "a/",
            ),
        ] {
            let site = site(endpoint, "copies", prefix, path_style, &Limits::default()).unwrap();
            assert_eq!(site.base, base);
            assert_eq!(site.base, format!("https://{}", site.host));
            assert_eq!((site.root.as_str(), site.prefix.as_str()), (root, folder));
        }
    }
}
