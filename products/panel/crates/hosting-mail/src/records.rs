use std::collections::BTreeMap;
use std::net::IpAddr;

use keel::prelude::*;
use keel::sdk::sea_orm::{
    ColumnTrait, ConnectionTrait, DbBackend, EntityTrait, QueryFilter, QueryOrder, Statement,
};
use keel::sdk::{ServerAddress, ServerAddresses};
use keel::types::{ErrorCode, net};
use keel_hosting_web::api::{DnsProvider, Invoke, Placement, SiteZone, ZoneRecord};

use crate::domains::{self, Batch, ZoneSeen};
use crate::{MANAGE, READ, domain, key};

const LIST: &str = "hosting.mail.record.list";
pub(crate) const PUBLISH: &str = "hosting.mail.record.publish";
const NO_KEY: &str = "hosting.mail.record.no_key";
const INTERNAL: &str = "keel.error.internal";
pub(crate) const SERIALISE: &str =
    "SELECT pg_advisory_xact_lock(hashtextextended('hosting_mail:records:' || $1, 0))";
const SAVEPOINT: &str = "SAVEPOINT hosting_mail_record";
const RELEASE: &str = "RELEASE SAVEPOINT hosting_mail_record";
const ROLLBACK: &str = "ROLLBACK TO SAVEPOINT hosting_mail_record";
const APEX: &str = "@";
const DMARC_NAME: &str = "_dmarc";
const DKIM_SUFFIX: &str = "_domainkey";
const TXT: &str = "TXT";
pub(crate) const MX_PRIORITY: u16 = 10;
const SPF_MAX: usize = 3900;
pub(crate) const DMARC: &str = "v=DMARC1; p=none";

pub(crate) type SigningKey<'a> = (&'a str, &'a str);

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "HostingMailPick")]
pub(crate) struct Pick {
    pub(crate) id: Id,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "HostingMailRecord")]
struct Needed {
    name: String,
    #[serde(rename = "type")]
    kind: String,
    value: String,
    priority: Option<u16>,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "HostingMailRecords")]
struct Listed {
    records: Vec<Needed>,
    note: Option<String>,
    zone: Option<String>,
    #[serde(rename = "zoneHidden")]
    zone_hidden: bool,
}

#[derive(Default, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "HostingMailPublished")]
struct Published {
    added: u64,
    same: u64,
    taken: u64,
    full: u64,
    elsewhere: u64,
}

impl Published {
    fn count(&mut self, placement: Option<Placement>) {
        let counted = match placement {
            Some(Placement::Added) => &mut self.added,
            Some(Placement::Same) => &mut self.same,
            Some(Placement::Taken) => &mut self.taken,
            None => &mut self.full,
            Some(Placement::NotOurs) => &mut self.elsewhere,
        };
        *counted += 1;
    }
}

pub(crate) fn public(standing: &[ServerAddress]) -> Vec<IpAddr> {
    let mut public: Vec<IpAddr> = Vec::new();
    for address in standing.iter().map(ServerAddress::for_visitors) {
        if !net::is_inside(address) && !net::is_closed(address) && !public.contains(&address) {
            public.push(address);
        }
    }
    public
}

pub(crate) fn sender(address: IpAddr) -> String {
    match address {
        IpAddr::V4(address) => format!("ip4:{address}"),
        IpAddr::V6(address) => format!("ip6:{address}"),
    }
}

pub(crate) fn spf(public: &[IpAddr]) -> String {
    const END: &str = " -all";
    let mut record = "v=spf1 mx".to_owned();
    for sender in public.iter().copied().map(sender) {
        if record.len() + 1 + sender.len() + END.len() <= SPF_MAX {
            record.push(' ');
            record.push_str(&sender);
        }
    }
    record.push_str(END);
    record
}

pub(crate) fn is_dmarc(record: &ZoneRecord) -> bool {
    record.name == DMARC_NAME
}

