use std::sync::Arc;

use reqwest::Url;

use super::super::api::{Place, Places};
use super::http;
use super::settings::Kind;

const TENANT_CAP: usize = 128;

pub struct PublicPlaces;

impl Places for PublicPlaces {
    fn issuer(&self, kind: &str, tenant: Option<&str>) -> Option<String> {
        match Kind::named(kind)? {
            Kind::Google => Some("https://accounts.google.com".to_owned()),
            Kind::Microsoft => tenant
                .filter(|tenant| names_a_directory(tenant))
                .map(|tenant| format!("https://login.microsoftonline.com/{tenant}/v2.0")),
            Kind::Apple => Some("https://appleid.apple.com".to_owned()),
            Kind::Facebook | Kind::Github | Kind::Gitlab | Kind::Oidc => None,
        }
    }

    fn place(&self, kind: &str) -> Option<Place> {
        match Kind::named(kind)? {
            Kind::Github => Some(Place {
                issuer: "https://github.com".to_owned(),
                authorize: "https://github.com/login/oauth/authorize".to_owned(),
                token: "https://github.com/login/oauth/access_token".to_owned(),
                user: Some("https://api.github.com/user".to_owned()),
                jwks: None,
            }),
            Kind::Facebook => Some(Place {
                issuer: "https://www.facebook.com".to_owned(),
                authorize: "https://www.facebook.com/v27.0/dialog/oauth".to_owned(),
                token: "https://graph.facebook.com/v27.0/oauth/access_token".to_owned(),
                user: None,
                jwks: Some("https://www.facebook.com/.well-known/oauth/openid/jwks/".to_owned()),
            }),
            Kind::Google | Kind::Microsoft | Kind::Apple | Kind::Gitlab | Kind::Oidc => None,
        }
    }
}

pub fn places_or_public(found: Option<Arc<dyn Places>>) -> Arc<dyn Places> {
    found.unwrap_or_else(|| Arc::new(PublicPlaces))
}

pub struct Fixed {
    pub issuer: String,
    pub authorize: Url,
    pub token: Url,
    pub user: Option<Url>,
    pub jwks: Option<Url>,
}

pub fn fixed(places: &dyn Places, kind: Kind) -> Option<Fixed> {
    let place = places.place(kind.as_str())?;
    Some(Fixed {
        authorize: http::allowed(&place.authorize)?,
        token: http::allowed(&place.token)?,
        user: place.user.as_deref().and_then(http::allowed),
        jwks: place.jwks.as_deref().and_then(http::allowed),
        issuer: place.issuer,
    })
}

fn names_a_directory(tenant: &str) -> bool {
    tenant.len() <= TENANT_CAP
        && tenant.starts_with(|first: char| first.is_ascii_alphanumeric())
        && tenant
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_service_has_either_an_issuer_or_fixed_addresses_that_can_be_called() {
        let places = places_or_public(None);
        for kind in Kind::ALL {
            let issuer = places.issuer(kind.as_str(), Some("example.org"));
            let place = fixed(&*places, kind);
            let (documented, placed) = match kind {
                Kind::Google | Kind::Microsoft | Kind::Apple => (true, false),
                Kind::Facebook | Kind::Github => (false, true),
                Kind::Gitlab | Kind::Oidc => (false, false),
            };
            assert_eq!(issuer.is_some(), documented, "{kind:?}");
            assert!(issuer.is_none_or(|issuer| http::allowed(&issuer).is_some()));
            assert_eq!(place.is_some(), placed, "{kind:?}");
        }
        let github = fixed(&*places, Kind::Github).expect("a place");
        assert!(github.user.is_some() && github.jwks.is_none());
        let facebook = fixed(&*places, Kind::Facebook).expect("a place");
        assert!(facebook.jwks.is_some() && facebook.user.is_none());
        assert!(places.issuer("password", None).is_none() && places.place("").is_none());
    }

    #[test]
    fn a_directory_name_cannot_leave_its_place_in_the_address() {
        let issuer = |tenant: Option<&str>| PublicPlaces.issuer("microsoft", tenant);
        assert_eq!(
            issuer(Some("contoso.example")).as_deref(),
            Some("https://login.microsoftonline.com/contoso.example/v2.0")
        );
        for refused in [
            None,
            Some(""),
            Some(".."),
            Some("a/b"),
            Some("a?b"),
            Some("a#b"),
            Some("%63ommon"),
            Some("a b"),
        ] {
            assert_eq!(issuer(refused), None, "{refused:?}");
        }
        assert_eq!(issuer(Some(&"a".repeat(129))), None);
    }
}
