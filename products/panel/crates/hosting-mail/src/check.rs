use std::collections::{BTreeMap, BTreeSet};
use std::net::IpAddr;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use keel::prelude::*;
use keel::sdk::futures::future::BoxFuture;
use keel::sdk::{ServerAddress, ServerAddresses, tokio};
use keel::types::net;

use crate::component::{Standing, Survey};
use crate::key::{self, STATE_SIGNING};
use crate::lookup_dns::{Answer, Dns, Family, Resolver, Unanswered};
use crate::ops::State;
use crate::records::{self, MX_PRIORITY, Pick, SigningKey};
use crate::signing::Signing;
use crate::wiring::Reason;
use crate::{READ, domain, domains};

pub(crate) const CHECK: &str = "hosting.mail.domain.check";
const BUSY: &str = "hosting.mail.domain.error.checking";
const ADDRESS_UNKNOWN: &str = "hosting.mail.check.address_unknown";
const UNANSWERED: &str = "hosting.mail.check.unanswered";
const ASKED_ITSELF: &str = "hosting.mail.check.asked_itself";
const PTR: &str = "ptr";
const DKIM: &str = "dkim";
const SETUP: &str = "hosting.mail.check.dkim.setup";
const LIMIT: Duration = Duration::from_secs(10);
const SPF_LOOKUPS_MAX: u32 = 10;
const SPF_VOIDS_MAX: u32 = 2;
const MX_MAX: usize = 10;
const PTR_MAX: usize = 4;
const SHOWN_MAX: usize = 512;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "lowercase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "HostingMailCheckStatus",
    rename_all = "lowercase"
)]
enum Status {
    Ok,
    Warning,
    Error,
    Unknown,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "HostingMailCheckRow")]
struct Finding {
    record: String,
    status: Status,
    key: String,
    params: BTreeMap<String, String>,
    expected: Option<String>,
    found: Option<String>,
}

impl Finding {
    fn new(record: &str, status: Status, key: &str) -> Self {
        Self {
            record: record.to_owned(),
            status,
            key: key.to_owned(),
            params: BTreeMap::new(),
            expected: None,
            found: None,
        }
    }

    fn param(mut self, name: &str, value: impl ToString) -> Self {
        self.params
            .insert(name.to_owned(), shown(&value.to_string()));
        self
    }

    fn uncut(mut self, name: &str, value: String) -> Self {
        self.params.insert(name.to_owned(), value);
        self
    }

    fn expected(mut self, value: impl Into<Option<String>>) -> Self {
        self.expected = value.into();
        self
    }

    fn found(mut self, value: &str) -> Self {
        self.found = Some(shown(value));
        self
    }
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "HostingMailCheck")]
struct Checked {
    rows: Vec<Finding>,
}

struct Server {
    public: Vec<IpAddr>,
    hidden_v4: bool,
}

impl Server {
    fn of(standing: &[ServerAddress]) -> Self {
        let public = records::public(standing);
        let hidden_v4 =
            standing.iter().any(|one| one.address.is_ipv4()) && !public.iter().any(IpAddr::is_ipv4);
        Self { public, hidden_v4 }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Signs {
    Yes,
    No,
    LeftOut,
    Filtered,
    #[default]
    Unknown,
}

impl Signs {
    fn of(
        state: Option<&State>,
        is_in_force: Option<bool>,
        domain: &str,
        key: Option<SigningKey<'_>>,
    ) -> Self {
        let Some(state) = state else {
            return Self::Unknown;
        };
        match state.doubt.as_ref().map(|doubt| doubt.reason) {
            Some(Reason::OwnFilter) => return Self::Filtered,
            Some(Reason::Unread) => return Self::Unknown,
            Some(
                Reason::RulesSkipped | Reason::NotWired | Reason::OtherService | Reason::SenderLine,
            ) => return Self::No,
            None if !state.running || !state.listening => return Self::No,
            None => {}
        }
        let Some((selector, public)) = key else {
            return Self::LeftOut;
        };
        let held = state
            .keys
            .iter()
            .find(|held| held.domain == domain && held.selector == selector);
        match held.map(|held| held.public_key.as_deref()) {
            Some(Some(found)) if found == public => match is_in_force {
                Some(true) => Self::Yes,
                Some(false) => Self::LeftOut,
                None => Self::Unknown,
            },
            Some(None) => Self::Unknown,
            Some(Some(_)) | None => Self::LeftOut,
        }
    }
}

#[derive(Default)]
struct Expected<'a> {
    key: Option<SigningKey<'a>>,
    is_signing: bool,
    signs: Signs,
    zone_is_here: bool,
    hostname: Option<&'a str>,
    setup: Option<&'static str>,
}

#[derive(Clone, Default)]
pub(crate) struct Running(Arc<Mutex<BTreeSet<String>>>);

struct Turn {
    running: Running,
    domain: String,
}

impl Running {
    fn claim(&self, domain: &str) -> Result<Turn> {
        if !self.held().insert(domain.to_owned()) {
            return Err(KeelError::conflict(BUSY));
        }
        Ok(Turn {
            running: self.clone(),
            domain: domain.to_owned(),
        })
    }

    fn held(&self) -> MutexGuard<'_, BTreeSet<String>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        self.running.held().remove(&self.domain);
    }
}

pub(crate) fn definition(
    running: Running,
    signing: Arc<Signing>,
    survey: Arc<Survey>,
) -> FunctionDef {
    function::<Pick, Checked>(CHECK)
        .kind(Kind::Get)
        .access(Level::User, READ)
        .owned::<domain::Entity>()
        .handler(move |call: Call<Pick>| {
            let running = running.clone();
            let signing = Arc::clone(&signing);
            let survey = Arc::clone(&survey);
            async move {
                let row = domains::held(&call, &call.params().id).await?;
                let _turn = running.claim(&row.id)?;
                let standing = call
                    .require::<dyn ServerAddresses>()?
                    .list(call.db())
                    .await?;
                let keys = key::standing(call.db(), &row.id).await?;
                let own = keys.first();
                let key = own.map(records::of);
                let state = signing.state().await;
                let state = state.as_deref();
                let signs = Signs::of(state, signing.seen().signs_for(&row.id), &row.name, key);
                let is_unsigned = key.is_none() || signs == Signs::No;
                let is_unfinished =
                    is_unsigned && survey.standing(&call).await == Standing::Unfinished;
                let setup = is_unfinished.then_some(SETUP);
                let expected = Expected {
                    key,
                    is_signing: own.is_some_and(|key| key.state == STATE_SIGNING),
                    signs,
                    setup,
                    zone_is_here: domains::holds_zone(&call, &row).await,
                    hostname: state
                        .and_then(|state| state.hostname.as_deref())
                        .filter(|name| !name.is_empty()),
                };
                let dns = Resolver::system(LIMIT)?;
                let server = Server::of(&standing);
                let mut rows = examine(&dns, &row.name, &server, &expected).await;
                if dns.asks_itself(&standing) {
                    let zone_is_here = domains::zone_is_here(&call, &row).await?;
                    doubt_own_answers(&mut rows, zone_is_here);
                }
                Ok(Checked { rows })
            }
        })
}

