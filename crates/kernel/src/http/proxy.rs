use std::net::{IpAddr, SocketAddr};
use std::num::NonZeroU16;

use axum::extract::ConnectInfo;
use axum::http::header::{HOST, ORIGIN};
use axum::http::uri::Authority;
use axum::http::{Extensions, HeaderMap, HeaderName, Uri};
use ipnet::IpNet;
use keel_sdk::system::{Arrival, Forwarded};

pub(super) const X_FORWARDED_FOR: HeaderName = HeaderName::from_static("x-forwarded-for");
pub(super) const X_FORWARDED_HOST: HeaderName = HeaderName::from_static("x-forwarded-host");
const HTTP: &str = "http";
const HTTP_PORT: u16 = 80;
const HTTPS_PORT: u16 = 443;

pub(super) fn arrival(
    headers: &HeaderMap,
    extensions: &Extensions,
    trusted: &[IpNet],
    authority: Option<&str>,
) -> Option<Arrival> {
    let ConnectInfo(peer) = extensions.get::<ConnectInfo<SocketAddr>>().copied()?;
    let forwarded = if is_trusted(Some(peer.ip()), trusted) {
        last_forwarded(headers).and_then(|address| {
            let port = site_port(headers, authority?)?;
            Some(Forwarded { address, port })
        })
    } else {
        None
    };
    Some(Arrival { peer, forwarded })
}

fn last_forwarded(headers: &HeaderMap) -> Option<IpAddr> {
    let last = headers.get_all(X_FORWARDED_FOR).iter().next_back()?;
    let entry = last.to_str().ok()?.rsplit(',').next()?.trim();
    entry.parse().ok()
}

fn site_port(headers: &HeaderMap, authority: &str) -> Option<NonZeroU16> {
    let site = authority.parse::<Authority>().ok()?;
    let origin = headers.get(ORIGIN).and_then(|value| value.to_str().ok());
    let origin = origin.and_then(|origin| origin.parse::<Uri>().ok());
    let named = origin.as_ref().and_then(|origin| {
        let own = origin.authority()?;
        let default = match origin.scheme_str() {
            Some(HTTP) => HTTP_PORT,
            _ => HTTPS_PORT,
        };
        let is_site = own.host().eq_ignore_ascii_case(site.host());
        is_site.then(|| own.port_u16().unwrap_or(default))
    });
    NonZeroU16::new(named.or(site.port_u16()).unwrap_or(HTTPS_PORT))
}

pub(super) fn peer(extensions: &Extensions) -> Option<IpAddr> {
    extensions
        .get::<ConnectInfo<SocketAddr>>()
        .map(|ConnectInfo(addr)| addr.ip())
}

pub(super) fn address_behind(
    headers: &HeaderMap,
    extensions: &Extensions,
    trusted: &[IpNet],
) -> Option<IpAddr> {
    let peer = peer(extensions);
    match is_trusted(peer, trusted) {
        true => forwarded_for(headers, trusted).or(peer),
        false => peer,
    }
}

pub(super) fn is_trusted(peer: Option<IpAddr>, trusted: &[IpNet]) -> bool {
    peer.is_some_and(|ip| {
        let plain = ip.to_canonical();
        let within = |net: &IpNet| net.contains(&ip) || net.contains(&plain);
        trusted.iter().any(within)
    })
}

pub(super) fn forwarded_for(headers: &HeaderMap, trusted: &[IpNet]) -> Option<IpAddr> {
    let mut entries = Vec::new();
    for value in headers.get_all(X_FORWARDED_FOR) {
        let Ok(text) = value.to_str() else {
            tracing::debug!("X-Forwarded-For is not a text header; the peer address stands");
            return None;
        };
        entries.extend(text.split(',').map(str::trim));
    }
    if entries.is_empty() {
        return None;
    }
    for entry in entries.iter().rev() {
        let Ok(ip) = entry.parse::<IpAddr>() else {
            tracing::debug!(
                entry,
                "X-Forwarded-For holds an entry that is not an IP address; the peer address stands"
            );
            return None;
        };
        if !is_trusted(Some(ip), trusted) {
            return Some(ip);
        }
    }
    tracing::debug!("every X-Forwarded-For entry is a trusted proxy; the peer address stands");
    None
}

pub(super) fn forwarded_host(headers: &HeaderMap) -> Option<&str> {
    let mut values = headers.get_all(X_FORWARDED_HOST).iter();
    let value = values.next()?;
    if values.next().is_some() {
        tracing::debug!("X-Forwarded-Host is repeated; the Host header stands");
        return None;
    }
    let text = value.to_str().ok()?.trim();
    if is_authority(text) {
        Some(text)
    } else {
        tracing::debug!(
            host = text,
            "X-Forwarded-Host is not a single authority; the Host header stands"
        );
        None
    }
}

