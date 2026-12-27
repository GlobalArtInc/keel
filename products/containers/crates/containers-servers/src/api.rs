use std::net::{IpAddr, Ipv4Addr};

use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::chrono_tz::Tz;
use keel::sdk::serde_json::Map;
use keel::sdk::system::Texts;

use crate::server::{STATE_ERROR, STATE_NO_ENGINE, STATE_NO_POLICY, STATE_SILENT};

pub const STATE_CONNECTED: &str = "connected";

pub fn is_agent_answering(state: &str) -> bool {
    [STATE_CONNECTED, STATE_ERROR].contains(&state)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Server {
    pub id: String,
    pub name: String,
    pub node: Option<String>,
    pub local: bool,
    pub engine: Option<String>,
    pub state: String,
    pub site_told: Option<IpAddr>,
    pub site_address: Option<IpAddr>,
    pub panel_known: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unfit {
    Unconfirmed,
    Changed,
    PanelUnknown,
}

impl Server {
    pub fn site(&self) -> IpAddr {
        self.site_told.unwrap_or(IpAddr::V4(Ipv4Addr::LOCALHOST))
    }

    pub fn site_for_websites(&self) -> Result<IpAddr, Unfit> {
        let site = self.site();
        if !self.local {
            let confirmed = self
                .site_address
                .filter(|address| is_private(*address))
                .ok_or(Unfit::Unconfirmed)?;
            if self.site_told != Some(confirmed) {
                return Err(Unfit::Changed);
            }
        }
        if site.is_loopback() || self.panel_known {
            Ok(site)
        } else {
            Err(Unfit::PanelUnknown)
        }
    }

    pub fn may_have_websites_at(&self, address: IpAddr) -> bool {
        address == Ipv4Addr::LOCALHOST
            || [self.site_told, self.site_address].contains(&Some(address))
    }
}

fn is_private(address: IpAddr) -> bool {
    match address {
        IpAddr::V4(address) => {
            let [first, second, ..] = address.octets();
            address.is_private() || (first == 100 && (64..=127).contains(&second))
        }
        IpAddr::V6(address) => address.is_unique_local(),
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(crate = "keel::sdk::serde")]
pub struct Cause {
    pub key: String,
    pub params: Map<String, Value>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Seen {
    pub engine: String,
    pub engine_version: String,
    pub shared_ids: bool,
    pub cores: Option<i32>,
    pub cpu: Option<f32>,
    pub memory_total: Option<i64>,
    pub memory_used: Option<i64>,
    pub disk_total: Option<i64>,
    pub disk_used: Option<i64>,
    pub images_size: Option<i64>,
    pub containers_total: i32,
    pub containers_running: i32,
    pub problems: Option<Vec<Cause>>,
    pub site: Option<Site>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Site {
    pub address: Option<IpAddr>,
    pub panel_known: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FaultKind {
    Silent,
    Broken,
    NoEngine,
    NoPolicy,
    Misconfigured,
}

impl FaultKind {
    pub(crate) fn state(self) -> &'static str {
        match self {
            Self::Silent => STATE_SILENT,
            Self::NoEngine => STATE_NO_ENGINE,
            Self::NoPolicy => STATE_NO_POLICY,
            Self::Broken | Self::Misconfigured => STATE_ERROR,
        }
    }

    pub(crate) fn is_certain(self) -> bool {
        matches!(self, Self::NoEngine | Self::NoPolicy | Self::Misconfigured)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Fault {
    pub kind: FaultKind,
    pub key: String,
    pub params: Map<String, Value>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Failed {
    pub changed: bool,
    pub settled: bool,
}

#[derive(Clone, Copy)]
pub struct Reader<'a> {
    pub texts: &'a dyn Texts,
    pub lang: &'a str,
    pub tz: Tz,
    pub now: DateTime<Utc>,
}

#[async_trait]
pub trait Servers: Send + Sync {
    async fn get(&self, db: &Db, id: &str) -> Result<Option<Server>>;

    async fn list(&self, db: &Db) -> Result<Vec<Server>>;

    async fn local(&self, db: &Db) -> Result<Option<Server>>;

    async fn lock(&self, tx: &Db, id: &str) -> Result<bool>;

    async fn answered(&self, tx: &Db, id: &str, seen: Seen, now: DateTime<Utc>) -> Result<bool>;

    async fn failed(&self, tx: &Db, id: &str, fault: &Fault, now: DateTime<Utc>) -> Result<Failed>;

    async fn notes(&self, db: &Db, reader: Reader<'_>) -> Result<Vec<String>>;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn server(local: bool, told: &str, confirmed: &str, panel_known: bool) -> Server {
        Server {
            id: "s".to_owned(),
            name: "s".to_owned(),
            node: (!local).then(|| "n".to_owned()),
            local,
            engine: None,
            state: STATE_CONNECTED.to_owned(),
            site_told: told.parse().ok(),
            site_address: confirmed.parse().ok(),
            panel_known,
        }
    }

    #[test]
    fn the_server_of_the_panel_is_taken_at_its_word_and_needs_no_confirmation() {
        for (told, panel_known, expected) in [
            ("", false, Ok("127.0.0.1")),
            ("127.0.0.1", false, Ok("127.0.0.1")),
            ("10.20.0.5", true, Ok("10.20.0.5")),
            ("10.20.0.5", false, Err(Unfit::PanelUnknown)),
        ] {
            let site = server(true, told, "", panel_known).site_for_websites();
            let expected = expected.map(|address| address.parse::<IpAddr>().expect("an address"));
            assert_eq!(site, expected, "{told} {panel_known}");
        }
    }

    #[test]
    fn another_server_takes_websites_only_at_the_private_address_a_person_confirmed() {
        for (told, confirmed, panel_known, expected) in [
            ("10.20.0.5", "10.20.0.5", true, None),
            ("100.64.0.5", "100.64.0.5", true, None),
            ("fd00::5", "fd00::5", true, None),
            ("", "", false, Some(Unfit::Unconfirmed)),
            ("10.20.0.5", "", true, Some(Unfit::Unconfirmed)),
            ("127.0.0.1", "127.0.0.1", true, Some(Unfit::Unconfirmed)),
            ("::1", "::1", true, Some(Unfit::Unconfirmed)),
            (
                "203.0.113.10",
                "203.0.113.10",
                true,
                Some(Unfit::Unconfirmed),
            ),
            ("172.32.0.1", "172.32.0.1", true, Some(Unfit::Unconfirmed)),
            ("10.20.0.6", "10.20.0.5", true, Some(Unfit::Changed)),
            ("127.0.0.1", "10.20.0.5", true, Some(Unfit::Changed)),
            ("", "10.20.0.5", true, Some(Unfit::Changed)),
            ("10.20.0.5", "10.20.0.5", false, Some(Unfit::PanelUnknown)),
        ] {
            let site = server(false, told, confirmed, panel_known).site_for_websites();
            let expected =
                expected.map_or_else(|| Ok(told.parse::<IpAddr>().expect("an address")), Err);
            assert_eq!(site, expected, "{told} {confirmed} {panel_known}");
        }
    }
}