async fn examine(
    dns: &dyn Dns,
    domain: &str,
    server: &Server,
    expected: &Expected<'_>,
) -> Vec<Finding> {
    let policy = records::dmarc_host(domain);
    let (mx, spf, dkim, policies, ptr) = tokio::join!(
        mx(dns, domain, server),
        spf(dns, domain, server),
        dkim(dns, domain, expected),
        dns.txt(&policy, is_dmarc),
        ptr(dns, server, expected.hostname),
    );
    let signs = match dkim.status {
        Status::Ok => Some(true),
        Status::Warning | Status::Error => Some(false),
        Status::Unknown => None,
    };
    vec![mx, spf, dkim, dmarc(policies, signs), ptr]
}

fn doubt_own_answers(rows: &mut [Finding], zone_is_here: bool) {
    for row in rows {
        if row.status == Status::Ok && (zone_is_here || row.record == PTR) {
            row.status = Status::Unknown;
            ASKED_ITSELF.clone_into(&mut row.key);
            row.params.clear();
        }
    }
}

struct Reach {
    all_here: bool,
    any_here: bool,
    elsewhere: bool,
    unsure: bool,
    addresses: Vec<String>,
}

async fn reach(
    dns: &dyn Dns,
    exchanges: &[(u16, String)],
    server: &Server,
) -> std::result::Result<Reach, Unanswered> {
    if exchanges.len() > MX_MAX {
        return Err(Unanswered);
    }
    let mut reach = Reach {
        all_here: true,
        any_here: false,
        elsewhere: false,
        unsure: false,
        addresses: Vec::new(),
    };
    for (_, host) in exchanges {
        let mut addresses = dns.addresses(host, Family::V4).await?;
        addresses.extend(dns.addresses(host, Family::V6).await?);
        let here = addresses
            .iter()
            .any(|address| server.public.contains(address));
        reach.all_here &= here;
        reach.any_here |= here;
        for address in addresses {
            if !server.public.contains(&address) {
                if server.hidden_v4 && address.is_ipv4() {
                    reach.unsure = true;
                } else {
                    reach.elsewhere = true;
                }
            }
            if !net::is_inside(address) {
                reach.addresses.push(address.to_string());
            }
        }
    }
    Ok(reach)
}

async fn mx(dns: &dyn Dns, domain: &str, server: &Server) -> Finding {
    let row = |status, key: &str| {
        Finding::new("mx", status, key).expected(format!("{MX_PRIORITY} {domain}"))
    };
    let Ok(mut exchanges) = dns.mx(domain).await else {
        return row(Status::Unknown, UNANSWERED);
    };
    if exchanges.is_empty() {
        return row(Status::Error, "hosting.mail.check.mx.missing");
    }
    exchanges.sort();
    let listed: Vec<String> = exchanges
        .iter()
        .map(|(preference, host)| format!("{preference} {host}"))
        .collect();
    let listed = listed.join(", ");
    if server.public.is_empty() {
        return row(Status::Unknown, ADDRESS_UNKNOWN).found(&listed);
    }
    let first = exchanges[0].0;
    let (preferred, backups) =
        exchanges.split_at(exchanges.partition_point(|(preference, _)| *preference == first));
    let hosts: Vec<&str> = preferred.iter().map(|(_, host)| host.as_str()).collect();
    let hosts = hosts.join(", ");
    let Ok(direct) = reach(dns, preferred, server).await else {
        return row(Status::Unknown, UNANSWERED).found(&listed);
    };
    let found = if direct.addresses.is_empty() {
        listed
    } else {
        format!("{listed} ({})", direct.addresses.join(", "))
    };
    let answer = |status, key: &str| row(status, key).param("host", &hosts).found(&found);
    if direct.any_here {
        if direct.elsewhere || (!direct.all_here && !direct.unsure) {
            answer(Status::Warning, "hosting.mail.check.mx.mixed")
        } else if direct.unsure {
            answer(Status::Unknown, ADDRESS_UNKNOWN)
        } else {
            answer(Status::Ok, "hosting.mail.check.mx.ok")
        }
    } else if direct.unsure {
        answer(Status::Unknown, ADDRESS_UNKNOWN)
    } else {
        match reach(dns, backups, server).await {
            Ok(backup) if backup.any_here => {
                answer(Status::Warning, "hosting.mail.check.mx.backup")
            }
            Ok(_) => answer(Status::Error, "hosting.mail.check.mx.elsewhere"),
            Err(Unanswered) => answer(Status::Unknown, UNANSWERED),
        }
    }
}

async fn spf(dns: &dyn Dns, domain: &str, server: &Server) -> Finding {
    let row =
        |status, key: &str| Finding::new("spf", status, key).expected(records::spf(&server.public));
    let Ok(published) = dns.txt(domain, is_spf).await else {
        return row(Status::Unknown, UNANSWERED);
    };
    let record = match published.as_slice() {
        [] => return row(Status::Error, "hosting.mail.check.spf.missing"),
        [record] => record.as_str(),
        several => {
            return row(Status::Error, "hosting.mail.check.spf.several")
                .param("count", several.len())
                .found(&several.join(" | "));
        }
    };
    let answer = |status, key: &str| row(status, key).found(record);
    if server.public.is_empty() {
        return answer(Status::Unknown, ADDRESS_UNKNOWN);
    }
    let mut refused = Vec::new();
    let mut stopped = None;
    for &address in &server.public {
        match verdict(dns, domain, record, address).await {
            Ok(Qualifier::Pass) => {}
            Ok(_) => refused.push(address),
            Err(stop @ (Stop::Broken | Stop::TooMany | Stop::Void)) => {
                return answer(Status::Error, stop.key());
            }
            Err(stop) => {
                stopped.get_or_insert(stop);
            }
        }
    }
    if !refused.is_empty() {
        let addresses: Vec<String> = refused.iter().map(ToString::to_string).collect();
        let add: Vec<String> = refused.into_iter().map(records::sender).collect();
        return answer(Status::Error, "hosting.mail.check.spf.refused")
            .param("addresses", addresses.join(", "))
            .uncut("add", add.join(" "));
    }
    match stopped {
        Some(stop) => answer(Status::Unknown, stop.key()),
        None if server.hidden_v4 => answer(Status::Unknown, ADDRESS_UNKNOWN),
        None => answer(Status::Ok, "hosting.mail.check.spf.ok"),
    }
}

