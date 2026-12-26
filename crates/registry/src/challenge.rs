use reqwest::Url;
use reqwest::header::{HeaderMap, WWW_AUTHENTICATE};

use crate::fault::{Fault, Refused};
use crate::reference::Host;

const HEADER_CAP: usize = 8 << 10;
const FOREIGN: [(&str, &str); 9] = [
    ("docker.io", "auth.docker.io"),
    ("docker.elastic.co", "docker-auth.elastic.co"),
    ("lscr.io", "ghcr.io"),
    ("registry.digitalocean.com", "api.digitalocean.com"),
    ("registry.gitlab.com", "gitlab.com"),
    ("registry.suse.com", "scc.suse.com"),
    ("rg.fr-par.scw.cloud", "api.scaleway.com"),
    ("rg.nl-ams.scw.cloud", "api.scaleway.com"),
    ("rg.pl-waw.scw.cloud", "api.scaleway.com"),
];

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Way {
    Basic,
    Token { realm: Url, service: Option<String> },
}

pub(crate) fn way(
    host: &Host,
    login_host: Option<&Host>,
    headers: &HeaderMap,
) -> Result<Way, Fault> {
    let mut fallback = Err(Fault::NotRegistry);
    for challenge in offered(headers) {
        if challenge.scheme.eq_ignore_ascii_case("basic") {
            fallback = Ok(Way::Basic);
        } else if challenge.scheme.eq_ignore_ascii_case("bearer") {
            let Some(realm) = challenge.param("realm") else {
                continue;
            };
            match entrusted(host, login_host, realm) {
                Ok(realm) => {
                    return Ok(Way::Token {
                        realm,
                        service: challenge.param("service").map(str::to_owned),
                    });
                }
                Err(refused) if fallback.is_err() => {
                    fallback = Err(Fault::LoginRefused(refused));
                }
                Err(_) => {}
            }
        }
    }
    fallback
}

pub(crate) fn is_for_tokens(headers: &HeaderMap) -> bool {
    let mut tokens = false;
    for challenge in offered(headers) {
        if challenge.scheme.eq_ignore_ascii_case("basic") {
            return false;
        }
        tokens |= challenge.scheme.eq_ignore_ascii_case("bearer");
    }
    tokens
}

