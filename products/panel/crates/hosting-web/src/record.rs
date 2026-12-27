use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use keel::prelude::*;
use keel::types::Check;

use crate::api::{DnsProvider, HeldZone, Placed};
use crate::functions::{named_holder, zone_of, zones};

const NO_ZONE: &str = "hosting.site.error.no_zone";
const RECORD_TAKEN: &str = "hosting.site.error.record_taken";
const DELEGATED: &str = "hosting.site.error.delegated";
const ZONE_AND_ADDRESS: &str = "hosting.site.error.zone_and_address";
const DOMAIN: &str = "domain";
const DNS_ZONE: &str = "dnsZone";

pub(crate) struct Record {
    zone: HeldZone,
    addresses: Vec<IpAddr>,
}

pub(crate) fn addresses(
    ip: Option<&str>,
    ip6: Option<&str>,
    new_zone: bool,
) -> Result<Vec<IpAddr>> {
    if new_zone && (ip.is_some() || ip6.is_some()) {
        return Err(KeelError::validation(ZONE_AND_ADDRESS).field(DNS_ZONE));
    }
    let ip = ip
        .map(|text| {
            text.parse::<Ipv4Addr>()
                .map_err(|_| refused(Check::Ipv4, "ip", text))
        })
        .transpose()?;
    let ip6 = ip6
        .map(|text| {
            text.parse::<Ipv6Addr>()
                .map_err(|_| refused(Check::Ipv6, "ip6", text))
        })
        .transpose()?;
    Ok(ip
        .map(IpAddr::from)
        .into_iter()
        .chain(ip6.map(IpAddr::from))
        .collect())
}

fn refused(check: Check, field: &str, text: &str) -> KeelError {
    KeelError::validation(check.key())
        .field(field)
        .param("value", text)
}

pub(crate) async fn planned<P: Send + Sync>(
    call: &Call<P>,
    account: Id,
    domain: &str,
    addresses: Vec<IpAddr>,
) -> Result<Option<Record>> {
    if addresses.is_empty() {
        return Ok(None);
    }
    if !zones(call)? {
        return Err(no_zone(domain));
    }
    let invoke = |func: &str, params: Value| call.invoke(func, params);
    let site = zone_of(call, account, domain);
    let held = call
        .require::<dyn DnsProvider>()?
        .holding(&invoke, &site)
        .await?;
    let Some(zone) = held else {
        let refusal = named_holder(call, &site, DOMAIN).await?;
        return Err(refusal.unwrap_or_else(|| no_zone(domain)));
    };
    Ok(Some(Record { zone, addresses }))
}

pub(crate) async fn add<P: Send + Sync>(
    call: &Call<P>,
    account: Id,
    domain: &str,
    record: &Record,
) -> Result<()> {
    let invoke = |func: &str, params: Value| call.invoke(func, params);
    let placed = call
        .require::<dyn DnsProvider>()?
        .add_addresses(
            &invoke,
            &zone_of(call, account, domain),
            &record.zone,
            &record.addresses,
        )
        .await?;
    match placed {
        Placed::Here => Ok(()),
        Placed::NoZone => Err(no_zone(domain)),
        Placed::Taken { kind } => Err(KeelError::conflict(RECORD_TAKEN)
            .field(DOMAIN)
            .param("name", domain)
            .param("type", kind)),
        Placed::Delegated { name } => Err(KeelError::conflict(DELEGATED)
            .field(DOMAIN)
            .param("name", name)),
    }
}

fn no_zone(domain: &str) -> KeelError {
    KeelError::validation(NO_ZONE)
        .field(DOMAIN)
        .param("name", domain)
}