fn is_spf(text: &str) -> bool {
    text.split(' ')
        .next()
        .is_some_and(|tag| tag.eq_ignore_ascii_case("v=spf1"))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Qualifier {
    Pass,
    Fail,
    SoftFail,
    Neutral,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stop {
    Broken,
    TooMany,
    Void,
    Unanswered,
    Unchecked,
}

impl Stop {
    fn key(self) -> &'static str {
        match self {
            Self::Broken => "hosting.mail.check.spf.broken",
            Self::TooMany => "hosting.mail.check.spf.too_many",
            Self::Void => "hosting.mail.check.spf.void",
            Self::Unanswered => UNANSWERED,
            Self::Unchecked => "hosting.mail.check.spf.unchecked",
        }
    }
}

impl From<Unanswered> for Stop {
    fn from(_: Unanswered) -> Self {
        Self::Unanswered
    }
}

enum Mechanism {
    All,
    Include(String),
    Host {
        spec: Option<String>,
        v4: u8,
        v6: u8,
    },
    Exchange {
        spec: Option<String>,
        v4: u8,
        v6: u8,
    },
    Network(IpAddr, u8),
    Unchecked,
}

struct Policy {
    directives: Vec<(Qualifier, Mechanism)>,
    redirect: Option<String>,
}

fn parse(record: &str) -> Option<Policy> {
    let mut policy = Policy {
        directives: Vec::new(),
        redirect: None,
    };
    for term in record.split(' ').skip(1).filter(|term| !term.is_empty()) {
        match modifier(term) {
            Some((name, value)) => {
                if name.eq_ignore_ascii_case("redirect")
                    && policy.redirect.replace(value.to_owned()).is_some()
                {
                    return None;
                }
            }
            None => policy.directives.push(directive(term)?),
        }
    }
    Some(policy)
}

fn modifier(term: &str) -> Option<(&str, &str)> {
    let (name, value) = term.split_once('=')?;
    let mut bytes = name.bytes();
    let named = bytes
        .next()
        .is_some_and(|first| first.is_ascii_alphabetic())
        && bytes.all(|byte| byte.is_ascii_alphanumeric() || b"-_.".contains(&byte));
    named.then_some((name, value))
}

fn directive(term: &str) -> Option<(Qualifier, Mechanism)> {
    let (qualifier, rest) = match term.as_bytes().first()? {
        b'+' => (Qualifier::Pass, &term[1..]),
        b'-' => (Qualifier::Fail, &term[1..]),
        b'~' => (Qualifier::SoftFail, &term[1..]),
        b'?' => (Qualifier::Neutral, &term[1..]),
        _ => (Qualifier::Pass, term),
    };
    let (name, tail) = rest.split_at(rest.find([':', '/']).unwrap_or(rest.len()));
    let macros = tail.contains('%');
    let mechanism = match name.to_ascii_lowercase().as_str() {
        "all" if tail.is_empty() => Mechanism::All,
        "exists" if tail.starts_with(':') => Mechanism::Unchecked,
        "ptr" if tail.is_empty() || tail.starts_with(':') => Mechanism::Unchecked,
        "include" | "a" | "mx" if macros => Mechanism::Unchecked,
        "include" => Mechanism::Include(tail.strip_prefix(':')?.to_owned()),
        "a" => {
            let (spec, v4, v6) = sized(tail)?;
            Mechanism::Host { spec, v4, v6 }
        }
        "mx" => {
            let (spec, v4, v6) = sized(tail)?;
            Mechanism::Exchange { spec, v4, v6 }
        }
        "ip4" => network(tail.strip_prefix(':')?, 32)?,
        "ip6" => network(tail.strip_prefix(':')?, 128)?,
        _ => return None,
    };
    Some((qualifier, mechanism))
}

fn sized(tail: &str) -> Option<(Option<String>, u8, u8)> {
    let (tail, v6) = match tail.split_once("//") {
        Some((tail, length)) => (tail, prefix(length, 128)?),
        None => (tail, 128),
    };
    let (spec, v4) = match tail.split_once('/') {
        Some((spec, length)) => (spec, prefix(length, 32)?),
        None => (tail, 32),
    };
    let spec = match spec {
        "" => None,
        spec => Some(
            spec.strip_prefix(':')
                .filter(|spec| !spec.is_empty())?
                .to_owned(),
        ),
    };
    Some((spec, v4, v6))
}

fn network(spec: &str, bits: u8) -> Option<Mechanism> {
    let (address, length) = match spec.split_once('/') {
        Some((address, length)) => (address, prefix(length, bits)?),
        None => (spec, bits),
    };
    let address: IpAddr = address.parse().ok()?;
    (address.is_ipv4() == (bits == 32)).then_some(Mechanism::Network(address, length))
}

fn prefix(text: &str, max: u8) -> Option<u8> {
    text.bytes()
        .all(|byte| byte.is_ascii_digit())
        .then(|| text.parse::<u8>().ok())
        .flatten()
        .filter(|length| *length <= max)
}

fn within(address: IpAddr, network: IpAddr, v4: u8, v6: u8) -> bool {
    match (address, network) {
        (IpAddr::V4(address), IpAddr::V4(network)) => {
            let mask = u32::MAX.checked_shl(32 - u32::from(v4)).unwrap_or_default();
            address.to_bits() & mask == network.to_bits() & mask
        }
        (IpAddr::V6(address), IpAddr::V6(network)) => {
            let mask = u128::MAX
                .checked_shl(128 - u32::from(v6))
                .unwrap_or_default();
            address.to_bits() & mask == network.to_bits() & mask
        }
        _ => false,
    }
}

fn target(spec: &str) -> std::result::Result<String, Stop> {
    if spec.contains('%') {
        return Err(Stop::Unchecked);
    }
    let name = spec.strip_suffix('.').unwrap_or(spec);
    let sound = name.len() <= 253
        && name.split('.').all(|label| {
            (1..=63).contains(&label.len())
                && label
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
        });
    if sound {
        Ok(name.to_ascii_lowercase())
    } else {
        Err(Stop::Broken)
    }
}

struct Walk<'a> {
    dns: &'a dyn Dns,
    client: IpAddr,
    lookups: u32,
    voids: u32,
}

