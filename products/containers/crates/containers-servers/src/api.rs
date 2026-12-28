use std::collections::BTreeMap;
use std::net::{IpAddr, Ipv4Addr};

use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::chrono_tz::Tz;
use keel::sdk::serde_json::Map;
use keel::sdk::system::Texts;
use keel::sdk::tokio;
use keel::sdk::tokio::sync::watch;

pub use crate::server::blocking_hold;
use crate::server::{STATE_ERROR, STATE_NO_ENGINE, STATE_NO_POLICY, STATE_SILENT};

pub const STATE_CONNECTED: &str = "connected";
const THIS_SERVER: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);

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
    Elsewhere(IpAddr),
}

impl Server {
    pub fn site(&self) -> IpAddr {
        self.site_told
            .filter(|address| self.local || is_private(*address))
            .unwrap_or(THIS_SERVER)
    }

    pub fn website_at(&self, address: Option<IpAddr>) -> Result<IpAddr, Unfit> {
        let home = if self.local {
            THIS_SERVER
        } else {
            self.confirmed()?
        };
        let is_told = |address: IpAddr| self.local && self.site_told == Some(address);
        let address = address
            .filter(|address| *address == home || is_told(*address))
            .ok_or(Unfit::Elsewhere(home))?;
        if address.is_loopback() || self.panel_known {
            Ok(address)
        } else {
            Err(Unfit::PanelUnknown)
        }
    }

    fn confirmed(&self) -> Result<IpAddr, Unfit> {
        let confirmed = self
            .site_address
            .filter(|address| is_private(*address))
            .ok_or(Unfit::Unconfirmed)?;
        if self.site_told != Some(confirmed) {
            Err(Unfit::Changed)
        } else if self.panel_known {
            Ok(confirmed)
        } else {
            Err(Unfit::PanelUnknown)
        }
    }

    pub fn may_have_websites_at(&self, address: IpAddr) -> bool {
        address == THIS_SERVER || [self.site_told, self.site_address].contains(&Some(address))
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

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Settled {
    pub open: bool,
    pub changed: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Presence {
    Closed(&'static str),
    Away,
    Here,
}

pub struct Changes {
    pub(crate) cluster: watch::Receiver<u64>,
    pub(crate) own: watch::Receiver<u64>,
}

impl Changes {
    pub async fn next(&mut self) -> bool {
        tokio::select! {
            heard = self.cluster.changed() => heard.is_ok(),
            heard = self.own.changed() => heard.is_ok(),
        }
    }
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

    async fn settle(&self, tx: &Db, id: &str, now: DateTime<Utc>) -> Result<Settled>;

    async fn presence(&self, db: &Db) -> Result<BTreeMap<String, Presence>>;

    fn changes(&self) -> Result<Option<Changes>>;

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

    fn at(address: &str) -> IpAddr {
        address.parse().expect("an address")
    }

    #[test]
    fn the_server_of_the_panel_takes_websites_at_itself_and_at_the_address_it_tells() {
        let elsewhere = Err(Unfit::Elsewhere(THIS_SERVER));
        for (told, panel_known, address, expected) in [
            ("", false, "127.0.0.1", Ok(())),
            ("10.20.0.5", false, "127.0.0.1", Ok(())),
            ("10.20.0.5", true, "127.0.0.1", Ok(())),
            ("10.20.0.5", true, "10.20.0.5", Ok(())),
            ("10.20.0.5", false, "10.20.0.5", Err(Unfit::PanelUnknown)),
            ("10.20.0.5", true, "10.20.0.6", elsewhere),
            ("", true, "10.20.0.5", elsewhere),
            ("", true, "every", elsewhere),
        ] {
            let here = server(true, told, "", panel_known);
            assert_eq!(
                here.website_at(address.parse().ok()),
                expected.map(|()| at(address)),
                "{told} {panel_known} {address}"
            );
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
            let there = server(false, told, confirmed, panel_known);
            let here = there.website_at(Some(THIS_SERVER));
            let expected_here = expected.unwrap_or_else(|| Unfit::Elsewhere(at(told)));
            assert_eq!(here, Err(expected_here), "{told} {confirmed}");
            let expected = expected.map_or_else(|| Ok(at(told)), Err);
            assert_eq!(
                there.website_at(told.parse().ok()),
                expected,
                "{told} {confirmed} {panel_known}"
            );
        }
    }

    #[test]
    fn a_public_address_is_believed_only_of_the_server_of_the_panel() {
        for (local, told, site) in [
            (true, "203.0.113.10", "203.0.113.10"),
            (false, "203.0.113.10", "127.0.0.1"),
            (false, "10.20.0.5", "10.20.0.5"),
        ] {
            assert_eq!(server(local, told, "", true).site(), at(site), "{told}");
        }
    }
}
