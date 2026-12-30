use std::net::IpAddr;
use std::time::Duration;

use hickory_resolver::TokioResolver;
use hickory_resolver::config::ResolveHosts;
use hickory_resolver::net::runtime::TokioRuntimeProvider;
use hickory_resolver::net::{DnsError, NetError};
use hickory_resolver::proto::op::ResponseCode;
use hickory_resolver::proto::rr::{Name, RData, RecordType};
use hickory_resolver::system_conf::read_system_conf;
use keel::prelude::*;
use keel::sdk::ServerAddress;
use keel::sdk::tokio::time::{Instant, timeout_at};
use keel::types::net;

const UNUSABLE: &str = "hosting.mail.domain.error.resolver";
const PER_QUERY: Duration = Duration::from_secs(3);
const ATTEMPTS: usize = 2;
const RECORDS_MAX: usize = 32;
const TEXT_MAX: usize = 4096;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Unanswered;

pub(crate) type Answer<T> = std::result::Result<Vec<T>, Unanswered>;
pub(crate) type Wanted = fn(&str) -> bool;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Family {
    V4,
    V6,
}

impl Family {
    pub(crate) fn of(address: IpAddr) -> Self {
        match address {
            IpAddr::V4(_) => Self::V4,
            IpAddr::V6(_) => Self::V6,
        }
    }
}

#[async_trait]
pub(crate) trait Dns: Send + Sync {
    async fn mx(&self, name: &str) -> Answer<(u16, String)>;
    async fn txt(&self, name: &str, wanted: Wanted) -> Answer<String>;
    async fn addresses(&self, name: &str, family: Family) -> Answer<IpAddr>;
    async fn names(&self, address: IpAddr) -> Answer<String>;
}

#[derive(Clone, Copy)]
pub(crate) struct Looks<'a> {
    pub(crate) dns: &'a dyn Dns,
    pub(crate) until: Instant,
}

pub(crate) struct Resolver {
    inner: TokioResolver,
    servers: Vec<IpAddr>,
    deadline: Instant,
}

impl Resolver {
    pub(crate) fn system(limit: Duration) -> Result<Self> {
        let unusable =
            |error: NetError| KeelError::unavailable(UNUSABLE).param("detail", error.to_string());
        let (config, mut options) = read_system_conf().map_err(unusable)?;
        let servers = config
            .name_servers()
            .iter()
            .map(|server| server.ip)
            .collect();
        options.timeout = PER_QUERY;
        options.attempts = ATTEMPTS;
        options.use_hosts_file = ResolveHosts::Never;
        Ok(Self {
            inner: TokioResolver::builder_with_config(config, TokioRuntimeProvider::default())
                .with_options(options)
                .build()
                .map_err(unusable)?,
            servers,
            deadline: Instant::now() + limit,
        })
    }

    pub(crate) fn looks(&self) -> Looks<'_> {
        Looks {
            dns: self,
            until: self.deadline,
        }
    }

    pub(crate) fn asks_itself(&self, standing: &[ServerAddress]) -> bool {
        self.servers.iter().any(|server| is_own(*server, standing))
    }

    async fn ask(&self, name: Name, kind: RecordType) -> Answer<RData> {
        match timeout_at(self.deadline, self.inner.lookup(name, kind)).await {
            Ok(Ok(found)) => Ok(found
                .answers()
                .iter()
                .filter(|record| record.record_type() == kind)
                .map(|record| record.data.clone())
                .collect()),
            Ok(Err(error)) => negative(&error),
            Err(_) => Err(Unanswered),
        }
    }

    async fn ask_name(&self, name: &str, kind: RecordType) -> Answer<RData> {
        let mut name = Name::from_ascii(name).map_err(|_| Unanswered)?;
        name.set_fqdn(true);
        self.ask(name, kind).await
    }
}

#[async_trait]
impl Dns for Resolver {
    async fn mx(&self, name: &str) -> Answer<(u16, String)> {
        let found = whole(self.ask_name(name, RecordType::MX).await?)?;
        Ok(found
            .into_iter()
            .filter_map(|data| match data {
                RData::MX(mx) => Some((mx.preference, plain(&mx.exchange))),
                _ => None,
            })
            .collect())
    }

    async fn txt(&self, name: &str, wanted: Wanted) -> Answer<String> {
        let found = self.ask_name(name, RecordType::TXT).await?;
        let texts = found.into_iter().filter_map(|data| match data {
            RData::TXT(txt) => {
                let bytes: Vec<u8> = txt
                    .txt_data
                    .iter()
                    .flat_map(|part| part.iter().copied())
                    .collect();
                Some(String::from_utf8_lossy(&bytes).into_owned())
            }
            _ => None,
        });
        selected(texts, wanted)
    }