impl Walk<'_> {
    fn count(&mut self) -> std::result::Result<(), Stop> {
        self.lookups += 1;
        if self.lookups > SPF_LOOKUPS_MAX {
            Err(Stop::TooMany)
        } else {
            Ok(())
        }
    }

    fn count_void<T>(&mut self, found: &[T]) -> std::result::Result<(), Stop> {
        self.voids += u32::from(found.is_empty());
        if self.voids > SPF_VOIDS_MAX {
            Err(Stop::Void)
        } else {
            Ok(())
        }
    }

    async fn published(&self, domain: &str) -> std::result::Result<Policy, Stop> {
        match self.dns.txt(domain, is_spf).await?.as_slice() {
            [record] => parse(record).ok_or(Stop::Broken),
            _ => Err(Stop::Broken),
        }
    }

    async fn addresses(&self, host: &str) -> std::result::Result<Vec<IpAddr>, Stop> {
        Ok(self.dns.addresses(host, Family::of(self.client)).await?)
    }

    fn reached(&self, addresses: Vec<IpAddr>, v4: u8, v6: u8) -> bool {
        addresses
            .into_iter()
            .any(|address| within(self.client, address, v4, v6))
    }

    fn follow<'b>(
        &'b mut self,
        domain: &'b str,
        policy: Policy,
    ) -> BoxFuture<'b, std::result::Result<Qualifier, Stop>> {
        Box::pin(async move {
            let own = |spec: Option<String>| match spec {
                Some(spec) => target(&spec),
                None => Ok(domain.to_owned()),
            };
            for (qualifier, mechanism) in policy.directives {
                let matched = match mechanism {
                    Mechanism::All => true,
                    Mechanism::Network(network, length) => {
                        within(self.client, network, length, length)
                    }
                    Mechanism::Include(spec) => {
                        self.count()?;
                        let name = target(&spec)?;
                        let included = self.published(&name).await?;
                        self.follow(&name, included).await? == Qualifier::Pass
                    }
                    Mechanism::Host { spec, v4, v6 } => {
                        self.count()?;
                        let addresses = self.addresses(&own(spec)?).await?;
                        self.count_void(&addresses)?;
                        self.reached(addresses, v4, v6)
                    }
                    Mechanism::Exchange { spec, v4, v6 } => {
                        self.count()?;
                        let exchanges = self.dns.mx(&own(spec)?).await?;
                        self.count_void(&exchanges)?;
                        if exchanges.len() > MX_MAX {
                            return Err(Stop::Broken);
                        }
                        let mut matched = false;
                        for (_, host) in &exchanges {
                            if self.reached(self.addresses(host).await?, v4, v6) {
                                matched = true;
                                break;
                            }
                        }
                        matched
                    }
                    Mechanism::Unchecked => return Err(Stop::Unchecked),
                };
                if matched {
                    return Ok(qualifier);
                }
            }
            let Some(spec) = policy.redirect else {
                return Ok(Qualifier::Neutral);
            };
            self.count()?;
            let name = target(&spec)?;
            let redirected = self.published(&name).await?;
            self.follow(&name, redirected).await
        })
    }
}

async fn verdict(
    dns: &dyn Dns,
    domain: &str,
    record: &str,
    client: IpAddr,
) -> std::result::Result<Qualifier, Stop> {
    let policy = parse(record).ok_or(Stop::Broken)?;
    let mut walk = Walk {
        dns,
        client,
        lookups: 0,
        voids: 0,
    };
    walk.follow(domain, policy).await
}

async fn dkim(dns: &dyn Dns, domain: &str, expected: &Expected<'_>) -> Finding {
    if expected.signs == Signs::Filtered {
        return Finding::new(DKIM, Status::Unknown, "hosting.mail.check.dkim.own_filter");
    }
    if let Some(setup) = expected.setup {
        let status = if expected.is_signing {
            Status::Error
        } else {
            Status::Warning
        };
        return Finding::new(DKIM, status, setup);
    }
    let Some((selector, public)) = expected.key else {
        return Finding::new(DKIM, Status::Warning, "hosting.mail.check.dkim.no_key");
    };
    let record = records::signature((selector, public)).value;
    let row = |status, key: &str| Finding::new(DKIM, status, key).expected(record.clone());
    let published = dns
        .txt(&records::key_host(domain, selector), |_| true)
        .await;
    let is_unsigned = match expected.signs {
        Signs::No => Some("hosting.mail.check.dkim.signer_down"),
        Signs::LeftOut => Some("hosting.mail.check.dkim.left_out"),
        Signs::Yes | Signs::Filtered | Signs::Unknown => None,
    }
    .filter(|_| expected.is_signing || expected.signs == Signs::No);
    match (published, is_unsigned) {
        (Ok(found), _) if found.is_empty() => row(
            Status::Error,
            if expected.zone_is_here {
                "hosting.mail.check.dkim.missing_here"
            } else {
                "hosting.mail.check.dkim.missing"
            },
        ),
        (Ok(found), _) if !records::holds(&found, public) => {
            row(Status::Error, "hosting.mail.check.dkim.wrong").found(&found.join(" | "))
        }
        (_, Some(why)) => row(Status::Error, why),
        (Err(Unanswered), None) => row(Status::Unknown, UNANSWERED),
        (Ok(_), None) if !expected.is_signing => {
            row(Status::Warning, "hosting.mail.check.dkim.waiting")
        }
        (Ok(_), None) if expected.signs != Signs::Yes => {
            row(Status::Unknown, "hosting.mail.check.dkim.unknown")
        }
        (Ok(found), None) => row(Status::Ok, "hosting.mail.check.dkim.ok")
            .param("selector", selector)
            .found(&found.join(" | ")),
    }
}

