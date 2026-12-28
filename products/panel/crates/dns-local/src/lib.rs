use std::net::{IpAddr, Ipv4Addr};

use keel::prelude::*;
use keel::sdk::serde_json;
use keel::types::{ErrorCode, FieldError, Scope};
use keel_hosting_web::api::{
    AfterCommit, DnsProvider, HeldZone, Invoke, Placed, SiteZone, ZoneHolder, ZoneRecord,
};

const CREATE: &str = "dns.zone.create";
const LIST: &str = "dns.zone.list";
const CLAIM: &str = "dns.zone.claim";
const RECORD_CREATE: &str = "dns.record.create";
const RECORD_LIST: &str = "dns.record.list";
const APEX: &str = "@";
const A: &str = "A";
const AAAA: &str = "AAAA";
const CNAME: &str = "CNAME";
const NS: &str = "NS";
const ZONE_LIST: &str = "/f/dns.zone.list";
const PAGE: u32 = 100;
const WHOLE_PAGE: u32 = 200;
const ZONE_NAME: &str = "name";
const SITE_DOMAIN: &str = "domain";
const SITE_ZONE: &str = "dnsZone";
const IP: &str = "ip";

pub static MODULE: ModuleDef = ModuleDef {
    id: "dns_local",
    version: env!("CARGO_PKG_VERSION"),
    sdk: VERSION,
    requires: &["hosting_site", "dns"],
    migrations: None,
    init,
};

fn init(r: &mut Registrar) -> Result<()> {
    r.provide::<dyn DnsProvider>(Arc::new(Local));
    Ok(())
}

struct Local;

#[async_trait]
impl DnsProvider for Local {
    async fn add_zone(
        &self,
        invoke: &Invoke<'_>,
        _: &AfterCommit<'_>,
        _: &Id,
        zone: &SiteZone,
        ip: Option<Ipv4Addr>,
    ) -> Result<()> {
        let account = (!zone.own_account).then_some(zone.account);
        invoke(
            CREATE,
            json!({ "name": zone.name, "account": account, "ip": ip }),
        )
        .await
        .map(drop)
        .map_err(onto_the_site)
    }

    async fn foreign(&self, invoke: &Invoke<'_>, zone: &SiteZone) -> Result<bool> {
        let account = (!zone.own_account).then_some(zone.account);
        let answer = invoke(CLAIM, json!({ "name": zone.name, "account": account })).await?;
        Ok(answer["foreign"].as_bool().unwrap_or(true))
    }

    async fn add_records(
        &self,
        invoke: &Invoke<'_>,
        zone: &SiteZone,
        records: &[ZoneRecord],
    ) -> Result<bool> {
        let page = invoke(LIST, json!({ "search": zone.name, "pageSize": PAGE })).await?;
        let Some(id) = zone_id(&page, zone) else {
            return Ok(false);
        };
        for record in records {
            invoke(
                RECORD_CREATE,
                json!({
                    "zone": id,
                    "type": record.kind,
                    "name": record.name,
                    "value": record.value,
                    "priority": record.priority,
                }),
            )
            .await?;
        }
        Ok(true)
    }

    async fn holding(&self, invoke: &Invoke<'_>, site: &SiteZone) -> Result<Option<HeldZone>> {
        if self.foreign(invoke, site).await? {
            return Ok(None);
        }
        Ok(longest(&zones_around(invoke, &site.name).await?, site))
    }

    async fn holder(
        &self,
        invoke: &Invoke<'_>,
        scope: &Scope,
        site: &SiteZone,
    ) -> Result<Option<ZoneHolder>> {
        if !scope.admits(LIST) {
            return Ok(None);
        }
        match zones_around(invoke, &site.name).await {
            Ok(page) => Ok(stranger(&page, site)),
            Err(error) if error.code() == ErrorCode::Forbidden => Ok(None),
            Err(error) => Err(error),
        }
    }