pub(crate) fn needed(domain: &str, public: &[IpAddr], keys: &[SigningKey<'_>]) -> Vec<ZoneRecord> {
    let mut records = vec![
        ZoneRecord {
            kind: "MX",
            name: APEX.to_owned(),
            value: domain.to_owned(),
            priority: Some(MX_PRIORITY),
        },
        text(APEX.to_owned(), spf(public)),
    ];
    records.extend(keys.iter().copied().map(signature));
    records.push(text(DMARC_NAME.to_owned(), DMARC.to_owned()));
    records
}

pub(crate) fn signature((selector, public): SigningKey<'_>) -> ZoneRecord {
    text(
        format!("{selector}.{DKIM_SUFFIX}"),
        format!("v=DKIM1; k=rsa; p={public}"),
    )
}

pub(crate) fn key_host(domain: &str, selector: &str) -> String {
    full_name(domain, &format!("{selector}.{DKIM_SUFFIX}"))
}

pub(crate) fn holds(found: &[String], public: &str) -> bool {
    matches!(found, [record] if is_of(record, public))
}

fn is_of(record: &str, public: &str) -> bool {
    let mut named = BTreeMap::new();
    for part in record.split(';').map(str::trim) {
        if part.is_empty() {
            continue;
        }
        let Some((name, value)) = part.split_once('=') else {
            return false;
        };
        let value: String = value.split_whitespace().collect();
        if named.insert(name.trim(), value).is_some() {
            return false;
        }
    }
    named.remove("p").as_deref() == Some(public)
        && named.iter().all(|(name, value)| {
            matches!(
                (*name, value.as_str()),
                ("v", "DKIM1") | ("k", "rsa") | ("t", "s") | ("n", _)
            )
        })
}

pub(crate) fn dmarc_host(domain: &str) -> String {
    full_name(domain, DMARC_NAME)
}

fn text(name: String, value: String) -> ZoneRecord {
    ZoneRecord {
        kind: TXT,
        name,
        value,
        priority: None,
    }
}

fn full_name(domain: &str, name: &str) -> String {
    if name == APEX {
        domain.to_owned()
    } else {
        format!("{name}.{domain}")
    }
}

pub(crate) async fn place_within_limit(
    tx: &Db,
    dns: &dyn DnsProvider,
    invoke: &Invoke<'_>,
    zone: &SiteZone,
    record: &ZoneRecord,
) -> Result<Option<Placement>> {
    tx.execute_unprepared(SAVEPOINT).await?;
    match dns.place(invoke, zone, std::slice::from_ref(record)).await {
        Ok(placed) => {
            tx.execute_unprepared(RELEASE).await?;
            let placement = placed.first().copied();
            placement
                .map(Some)
                .ok_or_else(|| KeelError::internal(INTERNAL))
        }
        Err(error) if error.code() == ErrorCode::LimitExceeded => {
            tx.execute_unprepared(ROLLBACK).await?;
            tracing::info!(
                domain = %zone.name,
                kind = record.kind,
                record = %record.name,
                "the zone is at its limit of records, the record was not placed"
            );
            Ok(None)
        }
        Err(error) => Err(error),
    }
}

pub(crate) fn is_there(placement: Option<Placement>) -> bool {
    matches!(placement, Some(Placement::Added | Placement::Same))
}

pub(crate) fn of(key: &key::Model) -> SigningKey<'_> {
    (&key.selector, &key.public_key)
}

fn signing(keys: &[key::Model]) -> Vec<SigningKey<'_>> {
    keys.iter().map(of).collect()
}

