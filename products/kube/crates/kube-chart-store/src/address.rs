use url::{Origin, Url};

pub(crate) const URL_MAX: usize = 2048;
const INDEX: &str = "index.yaml";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Address(Url);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Unfit {
    Shape,
    Login,
}

impl Address {
    pub(crate) fn parse(text: &str) -> Result<Self, Unfit> {
        let Some(mut url) = Url::parse(text.trim())
            .ok()
            .filter(|url| !url.cannot_be_a_base())
        else {
            return Err(if text.contains('@') {
                Unfit::Login
            } else {
                Unfit::Shape
            });
        };
        if !url.username().is_empty() || url.password().is_some() {
            return Err(Unfit::Login);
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
        let address = Self(url);
        if address.as_str().len() > URL_MAX {
            return Err(Unfit::Shape);
        }
        Ok(address)
    }

    pub(crate) fn as_str(&self) -> &str {
        self.0.as_str().trim_end_matches('/')
    }

    pub(crate) fn index(&self) -> String {
        format!("{}/{INDEX}", self.as_str())
    }

    pub(crate) fn origin(&self) -> Origin {
        self.0.origin()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_is_plain_https_and_one_place_has_one_form() {
        for text in [
            "http://charts.example.com",
            "oci://charts.example.com/shop",
            "https://charts.example.com/?token=key",
            "https://charts.example.com/#stable",
            "charts.example.com",
            "https://",
        ] {
            assert_eq!(Address::parse(text), Err(Unfit::Shape), "{text}");
        }
        for text in [
            "https://ci@charts.example.com",
            "https://ci:key@charts.example.com",
            "http://ci:key@charts.example.com",
            "https:/ci:key@charts.example.com",
            "https://ci:k/y@charts.example.com",
            "ci:key@charts.example.com",
        ] {
            assert_eq!(Address::parse(text), Err(Unfit::Login), "{text}");
        }
        let address = Address::parse(" https://Charts.Example.com:443/stable// ").expect("fits");
        assert_eq!(address.as_str(), "https://charts.example.com/stable");
        assert_eq!(
            address.index(),
            "https://charts.example.com/stable/index.yaml"
        );
        let bare = Address::parse("https://charts.example.com/").expect("fits");
        assert_eq!(bare.as_str(), "https://charts.example.com");
        assert_eq!(bare.index(), "https://charts.example.com/index.yaml");
        assert_eq!(bare.origin(), address.origin());
        let long = format!("https://charts.example.com/{}", "a".repeat(URL_MAX));
        assert_eq!(Address::parse(&long), Err(Unfit::Shape));
    }
}