fn offered(headers: &HeaderMap) -> impl Iterator<Item = Challenge> {
    headers
        .get_all(WWW_AUTHENTICATE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .filter(|value| value.len() <= HEADER_CAP)
        .flat_map(challenges)
}

fn entrusted(host: &Host, login_host: Option<&Host>, realm: &str) -> Result<Url, Refused> {
    let mut url = Url::parse(realm).map_err(|_| Refused::Realm)?;
    if url.scheme() != "https" || !url.username().is_empty() || url.password().is_some() {
        return Err(Refused::Realm);
    }
    url.set_fragment(None);
    let name = url.host_str().ok_or(Refused::Realm)?;
    let known =
        host.own_port().is_none() && url.port().is_none() && FOREIGN.contains(&(host.name(), name));
    if name == host.door() || known {
        return Ok(url);
    }
    let place = match url.port() {
        Some(port) => Host::parse(&format!("{name}:{port}")),
        None => Host::parse(name),
    }
    .map_err(|_| Refused::Realm)?;
    if login_host == Some(&place) {
        Ok(url)
    } else {
        Err(Refused::Elsewhere(place))
    }
}

#[derive(Debug, PartialEq, Eq)]
struct Challenge {
    scheme: String,
    params: Vec<(String, String)>,
}

impl Challenge {
    fn param(&self, name: &str) -> Option<&str> {
        self.params
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }
}

fn challenges(header: &str) -> Vec<Challenge> {
    let mut found: Vec<Challenge> = Vec::new();
    let mut rest = header;
    loop {
        rest = rest.trim_start_matches([' ', '\t', ',']);
        let (word, after) = token(rest);
        if word.is_empty() {
            return found;
        }
        let value = after.trim_start_matches([' ', '\t']).strip_prefix('=');
        match (value, found.last_mut()) {
            (Some(value), Some(challenge)) => {
                let Some((value, after)) = worth(value.trim_start_matches([' ', '\t'])) else {
                    return found;
                };
                challenge.params.push((word.to_owned(), value));
                rest = after;
            }
            (Some(_), None) => return found,
            (None, _) => {
                found.push(Challenge {
                    scheme: word.to_owned(),
                    params: Vec::new(),
                });
                rest = after;
            }
        }
    }
}

fn token(text: &str) -> (&str, &str) {
    let end = text
        .find(|sign: char| !sign.is_ascii_graphic() || "\"(),/:;<=>?@[\\]{}".contains(sign))
        .unwrap_or(text.len());
    text.split_at(end)
}

fn worth(text: &str) -> Option<(String, &str)> {
    let Some(quoted) = text.strip_prefix('"') else {
        let (word, rest) = token(text);
        return (!word.is_empty()).then(|| (word.to_owned(), rest));
    };
    let mut value = String::new();
    let mut signs = quoted.char_indices();
    while let Some((place, sign)) = signs.next() {
        match sign {
            '"' => return Some((value, &quoted[place + 1..])),
            '\\' => value.push(signs.next()?.1),
            _ => value.push(sign),
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use reqwest::header::HeaderValue;

    use super::*;

    fn chosen(host: &str, offered: &[&'static str]) -> Result<Way, Fault> {
        let mut headers = HeaderMap::new();
        for value in offered {
            headers.append(WWW_AUTHENTICATE, HeaderValue::from_static(value));
        }
        way(&Host::parse(host).unwrap(), None, &headers)
    }

    fn token(realm: &str, service: Option<&str>) -> Result<Way, Fault> {
        Ok(Way::Token {
            realm: Url::parse(realm).unwrap(),
            service: service.map(str::to_owned),
        })
    }

    #[test]
    fn a_challenge_names_the_way_to_sign_in() {
        let host = "registry.example.com";
        let realm = "https://registry.example.com/token";
        for (offered, expected) in [
            (vec!["Basic realm=\"any\""], Ok(Way::Basic)),
            (vec!["basic"], Ok(Way::Basic)),
            (
                vec!["Bearer realm=\"https://registry.example.com/token\",service=\"a, b\""],
                token(realm, Some("a, b")),
            ),
            (
                vec!["bearer service=gcr.io , realm = \"https://registry.example.com/token\""],
                token(realm, Some("gcr.io")),
            ),
            (
                vec!["Basic realm=\"any\", Bearer realm=\"https://registry.example.com/token\""],
                token(realm, None),
            ),
            (
                vec![
                    "Bearer realm=\"https://auth.example.net/token\"",
                    "Basic realm=\"any\"",
                ],
                Ok(Way::Basic),
            ),
            (
                vec!["Bearer realm=\"https://regis"],
                Err(Fault::NotRegistry),
            ),
            (vec!["Negotiate abc=="], Err(Fault::NotRegistry)),
            (vec!["=\"\\"], Err(Fault::NotRegistry)),
            (vec![], Err(Fault::NotRegistry)),
        ] {
            assert_eq!(chosen(host, &offered), expected, "{offered:?}");
        }
    }

    #[test]
    fn a_login_follows_the_registry_only_to_its_own_or_a_known_address() {
        for (host, realm, kept) in [
            ("docker.io", "https://auth.docker.io/token", true),
            ("index.docker.io", "https://auth.docker.io/token", true),
            ("docker.io", "https://registry-1.docker.io/token", true),
            ("registry.gitlab.com", "https://gitlab.com/jwt/auth", true),
            ("ghcr.io", "https://ghcr.io/token", true),
            ("10.0.0.7:5000", "https://10.0.0.7:5001/auth", true),
            ("docker.io", "http://auth.docker.io/token", false),
            ("docker.io", "https://auth.docker.io:8443/token", false),
            ("docker.io", "https://auth.docker.io.evil.net/token", false),
            ("docker.io", "https://auth.docker.io@evil.net/token", false),
            ("docker.io", "https://ci@auth.docker.io/token", false),
            ("docker.io:5000", "https://auth.docker.io/token", false),
            ("ghcr.io", "https://auth.docker.io/token", false),
            ("a.co.uk", "https://b.co.uk/token", false),
            ("a.example.com", "https://auth.a.example.com/token", false),
            ("a.example.com", "/token", false),
        ] {
            let host = Host::parse(host).unwrap();
            assert_eq!(
                entrusted(&host, None, realm).is_ok(),
                kept,
                "{host} {realm}"
            );
        }
    }

    #[test]
    fn a_login_follows_to_another_address_only_when_it_is_named_exactly() {
        let host = Host::parse("registry.example.com").unwrap();
        let elsewhere = |place: &str| Err(Refused::Elsewhere(Host::parse(place).unwrap()));
        for (named, realm, expected) in [
            ("gitlab.example.com", "https://gitlab.example.com/a", Ok(())),
            (
                "gitlab.example.com",
                "https://gitlab.example.com:443/a",
                Ok(()),
            ),
            (
                "gitlab.example.com",
                "https://gitlab.example.com:8443/a",
                elsewhere("gitlab.example.com:8443"),
            ),
            (
                "example.com",
                "https://gitlab.example.com/a",
                elsewhere("gitlab.example.com"),
            ),
            (
                "gitlab.example.com",
                "https://a.gitlab.example.com/a",
                elsewhere("a.gitlab.example.com"),
            ),
            (
                "gitlab.example.com",
                "http://gitlab.example.com/a",
                Err(Refused::Realm),
            ),
            ("gitlab.example.com", "https://[::1]/a", Err(Refused::Realm)),
        ] {
            let named = Host::parse(named).unwrap();
            let followed = entrusted(&host, Some(&named), realm).map(|_| ());
            assert_eq!(followed, expected, "{named} {realm}");
        }
    }
}