fn dmarc(published: Answer<String>, signs: Option<bool>) -> Finding {
    let row =
        |status, key: &str| Finding::new("dmarc", status, key).expected(records::DMARC.to_owned());
    let Ok(published) = published else {
        return row(Status::Unknown, UNANSWERED);
    };
    match published.as_slice() {
        [] => row(Status::Error, "hosting.mail.check.dmarc.missing"),
        [record] => match requested(record) {
            None => row(Status::Error, "hosting.mail.check.dmarc.broken"),
            Some(policy) if policy != "none" && signs == Some(false) => {
                row(Status::Warning, "hosting.mail.check.dmarc.strict").param("policy", policy)
            }
            Some(policy) => row(
                if policy != "none" && signs.is_none() {
                    Status::Unknown
                } else {
                    Status::Ok
                },
                match policy {
                    "reject" => "hosting.mail.check.dmarc.reject",
                    "quarantine" => "hosting.mail.check.dmarc.quarantine",
                    _ => "hosting.mail.check.dmarc.none",
                },
            ),
        }
        .found(record),
        several => row(Status::Error, "hosting.mail.check.dmarc.several")
            .param("count", several.len())
            .found(&several.join(" | ")),
    }
}

fn is_dmarc(text: &str) -> bool {
    text.split(';').next().and_then(tag) == Some(("v", "DMARC1"))
}

fn tag(part: &str) -> Option<(&str, &str)> {
    part.split_once('=')
        .map(|(name, value)| (name.trim(), value.trim()))
}

fn requested(record: &str) -> Option<&'static str> {
    let (_, value) = record
        .split(';')
        .skip(1)
        .filter_map(tag)
        .find(|(name, _)| name.eq_ignore_ascii_case("p"))?;
    ["none", "quarantine", "reject"]
        .into_iter()
        .find(|policy| value.eq_ignore_ascii_case(policy))
}

async fn leads_back(
    dns: &dyn Dns,
    names: &[&str],
    address: IpAddr,
) -> std::result::Result<bool, Unanswered> {
    let mut silent = names.len() > PTR_MAX;
    for name in names.iter().take(PTR_MAX) {
        match dns.addresses(name, Family::of(address)).await {
            Ok(found) if found.contains(&address) => return Ok(true),
            Ok(_) => {}
            Err(Unanswered) => silent = true,
        }
    }
    if silent { Err(Unanswered) } else { Ok(false) }
}

async fn ptr(dns: &dyn Dns, server: &Server, hostname: Option<&str>) -> Finding {
    let row =
        |status, key: &str| Finding::new(PTR, status, key).expected(hostname.map(str::to_owned));
    if server.public.is_empty() {
        return row(Status::Unknown, ADDRESS_UNKNOWN);
    }
    let mut seen = Vec::new();
    let mut wrong = None;
    let mut silent = false;
    for &address in &server.public {
        let Ok(names) = dns.names(address).await else {
            silent = true;
            continue;
        };
        let Some(first) = names.first() else {
            wrong.get_or_insert_with(|| {
                row(Status::Error, "hosting.mail.check.ptr.missing").param("address", address)
            });
            continue;
        };
        seen.push(format!("{address} {}", names.join(" ")));
        let own: Vec<&str> = names
            .iter()
            .map(String::as_str)
            .filter(|name| hostname.is_none_or(|hostname| same_name(name, hostname)))
            .collect();
        if let (Some(hostname), []) = (hostname, own.as_slice()) {
            wrong.get_or_insert_with(|| {
                row(Status::Error, "hosting.mail.check.ptr.other")
                    .param("address", address)
                    .param("name", first)
                    .param("host", hostname)
            });
            continue;
        }
        match leads_back(dns, &own, address).await {
            Ok(true) => {}
            Ok(false) => {
                wrong.get_or_insert_with(|| {
                    row(Status::Error, "hosting.mail.check.ptr.mismatch")
                        .param("address", address)
                        .param("name", own.first().unwrap_or(&first.as_str()))
                });
            }
            Err(Unanswered) => silent = true,
        }
    }
    let answer = match wrong {
        Some(wrong) => wrong,
        None if silent => row(Status::Unknown, UNANSWERED),
        None if server.hidden_v4 => row(Status::Unknown, ADDRESS_UNKNOWN),
        None if hostname.is_none() => row(Status::Unknown, "hosting.mail.check.ptr.unknown"),
        None => row(Status::Ok, "hosting.mail.check.ptr.ok"),
    };
    if seen.is_empty() {
        answer
    } else {
        answer.found(&seen.join(", "))
    }
}

fn same_name(one: &str, other: &str) -> bool {
    let bare = |name: &str| name.strip_suffix('.').unwrap_or(name).to_ascii_lowercase();
    bare(one) == bare(other)
}

fn shown(text: &str) -> String {
    text.chars()
        .take(SHOWN_MAX)
        .map(|one| if one.is_control() { ' ' } else { one })
        .collect()
}

#[cfg(test)]
mod tests {
    use keel::types::ErrorCode;

    use super::*;
    use crate::lookup_dns::Wanted;
    use crate::ops::HeldKey;
    use crate::wiring::Doubt;

    type Entry = (&'static str, &'static str, &'static str);

    const SILENT: &str = "?";
    const GOOD: [Entry; 9] = [
        ("example.org", "MX", "10 example.org"),
        ("example.org", "A", "192.0.2.10"),
        ("example.org", "AAAA", "2001:db8::10"),
        ("example.org", "TXT", "v=spf1 mx -all"),
        ("_dmarc.example.org", "TXT", "v=DMARC1; p=none"),
        ("192.0.2.10", "PTR", "mail.example.org"),
        ("2001:db8::10", "PTR", "mail.example.org"),
        ("mail.example.org", "A", "192.0.2.10"),
        ("mail.example.org", "AAAA", "2001:db8::10"),
    ];

    struct Fake(Vec<Entry>);

    impl Fake {
        fn but(changed: &[Entry]) -> Self {
            let mut entries: Vec<Entry> = GOOD
                .into_iter()
                .filter(|(name, kind, _)| {
                    !changed
                        .iter()
                        .any(|other| other.0 == *name && other.1 == *kind)
                })
                .collect();
            entries.extend(changed.iter().filter(|entry| !entry.2.is_empty()));
            Self(entries)
        }

        fn values(&self, name: &str, kind: &str) -> Answer<&'static str> {
            let values: Vec<&'static str> = self
                .0
                .iter()
                .filter(|entry| entry.0 == name && entry.1 == kind)
                .map(|entry| entry.2)
                .collect();
            if values.contains(&SILENT) {
                Err(Unanswered)
            } else {
                Ok(values)
            }
        }
    }