pub(super) fn is_authority(text: &str) -> bool {
    !text.is_empty()
        && !text.contains([',', '/', '@', '?', '#'])
        && !text.contains(char::is_whitespace)
        && !text.contains("://")
        && text.parse::<Authority>().is_ok()
}

pub(super) fn authority<'a>(
    headers: &'a HeaderMap,
    uri: &'a Uri,
    trusted_peer: bool,
) -> Option<&'a str> {
    if trusted_peer && let Some(host) = forwarded_host(headers) {
        return Some(host);
    }
    headers
        .get(HOST)
        .and_then(|value| value.to_str().ok())
        .or_else(|| uri.authority().map(Authority::as_str))
}

#[cfg(test)]
mod tests {
    use axum::http::HeaderValue;

    use super::*;

    fn headers(pairs: &[(&'static str, &'static str)]) -> HeaderMap {
        let mut headers = HeaderMap::new();
        for (name, value) in pairs {
            headers.append(*name, HeaderValue::from_static(value));
        }
        headers
    }

    fn nets(list: &[&str]) -> Vec<IpNet> {
        list.iter().map(|net| net.parse().expect("a net")).collect()
    }

    #[test]
    fn the_rightmost_untrusted_forwarded_entry_wins_and_a_bad_entry_yields_nothing() {
        let trusted = nets(&["10.0.0.0/8", "192.168.1.1/32"]);
        let chain = headers(&[("x-forwarded-for", "203.0.113.9, 198.51.100.2, 10.1.2.3")]);
        assert_eq!(
            forwarded_for(&chain, &trusted),
            Some("198.51.100.2".parse().expect("an address"))
        );
        let repeated = headers(&[
            ("x-forwarded-for", "203.0.113.9"),
            ("x-forwarded-for", "10.9.9.9, 192.168.1.1"),
        ]);
        assert_eq!(
            forwarded_for(&repeated, &trusted),
            Some("203.0.113.9".parse().expect("an address"))
        );
        let only_proxies = headers(&[("x-forwarded-for", "10.1.1.1, 192.168.1.1")]);
        assert_eq!(forwarded_for(&only_proxies, &trusted), None);
        let malformed = headers(&[("x-forwarded-for", "203.0.113.9, unknown")]);
        assert_eq!(forwarded_for(&malformed, &trusted), None);
        let with_port = headers(&[("x-forwarded-for", "203.0.113.9:1234")]);
        assert_eq!(forwarded_for(&with_port, &trusted), None);
        assert_eq!(forwarded_for(&headers(&[]), &trusted), None);
        let v6 = headers(&[("x-forwarded-for", "2001:db8::7, 10.0.0.1")]);
        assert_eq!(
            forwarded_for(&v6, &trusted),
            Some("2001:db8::7".parse().expect("an address"))
        );
    }