    async fn addresses(&self, name: &str, family: Family) -> Answer<IpAddr> {
        let kind = match family {
            Family::V4 => RecordType::A,
            Family::V6 => RecordType::AAAA,
        };
        let found = whole(self.ask_name(name, kind).await?)?;
        Ok(found.iter().filter_map(RData::ip_addr).collect())
    }

    async fn names(&self, address: IpAddr) -> Answer<String> {
        let found = whole(self.ask(Name::from(address), RecordType::PTR).await?)?;
        Ok(found
            .into_iter()
            .filter_map(|data| match data {
                RData::PTR(name) => Some(plain(&name.0)),
                _ => None,
            })
            .collect())
    }
}

fn is_own(server: IpAddr, standing: &[ServerAddress]) -> bool {
    let server = server.to_canonical();
    server.is_unspecified()
        || net::is_loopback(server)
        || standing
            .iter()
            .any(|one| one.address == server || one.outside == Some(server))
}

fn whole<T>(found: Vec<T>) -> Answer<T> {
    if found.len() > RECORDS_MAX {
        Err(Unanswered)
    } else {
        Ok(found)
    }
}

fn selected(texts: impl Iterator<Item = String>, wanted: Wanted) -> Answer<String> {
    let kept: Vec<String> = texts.filter(|text| wanted(text)).collect();
    if kept.iter().any(|text| text.len() > TEXT_MAX) {
        Err(Unanswered)
    } else {
        whole(kept)
    }
}

fn plain(name: &Name) -> String {
    let text = name.to_ascii().to_ascii_lowercase();
    match text.trim_end_matches('.') {
        "" => ".".to_owned(),
        host => host.to_owned(),
    }
}

fn negative<T>(error: &NetError) -> Answer<T> {
    let NetError::Dns(DnsError::NoRecordsFound(none)) = error else {
        return Err(Unanswered);
    };
    let referred = none.ns.is_some() && none.soa.is_none();
    match none.response_code {
        ResponseCode::NXDomain => Ok(Vec::new()),
        ResponseCode::NoError if !referred => Ok(Vec::new()),
        _ => Err(Unanswered),
    }
}

#[cfg(test)]
mod tests {
    use hickory_resolver::net::NoRecords;
    use hickory_resolver::proto::op::Query;

    use super::*;

    #[test]
    fn a_resolver_of_the_server_is_told_from_a_remote_one() {
        let standing = [ServerAddress {
            address: "10.0.0.5".parse().expect("an address"),
            interface: "eth0".to_owned(),
            outside: Some("192.0.2.10".parse().expect("an address")),
            is_main: true,
        }];
        for (server, own) in [
            ("127.0.0.53", true),
            ("::1", true),
            ("0.0.0.0", true),
            ("10.0.0.5", true),
            ("::ffff:10.0.0.5", true),
            ("192.0.2.10", true),
            ("10.0.0.1", false),
            ("2001:db8::53", false),
        ] {
            let server = server.parse().expect("an address");
            assert_eq!(is_own(server, &standing), own, "{server}");
        }
    }

    #[test]
    fn a_cut_answer_is_no_answer_and_a_wanted_text_is_never_cut_off() {
        let wanted: Wanted = |text| text.starts_with("v=spf1");
        let others = || (0..=RECORDS_MAX).map(|index| format!("other-{index}"));
        let spf = "v=spf1 -all".to_owned();
        let found = selected(others().chain([spf.clone()]), wanted);
        assert_eq!(found, Ok(vec![spf]));
        let long = format!("v=spf1 {}", "a".repeat(TEXT_MAX));
        assert_eq!(selected([long].into_iter(), wanted), Err(Unanswered));
        assert_eq!(whole(others().collect()), Err(Unanswered));
    }

    #[test]
    fn only_a_definite_no_is_an_empty_answer() {
        let none = |code| NoRecords::new(Query::default(), code);
        let found = |none| NetError::Dns(DnsError::NoRecordsFound(none));
        for code in [ResponseCode::NXDomain, ResponseCode::NoError] {
            assert_eq!(negative::<()>(&found(none(code))), Ok(Vec::new()), "{code}");
        }
        let mut referred = none(ResponseCode::NoError);
        referred.ns = Some(Vec::new().into());
        for error in [
            NetError::Dns(DnsError::ResponseCode(ResponseCode::ServFail)),
            NetError::Dns(DnsError::ResponseCode(ResponseCode::Refused)),
            NetError::Timeout,
            found(none(ResponseCode::ServFail)),
            found(referred),
        ] {
            assert_eq!(negative::<()>(&error), Err(Unanswered), "{error}");
        }
    }
}