    #[async_trait]
    impl Dns for Fake {
        async fn mx(&self, name: &str) -> Answer<(u16, String)> {
            Ok(self
                .values(name, "MX")?
                .into_iter()
                .filter_map(|value| value.split_once(' '))
                .filter_map(|(preference, host)| Some((preference.parse().ok()?, host.to_owned())))
                .collect())
        }

        async fn txt(&self, name: &str, wanted: Wanted) -> Answer<String> {
            Ok(self
                .values(name, "TXT")?
                .into_iter()
                .filter(|text| wanted(text))
                .map(str::to_owned)
                .collect())
        }

        async fn addresses(&self, name: &str, family: Family) -> Answer<IpAddr> {
            let kind = match family {
                Family::V4 => "A",
                Family::V6 => "AAAA",
            };
            Ok(self
                .values(name, kind)?
                .into_iter()
                .filter_map(|value| value.parse().ok())
                .collect())
        }

        async fn names(&self, address: IpAddr) -> Answer<String> {
            Ok(self
                .values(&address.to_string(), "PTR")?
                .into_iter()
                .map(str::to_owned)
                .collect())
        }
    }

    fn server(addresses: &[(&str, Option<&str>)]) -> Server {
        let standing: Vec<ServerAddress> = addresses
            .iter()
            .map(|(address, outside)| ServerAddress {
                address: address.parse().expect("an address"),
                interface: "eth0".to_owned(),
                outside: outside.map(|outside| outside.parse().expect("an address")),
                is_main: false,
            })
            .collect();
        Server::of(&standing)
    }

    async fn answered(
        changed: &[Entry],
        server: &Server,
        expected: &Expected<'_>,
        record: &str,
    ) -> (Status, String) {
        let rows = examine(&Fake::but(changed), "example.org", server, expected).await;
        let row = rows
            .into_iter()
            .find(|row| row.record == record)
            .expect("a row of the record");
        let key = row.key.replace("hosting.mail.check.", "");
        (row.status, key)
    }

    #[keel::sdk::tokio::test(crate = "keel::sdk::tokio")]
    async fn each_rule_answers_for_its_row() {
        use Status::{Error, Ok, Unknown, Warning};

        const APEX: &str = "example.org";
        const OTHER: &str = "_spf.example.net";
        const POLICY: &str = "_dmarc.example.org";
        const INCLUDE: &str = "v=spf1 include:_spf.example.net -all";
        let public = server(&[("192.0.2.10", None), ("2001:db8::10", None)]);
        let cases: &[(&str, &[Entry], Status, &str)] = &[
            ("mx", &[], Ok, "mx.ok"),
            ("mx", &[(APEX, "MX", "")], Error, "mx.missing"),
            ("mx", &[(APEX, "MX", SILENT)], Unknown, "unanswered"),
            ("mx", &[(APEX, "AAAA", SILENT)], Unknown, "unanswered"),
            (
                "mx",
                &[
                    (APEX, "MX", "10 mx.example.net"),
                    ("mx.example.net", "A", "192.0.2.99"),
                ],
                Error,
                "mx.elsewhere",
            ),
            (
                "mx",
                &[
                    (APEX, "MX", "5 mx.example.net"),
                    (APEX, "MX", "10 example.org"),
                    ("mx.example.net", "A", "192.0.2.99"),
                ],
                Warning,
                "mx.backup",
            ),
            (
                "mx",
                &[(APEX, "MX", "10 example.org"); MX_MAX + 1],
                Unknown,
                "unanswered",
            ),
            (
                "mx",
                &[(APEX, "A", "192.0.2.10"), (APEX, "A", "192.0.2.99")],
                Warning,
                "mx.mixed",
            ),
            ("spf", &[], Ok, "spf.ok"),
            ("spf", &[(APEX, "TXT", "")], Error, "spf.missing"),
            (
                "spf",
                &[
                    (APEX, "TXT", "v=spf1 mx -all"),
                    (APEX, "TXT", "v=spf1 -all"),
                ],
                Error,
                "spf.several",
            ),
            (
                "spf",
                &[(APEX, "TXT", "v=spf1 ip4:192.0.2.10 -all")],
                Error,
                "spf.refused",
            ),
            ("spf", &[(APEX, "TXT", "v=spf1 ~all")], Error, "spf.refused"),
            (
                "spf",
                &[(
                    APEX,
                    "TXT",
                    "v=spf1 ip4:192.0.2.0/24 ip6:2001:db8::/32 -all",
                )],
                Ok,
                "spf.ok",
            ),
            ("spf", &[(APEX, "TXT", "v=spf1 a -all")], Ok, "spf.ok"),
            (
                "spf",
                &[
                    (APEX, "TXT", INCLUDE),
                    (OTHER, "TXT", "v=spf1 a:mail.example.org -all"),
                ],
                Ok,
                "spf.ok",
            ),
            (
                "spf",
                &[
                    (APEX, "TXT", "v=spf1 redirect=_spf.example.net"),
                    (OTHER, "TXT", "v=spf1 mx:example.org -all"),
                ],
                Ok,
                "spf.ok",
            ),
            ("spf", &[(APEX, "TXT", INCLUDE)], Error, "spf.broken"),
            (
                "spf",
                &[(APEX, "TXT", "v=spf1 ipv4:192.0.2.10 -all")],
                Error,
                "spf.broken",
            ),
            (
                "spf",
                &[(APEX, "TXT", "v=spf1 include:example.org -all")],
                Error,
                "spf.too_many",
            ),
            (
                "spf",
                &[(APEX, "TXT", "v=spf1 exists:x.example.net -all")],
                Unknown,
                "spf.unchecked",
            ),
            (
                "spf",
                &[(APEX, "TXT", "v=spf1 include:%{d}.example.net -all")],
                Unknown,
                "spf.unchecked",
            ),
            (
                "spf",
                &[(APEX, "TXT", "v=spf1 mx exists:x.example.net -all")],
                Ok,
                "spf.ok",
            ),
            (
                "spf",
                &[(
                    APEX,
                    "TXT",
                    "v=spf1 a:x.example.net mx:y.example.net mx -all",
                )],
                Ok,
                "spf.ok",
            ),
            (
                "spf",
                &[(
                    APEX,
                    "TXT",
                    "v=spf1 a:x.example.net mx:y.example.net a:z.example.net mx -all",
                )],
                Error,
                "spf.void",
            ),
            (
                "spf",
                &[(APEX, "TXT", "v=spf1 mx\t-all")],
                Error,
                "spf.broken",
            ),
            ("spf", &[(APEX, "TXT", SILENT)], Unknown, "unanswered"),
            (
                "spf",
                &[(APEX, "TXT", INCLUDE), (OTHER, "TXT", SILENT)],
                Unknown,
                "unanswered",
            ),
            ("dkim", &[], Warning, "dkim.no_key"),
            ("dmarc", &[], Ok, "dmarc.none"),
            ("dmarc", &[(POLICY, "TXT", "")], Error, "dmarc.missing"),
            (
                "dmarc",
                &[
                    (POLICY, "TXT", "v=DMARC1; p=none"),
                    (POLICY, "TXT", "v=DMARC1; p=reject"),
                ],
                Error,
                "dmarc.several",
            ),
            (
                "dmarc",
                &[(POLICY, "TXT", "v=DMARC1; p=reject")],
                Warning,
                "dmarc.strict",
            ),
            (
                "dmarc",
                &[(POLICY, "TXT", "v=DMARC1; rua=mailto:a@example.org")],
                Error,
                "dmarc.broken",
            ),
            ("dmarc", &[(POLICY, "TXT", SILENT)], Unknown, "unanswered"),
            ("ptr", &[], Ok, "ptr.ok"),
            ("ptr", &[("2001:db8::10", "PTR", "")], Error, "ptr.missing"),
            (
                "ptr",
                &[("mail.example.org", "A", "192.0.2.99")],
                Error,
                "ptr.mismatch",
            ),
            (
                "ptr",
                &[("192.0.2.10", "PTR", SILENT)],
                Unknown,
                "unanswered",
            ),
            (
                "ptr",
                &[("mail.example.org", "A", SILENT)],
                Unknown,
                "unanswered",
            ),
        ];
        for &(record, changed, status, key) in cases {
            let found = answered(changed, &public, &named(), record).await;
            assert_eq!(found, (status, key.to_owned()), "{record} {changed:?}");
        }
    }