    async fn add_addresses(
        &self,
        invoke: &Invoke<'_>,
        site: &SiteZone,
        zone: &HeldZone,
        addresses: &[IpAddr],
    ) -> Result<Placed> {
        let Some(name) = owner_name(&site.name, &zone.name) else {
            return Ok(Placed::NoZone);
        };
        if let Some(delegated) = delegated(invoke, zone, name).await? {
            return Ok(delegated);
        }
        let before = records_at(invoke, zone, &[name], &[A, AAAA, CNAME]).await?;
        if let Some(taken) = another(&before, addresses) {
            return Ok(taken);
        }
        let missing: Vec<&IpAddr> = addresses
            .iter()
            .filter(|address| {
                !before
                    .iter()
                    .any(|record| record.address() == Some(**address))
            })
            .collect();
        if missing.is_empty() {
            return Ok(Placed::Here);
        }
        for address in missing {
            let added = invoke(
                RECORD_CREATE,
                json!({
                    "zone": zone.id,
                    "type": kind_of(address),
                    "name": name,
                    "value": address.to_string(),
                }),
            )
            .await;
            match added {
                Ok(record) if belongs(&record, site) => {}
                Ok(_) => return Ok(Placed::NoZone),
                Err(error) if error.code() == ErrorCode::NotFound => return Ok(Placed::NoZone),
                Err(error) => return Err(moved(error, |_| SITE_DOMAIN)),
            }
        }
        if let Some(delegated) = delegated(invoke, zone, name).await? {
            return Ok(delegated);
        }
        let after = records_at(invoke, zone, &[name], &[A, AAAA, CNAME]).await?;
        Ok(another(&after, addresses).unwrap_or(Placed::Here))
    }

    async fn open(&self, _: &Db, zone: &SiteZone) -> Result<String> {
        Ok(landing(&zone.name))
    }
}

fn landing(name: &str) -> String {
    format!("{ZONE_LIST}?search={name}")
}

fn zone_id(page: &Value, zone: &SiteZone) -> Option<String> {
    page["data"]
        .as_array()?
        .iter()
        .find(|row| row["name"].as_str() == Some(zone.name.as_str()) && belongs(row, zone))
        .and_then(|row| row["id"].as_str())
        .map(str::to_owned)
}

fn belongs(row: &Value, site: &SiteZone) -> bool {
    match row["accountId"].as_str() {
        Some(owner) => owner == site.account.to_string(),
        None => site.own_account,
    }
}

fn enclosing(name: &str) -> Vec<&str> {
    std::iter::once(name)
        .chain(name.match_indices('.').map(|(at, _)| &name[at + 1..]))
        .collect()
}

async fn zones_around(invoke: &Invoke<'_>, name: &str) -> Result<Value> {
    invoke(
        LIST,
        json!({
            "pageSize": WHOLE_PAGE,
            "filters": [{ "key": "name", "value": enclosing(name) }],
        }),
    )
    .await
}

fn stranger(page: &Value, site: &SiteZone) -> Option<ZoneHolder> {
    let (zone, row) = page["data"]
        .as_array()?
        .iter()
        .filter(|row| !belongs(row, site))
        .filter_map(|row| Some((row["name"].as_str()?, row)))
        .filter(|(zone, _)| owner_name(&site.name, zone).is_some())
        .max_by_key(|(zone, _)| zone.len())?;
    if longest(page, site).is_some_and(|own| own.name.len() > zone.len()) {
        return None;
    }
    Some(ZoneHolder {
        zone: zone.to_owned(),
        account: row["accountId"].as_str()?.to_owned(),
    })
}

fn longest(page: &Value, site: &SiteZone) -> Option<HeldZone> {
    page["data"]
        .as_array()?
        .iter()
        .filter(|row| belongs(row, site))
        .filter_map(|row| {
            Some(HeldZone {
                id: row["id"].as_str()?.to_owned(),
                name: row["name"].as_str()?.to_owned(),
            })
        })
        .filter(|zone| owner_name(&site.name, &zone.name).is_some())
        .max_by_key(|zone| zone.name.len())
}

fn owner_name<'a>(domain: &'a str, zone: &str) -> Option<&'a str> {
    if domain == zone {
        return Some(APEX);
    }
    domain.strip_suffix(zone)?.strip_suffix('.')
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde")]
struct Records {
    data: Vec<Record>,
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde")]
struct Record {
    #[serde(rename = "type")]
    kind: String,
    name: String,
    value: String,
}

impl Record {
    fn address(&self) -> Option<IpAddr> {
        if self.kind == CNAME {
            None
        } else {
            self.value.parse().ok()
        }
    }
}

fn kind_of(address: &IpAddr) -> &'static str {
    match address {
        IpAddr::V4(_) => A,
        IpAddr::V6(_) => AAAA,
    }
}

