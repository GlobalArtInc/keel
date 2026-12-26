use std::fmt;

use reqwest::Url;

use crate::fault::Invalid;

const HOST_CAP: usize = 255;
const REFERENCE_CAP: usize = 255;
const TAG_CAP: usize = 128;
const HTTPS: u16 = 443;
const HUB: &str = "docker.io";
const HUB_DOOR: &str = "registry-1.docker.io";
const HUB_NAMES: [&str; 3] = [HUB, "index.docker.io", HUB_DOOR];
const HUB_OWN: &str = "library";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Host {
    text: String,
    name: String,
    port: Option<u16>,
}

impl Host {
    pub fn parse(text: &str) -> Result<Self, Invalid> {
        let plain = |byte: u8| byte.is_ascii_lowercase() || byte.is_ascii_digit();
        let (name, port) = match text.split_once(':') {
            Some((name, port)) => (name, Some(port)),
            None => (text, None),
        };
        let port = match port {
            Some(port) if !port.is_empty() && port.bytes().all(|byte| byte.is_ascii_digit()) => {
                let port = port.parse::<u16>().map_err(|_| Invalid::Host)?;
                if port == 0 {
                    return Err(Invalid::Host);
                }
                Some(port).filter(|port| *port != HTTPS)
            }
            Some(_) => return Err(Invalid::Host),
            None => None,
        };
        if text.len() > HOST_CAP
            || !name
                .bytes()
                .all(|byte| plain(byte) || b"-.".contains(&byte))
            || !name.bytes().next().is_some_and(plain)
            || !name.bytes().last().is_some_and(plain)
        {
            return Err(Invalid::Host);
        }
        let url = Url::parse(&format!("https://{name}/")).map_err(|_| Invalid::Host)?;
        if url.host_str() != Some(name) {
            return Err(Invalid::Host);
        }
        if port.is_none() && HUB_NAMES.contains(&name) {
            return Ok(Self {
                text: HUB.to_owned(),
                name: HUB.to_owned(),
                port,
            });
        }
        Ok(Self {
            text: match port {
                Some(port) => format!("{name}:{port}"),
                None => name.to_owned(),
            },
            name: name.to_owned(),
            port,
        })
    }

    pub fn as_str(&self) -> &str {
        &self.text
    }

    pub(crate) fn door(&self) -> &str {
        if self.is_hub() { HUB_DOOR } else { &self.name }
    }

    pub(crate) fn name(&self) -> &str {
        &self.name
    }

    pub(crate) fn own_port(&self) -> Option<u16> {
        self.port
    }

    pub(crate) fn port(&self) -> u16 {
        self.port.unwrap_or(HTTPS)
    }

    pub(crate) fn url(&self, path: &str) -> Result<Url, Invalid> {
        Url::parse(&format!(
            "https://{}:{}/v2/{path}",
            self.door(),
            self.port()
        ))
        .map_err(|_| Invalid::Host)
    }

    fn is_hub(&self) -> bool {
        self.text == HUB
    }
}

impl fmt::Display for Host {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.text)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Repository {
    host: Host,
    path: String,
}

impl Repository {
    pub fn parse(text: &str) -> Result<Self, Invalid> {
        if text.len() > REFERENCE_CAP {
            return Err(Invalid::Reference);
        }
        let (host, path) = text.split_once('/').ok_or(Invalid::Reference)?;
        Self::of(host, path)
    }

    fn of(host: &str, path: &str) -> Result<Self, Invalid> {
        let host = Host::parse(host)?;
        if !path.split('/').all(is_part) {
            return Err(Invalid::Reference);
        }
        let path = if host.is_hub() && !path.contains('/') {
            format!("{HUB_OWN}/{path}")
        } else {
            path.to_owned()
        };
        Ok(Self { host, path })
    }

    pub fn host(&self) -> &Host {
        &self.host
    }

    pub fn door(&self) -> String {
        format!("https://{}:{}/v2/", self.host.door(), self.host.port())
    }

    pub(crate) fn url(&self, place: &str) -> Result<Url, Invalid> {
        self.host.url(&format!("{}/{place}", self.path))
    }

    pub(crate) fn scope(&self) -> String {
        format!("repository:{}:pull", self.path)
    }
}

impl fmt::Display for Repository {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.host, self.path)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reference {
    repository: Repository,
    tag: String,
}

impl Reference {
    pub fn parse(text: &str) -> Result<Self, Invalid> {
        if text.len() > REFERENCE_CAP {
            return Err(Invalid::Reference);
        }
        let (host, path) = text.split_once('/').ok_or(Invalid::Reference)?;
        let (path, tag) = path.split_once(':').ok_or(Invalid::Reference)?;
        let repository = Repository::of(host, path)?;
        if !is_tag(tag) {
            return Err(Invalid::Reference);
        }
        Ok(Self {
            repository,
            tag: tag.to_owned(),
        })
    }

    pub fn host(&self) -> &Host {
        self.repository.host()
    }

    pub(crate) fn url(&self) -> Result<Url, Invalid> {
        self.repository.url(&format!("manifests/{}", self.tag))
    }

    pub(crate) fn scope(&self) -> String {
        self.repository.scope()
    }
}

fn is_part(part: &str) -> bool {
    let plain = |byte: u8| byte.is_ascii_lowercase() || byte.is_ascii_digit();
    part.bytes()
        .all(|byte| plain(byte) || b"._-".contains(&byte))
        && part.bytes().next().is_some_and(plain)
        && part.bytes().last().is_some_and(plain)
}

pub(crate) fn is_tag(tag: &str) -> bool {
    tag.len() <= TAG_CAP
        && tag.starts_with(|first: char| first.is_ascii_alphanumeric() || first == '_')
        && tag
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
}
