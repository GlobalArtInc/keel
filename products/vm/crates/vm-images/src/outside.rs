use std::collections::BTreeSet;
use std::net::{IpAddr, SocketAddr};
use std::time::Duration;

use ipnet::IpNet;
use keel::prelude::*;
use keel::sdk::tokio::net::lookup_host;
use keel::sdk::tokio::time::timeout;
use keel_vm_agent::fetch::allowed;
use keel_vm_agent::images::url;
use keel_vm_agent::ops::seed::Hidden;
use reqwest::header::LOCATION;
use reqwest::redirect::Policy;
use reqwest::{Client, Response, Url};

use crate::api::{Hop, Outside};
use crate::sums::SUMS;

pub(crate) const FETCH: &str = "vm.image.error.fetch";
const ADDRESS: &str = "vm.image.error.address";
const REDIRECTS: &str = "vm.image.error.redirects";
const REDIRECTS_LIMIT: usize = 5;
const ADDRESSES_LIMIT: usize = 16;
const HTTPS_PORT: u16 = 443;
const AGENT: &str = concat!("keel/", env!("CARGO_PKG_VERSION"));
const CONNECT: Duration = Duration::from_secs(10);
const ANSWER: Duration = Duration::from_secs(30);

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Place {
    pub(crate) url: Hidden,
    pub(crate) addresses: Vec<IpAddr>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Astray {
    pub(crate) key: &'static str,
    pub(crate) detail: String,
    pub(crate) passes: bool,
}

impl Astray {
    pub(crate) fn of(error: &KeelError) -> Self {
        let why = error.params().get("detail").and_then(Value::as_str);
        let is_too_long = error.key() == SUMS;
        Self {
            key: if is_too_long { SUMS } else { FETCH },
            detail: why.unwrap_or("the server is not reached").to_owned(),
            passes: !is_too_long,
        }
    }
}

pub(crate) struct Internet;

pub(crate) async fn place_of(
    outside: &dyn Outside,
    networks: &[IpNet],
    url: &str,
) -> Result<Place, Astray> {
    let mut url = url.to_owned();
    for redirects in 0..=REDIRECTS_LIMIT {
        let astray = |key, passes, why: &str| Astray {
            key,
            detail: format!("after {redirects} redirects: {why}"),
            passes,
        };
        let lost = |error: KeelError| {
            let Astray { detail, .. } = Astray::of(&error);
            astray(FETCH, true, &detail)
        };
        let host = url::host(&url).ok_or_else(|| {
            astray(
                ADDRESS,
                false,
                "the address is not https on port 443 of a named host",
            )
        })?;
        let mut seen = BTreeSet::new();
        let mut addresses = outside.resolve(host).await.map_err(lost)?;
        addresses.retain(|address| seen.insert(*address));
        if addresses.is_empty() {
            return Err(astray(FETCH, true, "the name of the server has no address"));
        }
        for address in &addresses {
            allowed(*address, networks)
                .map_err(|why| astray(ADDRESS, false, &format!("{address} {why}")))?;
        }
        addresses.truncate(ADDRESSES_LIMIT);
        let Hop { status, location } = outside.ask(&url, &addresses).await.map_err(lost)?;
        match status {
            200..=299 => {
                return Ok(Place {
                    url: Hidden::from(url),
                    addresses,
                });
            }
            301 | 302 | 303 | 307 | 308 => {
                url = location
                    .and_then(|location| joined(&url, location.expose()))
                    .ok_or_else(|| astray(FETCH, false, "the server redirects to no address"))?;
            }
            _ => {
                let why = format!("the server answers with the status {status}");
                let passes = matches!(status, 429 | 500..=599);
                return Err(astray(FETCH, passes, &why));
            }
        }
    }
    Err(Astray {
        key: REDIRECTS,
        detail: format!("over {REDIRECTS_LIMIT} redirects"),
        passes: false,
    })
}

fn joined(url: &str, location: &str) -> Option<String> {
    let mut next = Url::parse(url).ok()?.join(location).ok()?;
    next.set_fragment(None);
    Some(next.into())
}

#[async_trait]
impl Outside for Internet {
    async fn resolve(&self, host: &str) -> Result<Vec<IpAddr>> {
        let found = timeout(CONNECT, lookup_host((host, HTTPS_PORT)))
            .await
            .map_err(|_| unreached("the name of the server is not looked up in time"))?
            .map_err(|_| unreached("the name of the server is not found"))?;
        Ok(found.map(|address| address.ip()).collect())
    }

    async fn ask(&self, url: &str, addresses: &[IpAddr]) -> Result<Hop> {
        let answer = get(url, addresses).await?;
        let location = answer.headers().get(LOCATION);
        Ok(Hop {
            status: answer.status().as_u16(),
            location: location
                .and_then(|location| location.to_str().ok())
                .map(|location| Hidden::from(location.to_owned())),
        })
    }

    async fn read(&self, url: &str, addresses: &[IpAddr], limit: usize) -> Result<String> {
        let mut answer = get(url, addresses).await?;
        if !answer.status().is_success() {
            return Err(unreached("the server does not give the list of sums"));
        }
        let mut text = Vec::new();
        let broken = |_| unreached("the server breaks the list of sums off");
        while let Some(part) = answer.chunk().await.map_err(broken)? {
            if text.len() + part.len() > limit {
                let why = format!("the list of sums is over {limit} bytes");
                return Err(KeelError::unavailable(SUMS).param("detail", why));
            }
            text.extend_from_slice(&part);
        }
        Ok(String::from_utf8_lossy(&text).into_owned())
    }
}

async fn get(url: &str, addresses: &[IpAddr]) -> Result<Response> {
    let host = url::host(url).ok_or_else(|| unreached("the address names no host"))?;
    let pinned: Vec<SocketAddr> = addresses
        .iter()
        .map(|address| SocketAddr::new(*address, HTTPS_PORT))
        .collect();
    Client::builder()
        .user_agent(AGENT)
        .no_proxy()
        .https_only(true)
        .redirect(Policy::none())
        .connect_timeout(CONNECT)
        .timeout(ANSWER)
        .resolve_to_addrs(host, &pinned)
        .build()
        .map_err(|_| unreached("the panel has no client for https"))?
        .get(url)
        .send()
        .await
        .map_err(|error| {
            unreached(if error.is_timeout() {
                "the server does not answer in time"
            } else if error.is_connect() {
                "there is no connection to the server"
            } else {
                "the server breaks the request off"
            })
        })
}

fn unreached(why: &str) -> KeelError {
    KeelError::unavailable(FETCH).param("detail", why)
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use keel::sdk::tokio;

    use super::*;

    const PUBLIC: &str = "151.101.2.132";

    #[derive(Default)]
    struct Paper {
        hops: Vec<(&'static str, &'static str, u16, &'static str)>,
        asked: Mutex<Vec<String>>,
    }

    impl Paper {
        fn of(hops: &[(&'static str, &'static str, u16, &'static str)]) -> Self {
            Self {
                hops: hops.to_vec(),
                asked: Mutex::default(),
            }
        }

        async fn place(&self, networks: &[&str]) -> Result<Place, Astray> {
            let networks: Vec<IpNet> = networks.iter().map(|text| text.parse().unwrap()).collect();
            place_of(self, &networks, self.hops[0].0).await
        }

        fn asked(&self) -> usize {
            self.asked.lock().unwrap().len()
        }
    }

    #[async_trait]
    impl Outside for Paper {
        async fn resolve(&self, host: &str) -> Result<Vec<IpAddr>> {
            let known = self.hops.iter().find(|hop| url::host(hop.0) == Some(host));
            let (_, addresses, ..) = known.ok_or_else(|| unreached("no such name"))?;
            Ok(addresses
                .split(' ')
                .map(|text| text.parse().unwrap())
                .collect())
        }

        async fn ask(&self, url: &str, _: &[IpAddr]) -> Result<Hop> {
            self.asked.lock().unwrap().push(url.to_owned());
            let (.., status, location) = self.hops.iter().find(|hop| hop.0 == url).unwrap();
            Ok(Hop {
                status: *status,
                location: (!location.is_empty()).then(|| Hidden::from((*location).to_owned())),
            })
        }

        async fn read(&self, _: &str, _: &[IpAddr], _: usize) -> Result<String> {
            Err(unreached("nothing is written there"))
        }
    }

    #[tokio::test(crate = "keel::sdk::tokio")]
    async fn a_link_leads_to_the_last_address_with_every_address_of_its_host_once() {
        let paper = Paper::of(&[
            ("https://a.example/13.qcow2", PUBLIC, 302, "/14.qcow2#top"),
            (
                "https://a.example/14.qcow2",
                PUBLIC,
                307,
                "https://b.example/x?s=hunter2",
            ),
            (
                "https://b.example/x?s=hunter2",
                "151.101.2.132 2a04:4e42::644 151.101.2.132",
                200,
                "",
            ),
        ]);
        let place = paper.place(&[]).await.unwrap();
        assert_eq!(place.url.expose(), "https://b.example/x?s=hunter2");
        let addresses = [PUBLIC, "2a04:4e42::644"].map(|text| text.parse::<IpAddr>().unwrap());
        assert_eq!(place.addresses, addresses);
    }

    #[tokio::test(crate = "keel::sdk::tokio")]
    async fn a_link_that_leaves_https_the_public_addresses_or_five_redirects_is_refused_unasked() {
        let first = "https://a.example/13";
        let refused = async |next: &'static str, address: &'static str| {
            let paper = Paper::of(&[
                (first, PUBLIC, 302, next),
                ("https://b.example/x?s=hunter2", address, 200, ""),
            ]);
            let astray = paper.place(&[]).await.unwrap_err();
            assert!(!astray.detail.contains("example"), "{astray:?}");
            assert!(!astray.detail.contains("hunter2"), "{astray:?}");
            (astray.key, paper.asked())
        };
        let next = "https://b.example/x?s=hunter2";
        assert_eq!(refused("http://b.example/x", PUBLIC).await, (ADDRESS, 1));
        assert_eq!(refused("https://10.0.0.1/x", PUBLIC).await, (ADDRESS, 1));
        assert_eq!(refused(next, "10.0.0.1").await, (ADDRESS, 1));
        assert_eq!(refused(next, "151.101.2.132 10.0.0.1").await, (ADDRESS, 1));
        assert_eq!(refused("", PUBLIC).await, (FETCH, 1));
        assert_eq!(refused(first, PUBLIC).await, (REDIRECTS, 6));

        let private = Paper::of(&[(first, "10.0.0.1", 200, "")]);
        private.place(&["10.0.0.0/8"]).await.unwrap();
    }

    #[tokio::test(crate = "keel::sdk::tokio")]
    async fn a_busy_or_broken_server_passes_and_any_other_refusal_does_not() {
        let answers = [
            (404, false),
            (428, false),
            (429, true),
            (499, false),
            (500, true),
            (599, true),
            (600, false),
        ];
        for (status, passes) in answers {
            let paper = Paper::of(&[("https://a.example/13", PUBLIC, status, "")]);
            let astray = paper.place(&[]).await.unwrap_err();
            assert_eq!((astray.key, astray.passes), (FETCH, passes), "{status}");
        }
    }

    #[test]
    fn a_hop_does_not_print_where_it_leads() {
        let hop = Hop {
            status: 302,
            location: Some(Hidden::from("https://b.example/x?s=hunter2".to_owned())),
        };
        let printed = format!("{hop:?}");
        assert!(printed.contains("302"), "{printed}");
        assert!(!printed.contains("example"), "{printed}");
        assert!(!printed.contains("hunter2"), "{printed}");
    }
}