    #[test]
    fn an_arrival_is_the_connection_itself_and_only_a_trusted_proxy_names_who_stands_behind_it() {
        let peer: SocketAddr = "127.0.0.1:40001".parse().expect("an address");
        let mut extensions = Extensions::new();
        let chain = headers(&[
            ("x-forwarded-for", "198.51.100.7"),
            ("x-forwarded-for", "203.0.113.9, 127.0.0.9"),
        ]);
        let trusted = nets(&["127.0.0.0/8"]);
        let host = Some("panel.example");
        assert_eq!(arrival(&chain, &extensions, &trusted, host), None);
        extensions.insert(ConnectInfo(peer));
        let behind = |headers: &HeaderMap, trusted: &[IpNet], authority| {
            let arrival = arrival(headers, &extensions, trusted, authority).expect("an arrival");
            assert_eq!(arrival.peer, peer);
            arrival
                .forwarded
                .map(|one| format!("{} {}", one.address, one.port))
        };
        assert_eq!(behind(&chain, &[], host), None, "nobody trusts this peer");
        let last = behind(&chain, &trusted, host);
        assert_eq!(last.as_deref(), Some("127.0.0.9 443"));
        let ported = behind(&chain, &trusted, Some("[2001:db8::1]:8443"));
        assert_eq!(ported.as_deref(), Some("127.0.0.9 8443"));
        let from_page = |origin: &'static str| {
            let mut page = chain.clone();
            page.insert(ORIGIN, HeaderValue::from_static(origin));
            behind(&page, &trusted, host)
        };
        for (origin, port) in [
            ("https://Panel.example:9443", 9443),
            ("http://panel.example", 80),
            ("https://elsewhere.example:9443", 443),
            ("null", 443),
        ] {
            let named = format!("127.0.0.9 {port}");
            assert_eq!(from_page(origin), Some(named), "{origin}");
        }
        for authority in [None, Some("panel.example:0"), Some("not an authority")] {
            assert_eq!(behind(&chain, &trusted, authority), None, "{authority:?}");
        }
        for bad in ["", "203.0.113.9, unknown", "203.0.113.9:1234"] {
            let bad = headers(&[("x-forwarded-for", bad)]);
            assert_eq!(behind(&bad, &trusted, host), None, "{bad:?}");
        }
        assert_eq!(behind(&headers(&[]), &trusted, host), None);
    }

    #[test]
    fn a_proxy_listed_by_its_ipv4_address_is_trusted_when_the_address_comes_mapped_into_ipv6() {
        let ip = |text: &str| text.parse::<IpAddr>().expect("an address");
        let trusted = nets(&["10.0.0.0/8"]);
        assert!(is_trusted(Some(ip("::ffff:10.1.2.3")), &trusted));
        assert!(!is_trusted(Some(ip("::ffff:203.0.113.9")), &trusted));
        assert!(!is_trusted(Some(ip("::10.1.2.3")), &trusted));
        let chain = headers(&[("x-forwarded-for", "203.0.113.9, ::ffff:10.1.2.3")]);
        assert_eq!(forwarded_for(&chain, &trusted), Some(ip("203.0.113.9")));
        let mapped = nets(&["::ffff:10.0.0.0/104"]);
        assert!(is_trusted(Some(ip("::ffff:10.1.2.3")), &mapped));
    }

    #[test]
    fn a_forwarded_host_is_taken_only_as_a_single_authority() {
        for good in [
            "panel.example",
            "panel.example:8443",
            "[::1]:1500",
            "127.0.0.1",
        ] {
            let map = headers(&[("x-forwarded-host", good)]);
            assert_eq!(forwarded_host(&map), Some(good), "{good}");
        }
        for bad in [
            "",
            "https://panel.example",
            "panel.example/path",
            "a.example, b.example",
            "user@panel.example",
            "panel example",
            "panel.example?x=1",
        ] {
            let map = headers(&[("x-forwarded-host", bad)]);
            assert_eq!(forwarded_host(&map), None, "{bad:?}");
        }
        let repeated = headers(&[
            ("x-forwarded-host", "a.example"),
            ("x-forwarded-host", "b.example"),
        ]);
        assert_eq!(forwarded_host(&repeated), None);
    }

    #[test]
    fn the_authority_prefers_the_forwarded_host_behind_a_trusted_peer_alone() {
        let uri = Uri::from_static("/api/v1/boot");
        let both = headers(&[
            ("host", "upstream.internal:1500"),
            ("x-forwarded-host", "panel.example"),
        ]);
        assert_eq!(authority(&both, &uri, true), Some("panel.example"));
        assert_eq!(
            authority(&both, &uri, false),
            Some("upstream.internal:1500")
        );
        let bad = headers(&[
            ("host", "upstream.internal"),
            ("x-forwarded-host", "https://panel.example"),
        ]);
        assert_eq!(authority(&bad, &uri, true), Some("upstream.internal"));
        let absolute = Uri::from_static("http://keel.test:9/api/v1/boot");
        assert_eq!(
            authority(&headers(&[]), &absolute, true),
            Some("keel.test:9")
        );
        assert_eq!(authority(&headers(&[]), &uri, true), None);
        let trusted = nets(&["127.0.0.0/8"]);
        assert!(is_trusted(Some(IpAddr::from([127, 0, 0, 1])), &trusted));
        assert!(!is_trusted(Some(IpAddr::from([10, 0, 0, 1])), &trusted));
        assert!(!is_trusted(None, &trusted));
    }

    #[test]
    fn the_host_header_stands_before_the_authority_of_the_request() {
        let uri = Uri::from_static("https://upstream.example:1500/api/v1/pipe");
        let forwarded = headers(&[
            ("host", "panel.example"),
            ("x-forwarded-host", "public.example"),
        ]);
        assert_eq!(authority(&forwarded, &uri, true), Some("public.example"));
        assert_eq!(authority(&forwarded, &uri, false), Some("panel.example"));
        let bare = headers(&[]);
        assert_eq!(authority(&bare, &uri, true), Some("upstream.example:1500"));
    }
}