async fn delegated(invoke: &Invoke<'_>, zone: &HeldZone, name: &str) -> Result<Option<Placed>> {
    if name == APEX {
        return Ok(None);
    }
    let cuts = records_at(invoke, zone, &enclosing(name), &[NS]).await?;
    Ok(highest(&cuts).map(|cut| Placed::Delegated {
        name: format!("{cut}.{}", zone.name),
    }))
}

fn highest(cuts: &[Record]) -> Option<&str> {
    cuts.iter()
        .map(|record| record.name.as_str())
        .min_by_key(|name| name.len())
}

async fn records_at(
    invoke: &Invoke<'_>,
    zone: &HeldZone,
    names: &[&str],
    kinds: &[&str],
) -> Result<Vec<Record>> {
    let page = invoke(
        RECORD_LIST,
        json!({
            "scope": { "zone_id": zone.id },
            "pageSize": WHOLE_PAGE,
            "filters": [
                { "key": "name", "value": names },
                { "key": "type", "value": kinds },
            ],
        }),
    )
    .await?;
    Ok(serde_json::from_value::<Records>(page)?.data)
}

fn another(records: &[Record], addresses: &[IpAddr]) -> Option<Placed> {
    records
        .iter()
        .find(|record| {
            record
                .address()
                .is_none_or(|address| !addresses.contains(&address))
        })
        .map(|record| Placed::Taken {
            kind: record.kind.clone(),
        })
}

fn onto_the_site(error: KeelError) -> KeelError {
    moved(error, site_field)
}

fn moved(error: KeelError, place: fn(&str) -> &'static str) -> KeelError {
    let answer = error.to_call_error();
    if answer.fields.is_empty() {
        return error;
    }
    let fields = answer.fields.into_iter().map(|field| FieldError {
        path: place(&field.path).to_owned(),
        ..field
    });
    answer
        .params
        .into_iter()
        .fold(
            KeelError::with_key(answer.code, answer.key),
            |error, (name, value)| error.param(name, value),
        )
        .fields(fields)
}