    #[keel::sdk::tokio::test(crate = "keel::sdk::tokio")]
    async fn an_unknown_address_is_never_taken_for_a_good_one() {
        let plain = named();
        let unknown = (Status::Unknown, "address_unknown".to_owned());
        let inside = server(&[("10.0.0.5", None)]);
        let half = server(&[("10.0.0.5", None), ("2001:db8::10", None)]);
        for behind in [&inside, &half] {
            for record in ["mx", "spf", "ptr"] {
                assert_eq!(answered(&[], behind, &plain, record).await, unknown);
            }
        }
        let missing = [("example.org", "TXT", "")];
        let found = answered(&missing, &inside, &plain, "spf").await;
        assert_eq!(found, (Status::Error, "spf.missing".to_owned()));

        let mapped = server(&[
            ("10.0.0.5", Some("192.0.2.10")),
            ("fd00::1", None),
            ("2001:db8::10", None),
        ]);
        for record in ["mx", "spf", "ptr"] {
            let found = answered(&[], &mapped, &plain, record).await;
            assert_eq!(found.0, Status::Ok, "{record}");
        }
    }

    fn named() -> Expected<'static> {
        Expected {
            hostname: Some("mail.example.org"),
            ..Expected::default()
        }
    }

    fn signed() -> Expected<'static> {
        Expected {
            key: Some(("s1", "QUJD")),
            is_signing: true,
            signs: Signs::Yes,
            ..Expected::default()
        }
    }

    #[keel::sdk::tokio::test(crate = "keel::sdk::tokio")]
    async fn a_signature_is_good_only_when_its_record_and_the_signer_both_are() {
        use Status::{Error, Ok, Unknown, Warning};

        const HOST: &str = "s1._domainkey.example.org";
        const OWN: Entry = (HOST, "TXT", "v=DKIM1; k=rsa; p=QUJD");
        const OTHER: Entry = (HOST, "TXT", "v=DKIM1; k=rsa; p=QUJE");
        const SILENCE: Entry = (HOST, "TXT", SILENT);
        let public = server(&[("192.0.2.10", None), ("2001:db8::10", None)]);
        let but = |change: fn(&mut Expected<'static>)| {
            let mut expected = signed();
            change(&mut expected);
            expected
        };
        let own_zone = but(|expected| expected.zone_is_here = true);
        let waiting = but(|expected| expected.is_signing = false);
        let down = but(|expected| expected.signs = Signs::No);
        let waiting_down = but(|expected| {
            expected.is_signing = false;
            expected.signs = Signs::No;
        });
        let left_out = but(|expected| expected.signs = Signs::LeftOut);
        let filtered = but(|expected| expected.signs = Signs::Filtered);
        let unknown = but(|expected| expected.signs = Signs::Unknown);
        let unfinished = but(|expected| {
            expected.is_signing = false;
            expected.signs = Signs::No;
            expected.setup = Some(SETUP);
        });
        for (expected, records, status, key, policy) in [
            (unfinished, vec![], Warning, "dkim.setup", Warning),
            (signed(), vec![OWN], Ok, "dkim.ok", Ok),
            (signed(), vec![], Error, "dkim.missing", Warning),
            (own_zone, vec![], Error, "dkim.missing_here", Warning),
            (signed(), vec![OTHER], Error, "dkim.wrong", Warning),
            (signed(), vec![OWN, OTHER], Error, "dkim.wrong", Warning),
            (signed(), vec![SILENCE], Unknown, "unanswered", Unknown),
            (waiting, vec![OWN], Warning, "dkim.waiting", Warning),
            (down, vec![OWN], Error, "dkim.signer_down", Warning),
            (waiting_down, vec![OWN], Error, "dkim.signer_down", Warning),
            (left_out, vec![OWN], Error, "dkim.left_out", Warning),
            (filtered, vec![OWN], Unknown, "dkim.own_filter", Unknown),
            (unknown, vec![OWN], Unknown, "dkim.unknown", Unknown),
        ] {
            let strict = ("_dmarc.example.org", "TXT", "v=DMARC1; p=reject");
            let records = [records, vec![strict]].concat();
            let found = answered(&records, &public, &expected, "dkim").await;
            assert_eq!(found, (status, key.to_owned()));
            let found = answered(&records, &public, &expected, "dmarc").await;
            let said = if policy == Warning {
                "dmarc.strict"
            } else {
                "dmarc.reject"
            };
            assert_eq!(found, (policy, said.to_owned()), "{key}");
        }
        let dns = Fake::but(&[OTHER]);
        let row = dkim(&dns, "example.org", &signed()).await;
        assert_eq!(row.expected.as_deref(), Some(OWN.2));
        assert_eq!(row.found.as_deref(), Some(OTHER.2));
    }

    #[test]
    fn the_server_signs_when_its_signer_runs_and_holds_this_very_key() {
        let key = Some(("s1", "QUJD"));
        let state = || State {
            running: true,
            listening: true,
            hostname: Some("mail.example.org".to_owned()),
            keys: vec![HeldKey {
                domain: "example.org".to_owned(),
                selector: "s1".to_owned(),
                public_key: Some("QUJD".to_owned()),
            }],
            limited: Vec::new(),
            doubt: None,
        };
        let but = |change: fn(&mut State)| {
            let mut state = state();
            change(&mut state);
            Signs::of(Some(&state), Some(true), "example.org", key)
        };
        let doubted = |reason| {
            let doubt = Doubt {
                reason,
                detail: String::new(),
            };
            let state = State {
                doubt: Some(doubt),
                ..state()
            };
            Signs::of(Some(&state), Some(true), "example.org", key)
        };
        for (is_in_force, signs) in [
            (Some(true), Signs::Yes),
            (Some(false), Signs::LeftOut),
            (None, Signs::Unknown),
        ] {
            let found = Signs::of(Some(&state()), is_in_force, "example.org", key);
            assert_eq!(found, signs, "{is_in_force:?}");
        }
        assert_eq!(but(|state| state.running = false), Signs::No);
        assert_eq!(but(|state| state.listening = false), Signs::No);
        assert_eq!(but(|state| state.keys.clear()), Signs::LeftOut);
        let other = but(|state| state.keys[0].public_key = Some("QUJE".to_owned()));
        assert_eq!(other, Signs::LeftOut);
        assert_eq!(but(|state| state.keys[0].public_key = None), Signs::Unknown);
        assert_eq!(doubted(Reason::OwnFilter), Signs::Filtered);
        assert_eq!(doubted(Reason::Unread), Signs::Unknown);
        for reason in [
            Reason::RulesSkipped,
            Reason::NotWired,
            Reason::OtherService,
            Reason::SenderLine,
        ] {
            assert_eq!(doubted(reason), Signs::No, "{reason:?}");
        }
        let of = |state, domain| Signs::of(state, Some(true), domain, key);
        assert_eq!(of(None, "example.org"), Signs::Unknown);
        assert_eq!(of(Some(&state()), "example.net"), Signs::LeftOut);
    }

    #[keel::sdk::tokio::test(crate = "keel::sdk::tokio")]
    async fn the_reverse_name_is_the_name_mail_is_sent_as() {
        let public = server(&[("192.0.2.10", None)]);
        for (hostname, status, key) in [
            (Some("Mail.example.org."), Status::Ok, "ptr.ok"),
            (Some("mx.example.org"), Status::Error, "ptr.other"),
            (None, Status::Unknown, "ptr.unknown"),
        ] {
            let expected = Expected {
                hostname,
                ..Expected::default()
            };
            let found = answered(&[], &public, &expected, PTR).await;
            assert_eq!(found, (status, key.to_owned()), "{hostname:?}");
        }
    }

    #[keel::sdk::tokio::test(crate = "keel::sdk::tokio")]
    async fn an_answer_of_the_server_to_itself_proves_nothing() {
        let public = server(&[("192.0.2.10", None), ("2001:db8::10", None)]);
        let lost = Fake::but(&[("_dmarc.example.org", "TXT", "")]);
        let kept = ["mx.ok", "spf.ok", "dkim.no_key", "dmarc.missing"];
        let doubted = ["asked_itself", "asked_itself", kept[2], kept[3]];
        for (zone_is_here, first) in [(false, kept), (true, doubted)] {
            let mut rows = examine(&lost, "example.org", &public, &named()).await;
            doubt_own_answers(&mut rows, zone_is_here);
            let keys: Vec<&str> = rows
                .iter()
                .filter_map(|row| row.key.strip_prefix("hosting.mail.check."))
                .collect();
            assert_eq!(keys, [first.as_slice(), &["asked_itself"]].concat());
            assert_eq!(rows[4].status, Status::Unknown);
        }
    }

    #[keel::sdk::tokio::test(crate = "keel::sdk::tokio")]
    async fn every_sender_to_add_is_named_whole() {
        let addresses: Vec<String> = (1..=40).map(|host| format!("2001:db8::1:{host}")).collect();
        let standing: Vec<(&str, Option<&str>)> = addresses
            .iter()
            .map(|address| (address.as_str(), None))
            .collect();
        let dns = Fake::but(&[("example.org", "TXT", "v=spf1 -all")]);
        let row = spf(&dns, "example.org", &server(&standing)).await;
        let senders: Vec<String> = addresses
            .iter()
            .map(|address| format!("ip6:{address}"))
            .collect();
        assert_eq!(row.params["add"], senders.join(" "));
    }

    #[keel::sdk::tokio::test(crate = "keel::sdk::tokio")]
    async fn an_address_inside_the_network_is_not_shown() {
        let public = server(&[("192.0.2.10", None)]);
        let dns = Fake::but(&[
            ("example.org", "A", "10.0.0.7"),
            ("example.org", "A", "192.0.2.10"),
        ]);
        let row = mx(&dns, "example.org", &public).await;
        let found = "10 example.org (192.0.2.10, 2001:db8::10)";
        assert_eq!(row.found.as_deref(), Some(found));
    }

    #[test]
    fn a_domain_is_checked_once_at_a_time() {
        let running = Running::default();
        let turn = running.claim("d1").expect("the first check");
        let second = running.claim("d1").err().expect("a second one is refused");
        assert_eq!(second.code(), ErrorCode::Conflict);
        assert_eq!(second.key(), BUSY);
        assert!(running.claim("d2").is_ok());
        drop(turn);
        assert!(running.claim("d1").is_ok());
    }
}
