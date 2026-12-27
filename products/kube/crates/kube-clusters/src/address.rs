use std::io;
use std::net::{IpAddr, Ipv4Addr};
use std::time::Duration;

use keel::prelude::*;
use keel::sdk::tokio;
use keel_kube_client::{Pinned, Server};

const SHELL_URL: &str = "auth.shell_url";
const SCHEME: &str = "https://";
const HTTPS: u16 = 443;
const LOOK_UP: Duration = Duration::from_secs(5);
const NAT64: [u16; 6] = [0x64, 0xff9b, 0, 0, 0, 0];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Fault {
    Shape,
    Forbidden,
    Panel,
    Unresolved,
}

impl Fault {
    pub(crate) fn key(self) -> &'static str {
        match self {
            Self::Shape => "kube.cluster.error.server",
            Self::Forbidden => "kube.cluster.error.server_forbidden",
            Self::Panel => "kube.cluster.error.server_panel",
            Self::Unresolved => "kube.cluster.error.server_unresolved",
        }
    }
}

impl From<Fault> for KeelError {
    fn from(fault: Fault) -> Self {
        KeelError::validation(fault.key()).field("server")
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Address {
    server: Server,
    host: String,
    port: u16,
}

impl Address {
    pub(crate) fn parse(text: &str) -> Result<Self, Fault> {
        let given = Server::parse(text).map_err(|_| Fault::Shape)?;
        let place = given
            .as_str()
            .strip_prefix(SCHEME)
            .filter(|place| !place.contains('/'))
            .ok_or(Fault::Shape)?;
        let (host, port) = parted(place)?;
        Ok(Self {
            server: Server::parse(given.as_str()).map_err(|_| Fault::Shape)?,
            host,
            port,
        })
    }

    fn of_panel(url: &str) -> Option<Self> {
        let given = Server::parse(url).ok()?;
        let place = given.as_str().strip_prefix(SCHEME)?.split('/').next()?;
        Self::parse(&format!("{SCHEME}{place}")).ok()
    }

    pub(crate) fn as_str(&self) -> &str {
        self.server.as_str()
    }

    async fn resolved<L, F>(&self, look_up: &L) -> io::Result<Vec<IpAddr>>
    where
        L: Fn(String, u16) -> F,
        F: Future<Output = io::Result<Vec<IpAddr>>>,
    {
        match self.host.parse::<IpAddr>() {
            Ok(ip) => Ok(vec![ip]),
            Err(_) => look_up(self.host.clone(), self.port).await,
        }
    }
}

fn parted(place: &str) -> Result<(String, u16), Fault> {
    let (host, port) = match place.rsplit_once(':') {
        Some((host, port)) if !port.ends_with(']') => {
            (host, port.parse().map_err(|_| Fault::Shape)?)
        }
        _ => (place, HTTPS),
    };
    let host = host
        .trim_start_matches('[')
        .trim_end_matches(']')
        .trim_end_matches('.');
    if host.is_empty() || port == 0 {
        return Err(Fault::Shape);
    }
    Ok((host.to_owned(), port))
}

pub(crate) async fn panel(settings: &dyn SettingsSource, db: &Db) -> Result<Option<Address>> {
    let url = settings.resolve(SHELL_URL, Id::ROOT_ACCOUNT, db).await?;
    Ok(url
        .as_ref()
        .and_then(Value::as_str)
        .and_then(Address::of_panel))
}

pub(crate) async fn verify(address: &Address, panel: Option<&Address>) -> Result<Pinned, Fault> {
    judge(address, panel, look_up).await
}

async fn judge<L, F>(
    address: &Address,
    panel: Option<&Address>,
    look_up: L,
) -> Result<Pinned, Fault>
where
    L: Fn(String, u16) -> F,
    F: Future<Output = io::Result<Vec<IpAddr>>>,
{
    let pinned = address
        .resolved(&look_up)
        .await
        .ok()
        .and_then(|found| address.server.clone().pinned(found).ok())
        .ok_or(Fault::Unresolved)?;
    let places: Vec<IpAddr> = pinned.addresses().iter().copied().map(canonical).collect();
    if places.iter().any(|ip| forbidden(*ip)) {
        return Err(Fault::Forbidden);
    }
    let Some(panel) = panel.filter(|panel| panel.port == address.port) else {
        return Ok(pinned);
    };
    if panel.host == address.host || places.iter().any(IpAddr::is_loopback) {
        return Err(Fault::Panel);
    }
    let own = panel.resolved(&look_up).await.unwrap_or_else(|error| {
        tracing::debug!(error = %error, "the address of the panel does not resolve on the panel itself");
        Vec::new()
    });
    if own
        .into_iter()
        .map(canonical)
        .any(|ip| places.contains(&ip))
    {
        Err(Fault::Panel)
    } else {
        Ok(pinned)
    }
}

async fn look_up(host: String, port: u16) -> io::Result<Vec<IpAddr>> {
    let found = tokio::time::timeout(LOOK_UP, tokio::net::lookup_host((host, port)))
        .await
        .map_err(|_| io::Error::from(io::ErrorKind::TimedOut))??;
    Ok(found.map(|place| place.ip()).collect())
}

fn canonical(ip: IpAddr) -> IpAddr {
    let IpAddr::V6(v6) = ip else {
        return ip;
    };
    match v6.segments() {
        [a, b, c, d, e, f, high, low] if [a, b, c, d, e, f] == NAT64 => IpAddr::V4(
            Ipv4Addr::from_bits((u32::from(high) << 16) | u32::from(low)),
        ),
        _ => ip.to_canonical(),
    }
}

fn forbidden(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            v4.is_link_local() || v4.octets()[0] == 0 || v4.is_multicast() || v4.is_broadcast()
        }
        IpAddr::V6(v6) => v6.is_unicast_link_local() || v6.is_unspecified() || v6.is_multicast(),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    fn address(text: &str) -> Address {
        Address::parse(text).expect("an address")
    }

    async fn named(host: String, _: u16) -> io::Result<Vec<IpAddr>> {
        let found: &[&str] = match host.as_str() {
            "metadata.example.com" => &["198.51.100.7", "169.254.169.254"],
            "mapped.example.com" => &["64:ff9b::a9fe:a9fe"],
            "cluster.example.com" => &["10.0.0.7"],
            "panel.example.com" | "alias.example.com" => &["198.51.100.9"],
            "empty.example.com" => &[],
            _ => return Err(io::Error::from(io::ErrorKind::NotFound)),
        };
        Ok(found
            .iter()
            .map(|ip| ip.parse().expect("an address"))
            .collect())
    }

    async fn judged(text: &str) -> Result<(), Fault> {
        let panel = Address::of_panel("https://panel.example.com/keel/");
        judge(&address(text), panel.as_ref(), named).await.map(drop)
    }

    #[test]
    fn an_address_is_https_with_a_host_and_a_port_and_nothing_else() {
        for (text, kept) in [
            (
                "https://cluster.example.com:6443/",
                "https://cluster.example.com:6443",
            ),
            (" https://10.0.0.7 ", "https://10.0.0.7"),
            ("https://[fd00::7]:6443", "https://[fd00::7]:6443"),
        ] {
            assert_eq!(address(text).as_str(), kept);
        }
        for text in [
            "http://cluster.example.com",
            "cluster.example.com:6443",
            "https://cluster.example.com/k8s",
            "https://keel:word@cluster.example.com",
            "https://cluster.example.com?a=1",
            "https://cluster.example.com#a",
            "https://cluster.example.com:0",
            "https://",
        ] {
            assert_eq!(Address::parse(text), Err(Fault::Shape), "{text}");
        }
    }

    #[tokio::test(crate = "keel::sdk::tokio")]
    async fn metadata_and_link_local_addresses_are_refused_directly_and_behind_a_name() {
        for text in [
            "https://169.254.169.254",
            "https://2852039166",
            "https://0xa9.0xfe.0xa9.0xfe",
            "https://169.254.169.254.:6443",
            "https://[::ffff:169.254.169.254]",
            "https://[64:ff9b::a9fe:a9fe]",
            "https://[fe80::1]",
            "https://0.0.0.0:6443",
            "https://[::]:6443",
            "https://metadata.example.com",
            "https://mapped.example.com",
        ] {
            assert_eq!(judged(text).await, Err(Fault::Forbidden), "{text}");
        }
    }

    #[tokio::test(crate = "keel::sdk::tokio")]
    async fn a_name_is_looked_up_once_and_only_what_was_judged_is_handed_on() {
        let asked = AtomicUsize::new(0);
        let turning = |_: String, _: u16| {
            let found: &[&str] = match asked.fetch_add(1, Ordering::SeqCst) {
                0 => &["10.0.0.7", "10.0.0.8"],
                _ => &["169.254.169.254"],
            };
            let found = found.iter().map(|ip| ip.parse().expect("an address"));
            std::future::ready(Ok(found.collect::<Vec<IpAddr>>()))
        };
        let address = address("https://cluster.example.com:6443");
        let pinned = judge(&address, None, turning).await.expect("an address");
        assert_eq!(asked.load(Ordering::SeqCst), 1);
        assert_eq!(pinned.server().as_str(), "https://cluster.example.com:6443");
        assert_eq!(
            pinned.addresses(),
            ["10.0.0.7", "10.0.0.8"].map(|ip| ip.parse::<IpAddr>().expect("an address"))
        );
    }

    #[tokio::test(crate = "keel::sdk::tokio")]
    async fn the_panel_itself_is_refused_and_a_cluster_beside_it_is_not() {
        for text in [
            "https://panel.example.com",
            "https://alias.example.com",
            "https://198.51.100.9",
            "https://127.0.0.1",
        ] {
            assert_eq!(judged(text).await, Err(Fault::Panel), "{text}");
        }
        for text in [
            "https://panel.example.com:6443",
            "https://127.0.0.1:6443",
            "https://cluster.example.com",
            "https://192.168.1.5:6443",
        ] {
            assert_eq!(judged(text).await, Ok(()), "{text}");
        }
        for text in ["https://empty.example.com", "https://absent.example.com"] {
            assert_eq!(judged(text).await, Err(Fault::Unresolved), "{text}");
        }
    }
}