fn site_field(path: &str) -> &'static str {
    match path {
        ZONE_NAME => SITE_DOMAIN,
        IP => IP,
        _ => SITE_ZONE,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_field_of_the_zone_lands_on_the_matching_field_of_the_site_form() {
        let taken = KeelError::conflict("dns.zone.error.exists")
            .field("name")
            .param("name", "example.com");
        let moved = onto_the_site(taken).to_call_error();
        assert_eq!(moved.code, ErrorCode::Validation);
        assert_eq!(moved.fields.len(), 1);
        assert_eq!(moved.fields[0].path, "domain");
        assert_eq!(
            moved.fields[0].key.as_deref(),
            Some("dns.zone.error.exists")
        );
        assert_eq!(moved.fields[0].params["name"], json!("example.com"));
        for (field, expected) in [("template", "dnsZone"), ("ip", "ip")] {
            let other = KeelError::validation("dns.zone.error.template").field(field);
            assert_eq!(
                onto_the_site(other).to_call_error().fields[0].path,
                expected
            );
        }
    }

    #[test]
    fn a_zone_opens_on_the_zone_list_of_this_installation_narrowed_to_its_name() {
        assert_eq!(
            landing("zone.example"),
            "/f/dns.zone.list?search=zone.example"
        );
    }

    #[test]
    fn a_zone_is_found_by_its_exact_name_within_the_account() {
        let account = Id::generate();
        let zone = SiteZone {
            name: "example.org".to_owned(),
            account,
            own_account: true,
        };
        let page = json!({ "data": [
            { "id": "z1", "name": "mail.example.org", "accountId": account.to_string() },
            { "id": "z2", "name": "example.org", "accountId": Id::generate().to_string() },
            { "id": "z3", "name": "example.org", "accountId": account.to_string() },
        ], "total": 3 });
        assert_eq!(zone_id(&page, &zone).as_deref(), Some("z3"));
        assert_eq!(zone_id(&json!({ "data": [], "total": 0 }), &zone), None);
        let scoped = json!({ "data": [{ "id": "z4", "name": "example.org" }], "total": 1 });
        assert_eq!(zone_id(&scoped, &zone).as_deref(), Some("z4"));
        let behalf = SiteZone {
            own_account: false,
            ..zone
        };
        assert_eq!(zone_id(&scoped, &behalf), None);
    }

    #[test]
    fn the_longest_zone_of_the_account_holds_a_name_by_whole_labels() {
        let account = Id::generate();
        let row = |id: &str, name: &str, owner: Id| json!({ "id": id, "name": name, "accountId": owner.to_string() });
        let page = json!({ "data": [
            row("z1", "example.org", account),
            row("z2", "shop.example.org", account),
            row("z3", "a.shop.example.org", Id::generate()),
            row("z4", "op.example.org", account),
        ], "total": 4 });
        let held = |name: &str| {
            let site = SiteZone {
                name: name.to_owned(),
                account,
                own_account: false,
            };
            longest(&page, &site).map(|zone| zone.id)
        };
        assert_eq!(held("www.a.shop.example.org").as_deref(), Some("z2"));
        assert_eq!(held("shop.example.org").as_deref(), Some("z2"));
        assert_eq!(held("workshop.example.org").as_deref(), Some("z1"));
        assert_eq!(held("example.com"), None);
        let holder = |name: &str| {
            let site = SiteZone {
                name: name.to_owned(),
                account: Id::generate(),
                own_account: false,
            };
            stranger(&page, &site)
        };
        let shop = ZoneHolder {
            zone: "shop.example.org".to_owned(),
            account: account.to_string(),
        };
        assert_eq!(holder("www.shop.example.org"), Some(shop));
        assert_eq!(holder("example.com"), None);
        let unowned = json!({ "data": [{ "id": "z5", "name": "example.org" }], "total": 1 });
        let site = SiteZone {
            name: "example.org".to_owned(),
            account,
            own_account: false,
        };
        assert_eq!(stranger(&unowned, &site), None);
    }

    #[test]
    fn a_zone_of_another_account_is_named_unless_a_longer_one_is_of_the_account() {
        let account = Id::generate();
        let other = Id::generate();
        let site = SiteZone {
            name: "www.shop.example.org".to_owned(),
            account,
            own_account: false,
        };
        let named = |short: Id, long: Id| {
            let page = json!({ "data": [
                { "id": "z1", "name": "example.org", "accountId": short.to_string() },
                { "id": "z2", "name": "shop.example.org", "accountId": long.to_string() },
            ], "total": 2 });
            stranger(&page, &site)
        };
        let theirs = ZoneHolder {
            zone: "shop.example.org".to_owned(),
            account: other.to_string(),
        };
        assert_eq!(named(account, other), Some(theirs));
        assert_eq!(named(other, account), None);
    }

    #[test]
    fn the_zones_around_a_name_are_asked_for_by_whole_labels() {
        assert_eq!(
            enclosing("a.example.org"),
            ["a.example.org", "example.org", "org"]
        );
        assert_eq!(owner_name("example.org", "example.org"), Some("@"));
        assert_eq!(owner_name("a.b.example.org", "example.org"), Some("a.b"));
        assert_eq!(owner_name("myexample.org", "example.org"), None);
    }

    #[test]
    fn only_the_wanted_addresses_may_stand_at_the_name() {
        let record = |kind: &str, value: &str| Record {
            kind: kind.to_owned(),
            name: "shop".to_owned(),
            value: value.to_owned(),
        };
        let wanted: [IpAddr; 2] = [
            "192.0.2.1".parse().expect("an address"),
            "2001:db8::1".parse().expect("an address"),
        ];
        assert_eq!(another(&[], &wanted), None);
        let same = [record("A", "192.0.2.1"), record("AAAA", "2001:DB8:0::1")];
        assert_eq!(another(&same, &wanted), None);
        for (kind, value) in [
            ("A", "192.0.2.9"),
            ("AAAA", "2001:db8::9"),
            ("CNAME", "example.net"),
        ] {
            let taken = [record("A", "192.0.2.1"), record(kind, value)];
            assert_eq!(
                another(&taken, &wanted),
                Some(Placed::Taken {
                    kind: kind.to_owned(),
                })
            );
        }
    }

    #[test]
    fn an_error_without_fields_passes_unchanged() {
        let limited =
            KeelError::limit_exceeded("keel.error.limit_exceeded").param("limit", "dns.zones");
        let passed = onto_the_site(limited).to_call_error();
        assert_eq!(passed.code, ErrorCode::LimitExceeded);
        assert_eq!(passed.key, "keel.error.limit_exceeded");
        assert_eq!(passed.params["limit"], json!("dns.zones"));
        assert!(passed.fields.is_empty());
    }
}
