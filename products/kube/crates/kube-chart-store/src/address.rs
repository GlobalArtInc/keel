use std::fmt;

use keel::prelude::*;
use keel_registry::Repository;
use url::Url;

pub(crate) const URL_MAX: usize = 2048;
pub(crate) const REGISTRY: &str = "oci://";
const INDEX: &str = "index.yaml";
const DIGEST: &str = "sha256:";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "lowercase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "ChartRepositoryKind",
    rename_all = "lowercase"
)]
pub(crate) enum RepositoryKind {
    Index,
    Oci,
}

impl RepositoryKind {
    pub(crate) const ALL: [Self; 2] = [Self::Index, Self::Oci];

    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Index => "index",
            Self::Oci => "oci",
        }
    }

    pub(crate) fn of(kept: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.as_str() == kept)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Address {
    Index(Url),
    Oci(Repository),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Unfit {
    Shape,
    Login,
}

impl Address {
    pub(crate) fn parse(text: &str) -> Result<Self, Unfit> {
        let text = text.trim();
        match text.split_at_checked(REGISTRY.len()) {
            Some((scheme, place)) if scheme.eq_ignore_ascii_case(REGISTRY) => Self::oci(place),
            _ => Self::index(text),
        }
    }

    fn oci(place: &str) -> Result<Self, Unfit> {
        let has_login = place
            .split_once('@')
            .is_some_and(|(_, after)| !after.starts_with(DIGEST));
        if has_login {
            return Err(Unfit::Login);
        }
        let (host, path) = place
            .trim_end_matches('/')
            .split_once('/')
            .ok_or(Unfit::Shape)?;
        Repository::parse(&format!("{}/{path}", host.to_ascii_lowercase()))
            .map(Self::Oci)
            .map_err(|_| Unfit::Shape)
    }

    fn index(text: &str) -> Result<Self, Unfit> {
        let odd = if text.contains('@') {
            Unfit::Login
        } else {
            Unfit::Shape
        };
        let Some(mut url) = Url::parse(text).ok().filter(|url| !url.cannot_be_a_base()) else {
            return Err(odd);
        };
        if !url.username().is_empty() || url.password().is_some() {
            return Err(Unfit::Login);
        }
        let is_scheme = matches!(url.host_str(), Some("http" | "https"));
        if is_scheme || url.path().starts_with("//") {
            return Err(odd);
        }
        let is_plain = url.scheme() == "https"
            && url.has_host()
            && url.query().is_none()
            && url.fragment().is_none();
        if !is_plain {
            return Err(Unfit::Shape);
        }
        let path = url.path().trim_end_matches('/').to_owned();
        url.set_path(&path);
        if url.as_str().len() > URL_MAX {
            return Err(Unfit::Shape);
        }
        Ok(Self::Index(url))
    }

    pub(crate) fn kind(&self) -> RepositoryKind {
        match self {
            Self::Index(_) => RepositoryKind::Index,
            Self::Oci(_) => RepositoryKind::Oci,
        }
    }

    pub(crate) fn door(&self) -> String {
        match self {
            Self::Index(_) => format!("{self}/{INDEX}"),
            Self::Oci(repository) => repository.door(),
        }
    }

    pub(crate) fn has_host_of(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Index(one), Self::Index(other)) => one.origin() == other.origin(),
            (Self::Oci(one), Self::Oci(other)) => one.host() == other.host(),
            _ => false,
        }
    }
}

impl fmt::Display for Address {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Index(url) => f.write_str(url.as_str().trim_end_matches('/')),
            Self::Oci(repository) => write!(f, "{REGISTRY}{repository}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_is_plain_https_and_one_place_has_one_form() {
        for text in [
            "http://charts.example.com",
            "https://charts.example.com/?token=key",
            "https://charts.example.com/#stable",
            "charts.example.com",
            "https://",
            "https://https://charts.example.com",
            "https://https:/charts.example.com",
            "https://HTTP/charts.example.com",
            "https://charts.example.com//stable",
        ] {
            assert_eq!(Address::parse(text), Err(Unfit::Shape), "{text}");
        }
        for text in [
            "https://ci@charts.example.com",
            "https://ci:key@charts.example.com",
            "http://ci:key@charts.example.com",
            "https:/ci:key@charts.example.com",
            "https://ci:k/y@charts.example.com",
            "https://https://ci:key@charts.example.com",
            "https://https:/ci:key@charts.example.com",
            "ci:key@charts.example.com",
        ] {
            assert_eq!(Address::parse(text), Err(Unfit::Login), "{text}");
        }
        let address = Address::parse(" https://Charts.Example.com:443/stable// ").expect("fits");
        assert_eq!(address.to_string(), "https://charts.example.com/stable");
        assert_eq!(address.kind(), RepositoryKind::Index);
        assert_eq!(
            address.door(),
            "https://charts.example.com/stable/index.yaml"
        );
        let bare = Address::parse("https://charts.example.com/").expect("fits");
        assert_eq!(bare.to_string(), "https://charts.example.com");
        assert_eq!(bare.door(), "https://charts.example.com/index.yaml");
        assert!(bare.has_host_of(&address));
        let long = format!("https://charts.example.com/{}", "a".repeat(URL_MAX));
        assert_eq!(Address::parse(&long), Err(Unfit::Shape));
    }
    #[test]
    fn a_chart_in_a_registry_is_a_host_and_a_path_without_a_tag() {
        for text in [
            "oci://registry.example.com",
            "oci://registry.example.com/",
            "oci://registry.example.com/charts/shop:1.0.0",
            "oci://registry.example.com/charts/shop@sha256:00",
            "oci://registry.example.com/charts/../shop",
            "oci://registry.example.com/charts/shop?token=key",
            "oci:///charts/shop",
            "oci:/registry.example.com/charts/shop",
        ] {
            assert_eq!(Address::parse(text), Err(Unfit::Shape), "{text}");
        }
        for text in [
            "oci://ci@registry.example.com/shop",
            "oci://ci:key@registry.example.com/shop",
            "oci://ci:k/y@registry.example.com/shop",
        ] {
            assert_eq!(Address::parse(text), Err(Unfit::Login), "{text}");
        }
        let address =
            Address::parse(" OCI://Registry.Example.com:443/charts/shop// ").expect("fits");
        assert_eq!(
            address.to_string(),
            "oci://registry.example.com/charts/shop"
        );
        assert_eq!(address.kind(), RepositoryKind::Oci);
        assert_eq!(address.door(), "https://registry.example.com:443/v2/");
        let site = Address::parse("https://registry.example.com/charts/shop").expect("fits");
        for (text, is_same) in [
            ("oci://registry.example.com/other", true),
            ("oci://registry.example.com:5000/charts/shop", false),
            ("oci://other.example.com/charts/shop", false),
        ] {
            let other = Address::parse(text).expect("fits");
            assert_eq!(other.has_host_of(&address), is_same, "{text}");
            assert!(!other.has_host_of(&site));
        }
    }
}
