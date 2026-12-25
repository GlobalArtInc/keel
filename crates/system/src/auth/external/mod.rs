mod apple;
mod create;
mod documents;
mod facebook;
mod flows;
mod gate;
mod github;
mod http;
pub mod identity;
#[cfg(test)]
#[path = "../../../tests/system/idp.rs"]
mod idp;
mod jwt;
mod letter;
pub mod method;
mod oidc;
pub mod passkey;
mod places;
mod provider;
mod settings;
pub mod signin;

use std::net::IpAddr;
use std::sync::Arc;

use reqwest::Url;

use documents::Documents;
use flows::Flows;
use gate::Gate;

pub const CALLBACK_PATH: &str = "/auth/callback/";
pub const PASSKEY: &str = "passkey";

#[derive(Default)]
pub struct External {
    flows: Flows,
    gate: Arc<Gate>,
    documents: Documents,
}

#[derive(Default)]
pub struct External {
    flows: Flows,
    gate: Arc<Gate>,
    documents: Documents,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Address {
    pub origin: String,
    pub base: String,
    pub host: String,
}

pub fn address(shell_url: &str) -> Option<Address> {
    let url = Url::parse(shell_url).ok()?;
    let plain = url.scheme() == "https"
        && url.username().is_empty()
        && url.password().is_none()
        && url.query().is_none()
        && url.fragment().is_none();
    let host = url.host_str().filter(|_| plain)?;
    Some(Address {
        origin: url.origin().ascii_serialization(),
        base: url.as_str().trim_end_matches('/').to_owned(),
        host: host.to_owned(),
    })
}

pub fn redirect(address: &Address, method: &str) -> String {
    format!("{}{CALLBACK_PATH}{method}", address.base)
}

pub fn passkey_host(address: &Address) -> Result<String, String> {
    let bare = address
        .host
        .trim_start_matches('[')
        .trim_end_matches(']')
        .parse::<IpAddr>();
    match bare {
        Ok(_) => Err(address.host.clone()),
        Err(_) => Ok(address.host.clone()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_shell_address_is_an_https_base_with_an_ascii_origin_and_a_bare_callback() {
        let plain = address("https://Panel.Example:443/").expect("an address");
        assert_eq!(plain.origin, "https://panel.example");
        assert_eq!(plain.base, "https://panel.example");
        assert_eq!(plain.host, "panel.example");
        let deep = address("https://пример.example:8443/keel//").expect("an address");
        assert_eq!(deep.origin, "https://xn--e1afmkfd.example:8443");
        assert_eq!(deep.base, "https://xn--e1afmkfd.example:8443/keel");
        assert_eq!(
            redirect(&deep, "google"),
            "https://xn--e1afmkfd.example:8443/keel/auth/callback/google"
        );
        for refused in [
            "",
            "panel.example",
            "http://panel.example",
            "http://localhost",
            "https://user@panel.example",
            "https://user:secret@panel.example",
            "https://panel.example/?a=b",
            "https://panel.example/#top",
        ] {
            assert_eq!(address(refused), None, "{refused}");
        }
    }

    #[test]
    fn a_passkey_belongs_to_a_name_and_never_to_an_ip_address() {
        let host = |url: &str| passkey_host(&address(url).expect("an address"));
        assert_eq!(
            host("https://panel.example:8443"),
            Ok("panel.example".to_owned())
        );
        assert_eq!(host("https://localhost"), Ok("localhost".to_owned()));
        assert_eq!(host("https://192.0.2.7"), Err("192.0.2.7".to_owned()));
        assert_eq!(
            host("https://[2001:db8::7]:8443"),
            Err("[2001:db8::7]".to_owned())
        );
    }
}