fn listed(domain: &str, public: &[IpAddr], keys: &[SigningKey<'_>]) -> Listed {
    let note = keys.is_empty().then(|| NO_KEY.to_owned());
    let records = needed(domain, public, keys)
        .into_iter()
        .map(|record| Needed {
            name: full_name(domain, &record.name),
            kind: record.kind.to_owned(),
            value: record.value,
            priority: record.priority,
        })
        .collect();
    Listed {
        records,
        note,
        zone: None,
        zone_hidden: false,
    }
}

pub(crate) fn list() -> FunctionDef {
    function::<Pick, Listed>(LIST)
        .kind(Kind::Get)
        .access(Level::User, READ)
        .owned::<domain::Entity>()
        .handler(|call: Call<Pick>| async move {
            let row = domains::held(&call, &call.params().id).await?;
            let addresses = call.require::<dyn ServerAddresses>()?;
            let public = public(&addresses.list(call.db()).await?);
            let keys = key::standing(call.db(), &row.id).await?;
            let (zone, zone_hidden) = match domains::zone_held(&call, &row).await? {
                ZoneSeen::Here(id) => (Some(id), false),
                ZoneSeen::Elsewhere => (None, false),
                ZoneSeen::Hidden => (None, true),
            };
            Ok(Listed {
                zone,
                zone_hidden,
                ..listed(&row.name, &public, &signing(&keys))
            })
        })
}

pub(crate) fn publish() -> FunctionDef {
    function::<Batch, Published>(PUBLISH)
        .kind(Kind::Action)
        .access(Level::User, MANAGE)
        .key("ids")
        .owned::<domain::Entity>()
        .handler(|call: Call<Batch>| async move {
            let ids: Vec<String> = call.params().ids.iter().map(ToString::to_string).collect();
            let tx = call.tx()?;
            let rows = call
                .account_scope()
                .apply(domain::Entity::find())
                .filter(domain::Column::Id.is_in(ids))
                .order_by_asc(domain::Column::Id)
                .all(tx)
                .await?;
            let addresses = call.require::<dyn ServerAddresses>()?;
            let public = public(&addresses.list(tx).await?);
            let dns = call.require::<dyn DnsProvider>()?;
            let invoke = |func: &str, params: Value| call.invoke(func, params);
            let now = call.require::<dyn Clock>()?.now();
            let mut published = Published::default();
            for row in rows {
                let zone = domains::site_zone(&call, &row)?;
                tx.execute(Statement::from_sql_and_values(
                    DbBackend::Postgres,
                    SERIALISE,
                    [row.id.as_str().into()],
                ))
                .await?;
                let keys = key::standing(tx, &row.id).await?;
                for record in needed(&row.name, &public, &signing(&keys)) {
                    let placement =
                        place_within_limit(tx, dns.as_ref(), &invoke, &zone, &record).await?;
                    if is_there(placement)
                        && let Some(key) = keys.iter().find(|key| record == signature(of(key)))
                    {
                        key::published(tx, &key.id, now).await?;
                    }
                    published.count(placement);
                }
            }
            Ok(published)
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_domain_needs_mx_spf_and_dmarc_and_its_key_once_it_has_one() {
        let public: Vec<IpAddr> = ["192.0.2.10", "2001:db8::10"]
            .map(|address| address.parse().expect("an address"))
            .into();
        let plain = listed("example.org", &public, &[]);
        assert_eq!(plain.note.as_deref(), Some(NO_KEY));
        let shown: Vec<String> = plain
            .records
            .iter()
            .map(|record| format!("{} {} {}", record.name, record.kind, record.value))
            .collect();
        assert_eq!(
            shown,
            [
                "example.org MX example.org",
                "example.org TXT v=spf1 mx ip4:192.0.2.10 ip6:2001:db8::10 -all",
                "_dmarc.example.org TXT v=DMARC1; p=none",
            ]
        );
        let signed = listed("example.org", &[], &[("s1", "QUJD")]);
        assert_eq!(signed.note, None);
        assert_eq!(signed.records[1].value, "v=spf1 mx -all");
        assert_eq!(signed.records[2].name, "s1._domainkey.example.org");
        assert_eq!(signed.records[2].value, "v=DKIM1; k=rsa; p=QUJD");
    }

    #[test]
    fn a_record_holds_a_key_when_it_is_alone_and_says_nothing_else() {
        let own = signature(("s1", "QUJD")).value;
        for (found, expected) in [
            (vec![own.as_str()], true),
            (vec!["k=rsa; p=QU JD"], true),
            (vec!["v=DKIM1; k=rsa; n=made by hand; t=s; p=QUJD;"], true),
            (vec![], false),
            (vec![own.as_str(), own.as_str()], false),
            (vec![own.as_str(), "another text"], false),
            (vec!["v=DKIM1; k=rsa; p=QUJE"], false),
            (vec!["v=DKIM1; k=rsa; p="], false),
            (vec!["v=DKIM1; k=rsa"], false),
            (vec!["v=DKIM1; k=ed25519; p=QUJD"], false),
            (vec!["v=DKIM1; t=y; p=QUJD"], false),
            (vec!["v=DKIM1; p=QUJE; p=QUJD"], false),
            (vec!["v=DKIM1; p=QUJD; and more"], false),
        ] {
            let found: Vec<String> = found.into_iter().map(str::to_owned).collect();
            assert_eq!(holds(&found, "QUJD"), expected, "{found:?}");
        }
        assert_eq!(key_host("example.org", "s1"), "s1._domainkey.example.org");
    }
}
