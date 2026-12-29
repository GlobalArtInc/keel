use std::collections::{BTreeSet, HashMap};
use std::sync::OnceLock;

use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::serde::de::DeserializeOwned;
use keel::sdk::serde_json;
use keel::sdk::system::{Caller, CallerOptions, Installation};
use keel::types::{ErrorCode, FieldError};
use keel_containers_publish::api::{
    Asking, Certificate, Condition, DELETED, Deed, Forgetting, Look, Place, Standing, USER_GONE,
    Wanted, Website, Websites, Withdrawn,
};
use keel_system::cron::api::owner;

const COMPONENT: &str = "hosting.site";
const COMPONENT_TITLE: &str = "hosting.site.component.title";
const DNS: &str = "dns";
const DNS_TITLE: &str = "dns.component.title";
const ZONE_READ: &str = "dns.zone.read";
const ZONE_MANAGE: &str = "dns.zone.manage";
const RECORD_CREATE: &str = "dns.record.create";
const SITE_READ: &str = "hosting.site.read";
const CERTIFICATE_READ: &str = "hosting.certificate.read";
const SITE_MANAGE: &str = "hosting.site.manage";
const SITE_GET: &str = "hosting.site.get";
const SITE_LIST: &str = "hosting.site.list";
const SITE_DELETE: &str = "hosting.site.delete";
const PUBLISH: &str = "hosting.site.publish";
const RETARGET: &str = "hosting.site.retarget";
const UNPUBLISH: &str = "hosting.site.unpublish";
const ADMITTED: &str = "hosting.site.admitted";
const CERTIFICATE_LIST: &str = "hosting.certificate.list";
const USER_GET: &str = "hosting.user.get";
const USER_OPTIONS: &str = "hosting.user.options";
const COMPONENT_OFF: &str = "keel.error.component_off";
const NOT_FOUND: &str = "keel.error.not_found";
const TOKEN_SCOPE: &str = "keel.error.token_scope";
const TOKEN_READ_ONLY: &str = "keel.error.token_read_only";
const SERVING: &str = "active";
const NOT_STARTED: &str = "containers.publication.error.not_started";
const ANSWER: &str = "containers.publication.error.answer";
const PLACES_AT_ONCE: usize = 100;
const PAGE: u32 = 200;

pub static MODULE: ModuleDef = ModuleDef {
    id: "containers_publication_local",
    version: env!("CARGO_PKG_VERSION"),
    sdk: VERSION,
    requires: &[
        "containers_publication",
        "hosting",
        "hosting_certificate",
        "hosting_site",
    ],
    migrations: None,
    init,
};

fn init(r: &mut Registrar) -> Result<()> {
    let local = Arc::new(Local::default());
    let opening = Arc::clone(&local);
    r.require::<dyn Forgetting>()
        .provide::<dyn Websites>(local)
        .attach(move |ctx| async move { opening.attach(&ctx) })
        .within(SITE_DELETE, forget_sites);
    Ok(())
}

async fn forget_sites(call: Call<Value>) -> Result<()> {
    let ids: Vec<Id> = serde_json::from_value(call.params()["ids"].clone())?;
    let ids: Vec<String> = ids.iter().map(ToString::to_string).collect();
    let rows = call.require::<dyn Forgetting>()?;
    let tx = call.tx()?;
    let now = call.require::<dyn Clock>()?.now();
    let leaving = rows.leave(tx, &ids, now).await?;
    if leaving.is_empty() {
        return Ok(());
    }
    let mut gone = Vec::new();
    for site in leaving {
        if goes_now(&call, &site).await? {
            gone.push(site);
        }
    }
    rows.gone(tx, &gone, now).await?;
    call.emit(DELETED, &json!({}))
}

async fn goes_now(call: &Call<Value>, site: &str) -> Result<bool> {
    match call.invoke(SITE_GET, json!({ "id": site })).await {
        Ok(site) => Ok(site.get("target").is_some_and(Value::is_null)),
        Err(error) => match error.code() {
            ErrorCode::NotFound => Ok(true),
            ErrorCode::Forbidden => Ok(false),
            _ => Err(error),
        },
    }
}

#[derive(Default)]
struct Local {
    has_dns: OnceLock<bool>,
}

impl Local {
    fn attach(&self, ctx: &Context) -> Result<()> {
        let installation = ctx.require::<Installation>()?;
        let has_dns = installation.products.iter().any(|one| one.id == DNS);
        self.has_dns
            .set(has_dns)
            .map_err(|_| KeelError::internal(NOT_STARTED))
    }
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
struct Owner {
    account_id: String,
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
struct Site {
    id: String,
    account_id: String,
    user_id: String,
    domain: String,
    suspended: bool,
    state: String,
    target: Option<String>,
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde")]
struct Named {
    domain: String,
    aliases: Vec<String>,
}

impl Named {
    fn is_called(&self, name: &str) -> bool {
        [&self.domain]
            .into_iter()
            .chain(&self.aliases)
            .any(|own| own.eq_ignore_ascii_case(name))
    }
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
struct Issued {
    site_id: Option<String>,
    state: String,
    error: Option<String>,
    not_after: Option<DateTime<Utc>>,
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde")]
struct Rows<T> {
    data: Vec<T>,
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde")]
struct Targets {
    targets: BTreeSet<String>,
}

#[async_trait]
impl Websites for Local {
    fn is_here(&self) -> bool {
        true
    }

    fn is_on(&self, components: &dyn Components) -> bool {
        serves(components)
    }

    fn may(&self, asking: &dyn Asking, deed: Deed) -> bool {
        match deed {
            Deed::Publish => {
                writes(asking, PUBLISH, SITE_MANAGE)
                    && reads(asking, ADMITTED, SITE_READ)
                    && serves(asking.components())
            }
            Deed::Retarget => writes(asking, RETARGET, SITE_MANAGE) && serves(asking.components()),
            Deed::Unpublish => writes(asking, UNPUBLISH, SITE_MANAGE),
            Deed::Record => {
                self.has_dns.get().is_some_and(|has_dns| *has_dns)
                    && writes(asking, RECORD_CREATE, ZONE_MANAGE)
                    && asking.holds(ZONE_READ)
                    && asking.components().shown(DNS)
            }
        }
    }

    async fn admitted(
        &self,
        caller: &dyn Caller,
        targets: Vec<String>,
    ) -> Result<BTreeSet<String>> {
        let answer = caller
            .call(
                owner(),
                ADMITTED,
                json!({ "targets": targets }),
                CallerOptions::default(),
            )
            .await?;
        Ok(read::<Targets>(answer)?.targets)
    }

    async fn users(&self, asking: &dyn Asking, query: &OptionsQuery) -> Result<Choices> {
        admit(asking, USER_OPTIONS)?;
        let answer = asking
            .invoke(USER_OPTIONS, serde_json::to_value(query)?)
            .await?;
        read(answer)
    }

    async fn vacant(&self, asking: &dyn Asking, domain: &str) -> Result<bool> {
        turned_on(asking, COMPONENT, COMPONENT_TITLE)?;
        admit(asking, SITE_LIST)?;
        let mut page = 1;
        loop {
            let query = json!({ "page": page, "pageSize": PAGE });
            let sites: Rows<Named> = read(asking.invoke(SITE_LIST, query).await?)?;
            if sites.data.iter().any(|site| site.is_called(domain)) {
                return Ok(false);
            }
            if sites.data.len() < PAGE as usize {
                return Ok(true);
            }
            page += 1;
        }
    }

    async fn publish(&self, asking: &dyn Asking, wanted: Wanted) -> Result<Website> {
        ready(asking, PUBLISH)?;
        if wanted.record.is_some() {
            turned_on(asking, DNS, DNS_TITLE)?;
            admit_write(asking, RECORD_CREATE)?;
        }
        let (ip, ip6) = wanted
            .record
            .map_or((None, None), |record| (record.ip, record.ip6));
        let found = asking
            .invoke(USER_GET, json!({ "id": wanted.user }))
            .await
            .map_err(|error| match error.code() {
                ErrorCode::NotFound => KeelError::not_found(USER_GONE).field("user"),
                _ => error,
            })?;
        let owner: Owner = read(found)?;
        let answer = asking
            .invoke_internal(
                PUBLISH,
                json!({
                    "account": owner.account_id,
                    "user": wanted.user,
                    "domain": wanted.domain,
                    "aliases": wanted.aliases,
                    "target": wanted.target,
                    "origin": wanted.origin,
                    "ip": ip,
                    "ip6": ip6,
                    "letsEncrypt": wanted.lets_encrypt,
                }),
            )
            .await
            .map_err(onto_the_form)?;
        let site: Site = read(answer)?;
        Ok(Website {
            id: site.id,
            account: site.account_id,
            user: site.user_id,
            domain: site.domain,
        })
    }

    async fn retarget(
        &self,
        asking: &dyn Asking,
        site: &str,
        origin: &str,
        target: &str,
    ) -> Result<()> {
        ready(asking, RETARGET)?;
        asking
            .invoke_internal(
                RETARGET,
                json!({ "id": site, "origin": origin, "target": target }),
            )
            .await
            .map(drop)
            .map_err(onto_the_form)
    }

    async fn unpublish(&self, asking: &dyn Asking, site: &str, origin: &str) -> Result<Withdrawn> {
        admit_write(asking, UNPUBLISH)?;
        let answer = asking
            .invoke_internal(UNPUBLISH, json!({ "id": site, "origin": origin }))
            .await;
        match answer {
            Ok(_) => Ok(Withdrawn::Leaving),
            Err(error) if error.key() == NOT_FOUND => Ok(Withdrawn::Gone),
            Err(error) => Err(error),
        }
    }

    async fn gone(&self, asking: &dyn Asking, sites: &[String]) -> Result<BTreeSet<String>> {
        let mut gone = BTreeSet::new();
        if !reads(asking, SITE_GET, SITE_READ) {
            return Ok(gone);
        }
        for site in sites {
            match asking.invoke(SITE_GET, json!({ "id": site })).await {
                Ok(_) => {}
                Err(error) if error.key() == NOT_FOUND => {
                    gone.insert(site.clone());
                }
                Err(error) => return Err(error),
            }
        }
        Ok(gone)
    }

    async fn missing(&self, caller: &dyn Caller, sites: &[String]) -> Result<BTreeSet<String>> {
        let mut missing = BTreeSet::new();
        for site in sites {
            if self.standing(caller, site).await? == Standing::Gone {
                missing.insert(site.clone());
            }
        }
        Ok(missing)
    }

    async fn standing(&self, caller: &dyn Caller, site: &str) -> Result<Standing> {
        let answer = caller
            .call(
                owner(),
                SITE_GET,
                json!({ "id": site }),
                CallerOptions::default(),
            )
            .await;
        match answer {
            Ok(answer) => {
                let site: Site = read(answer)?;
                Ok(if site.state == SERVING {
                    Standing::Serving(site.target)
                } else {
                    Standing::Unsettled
                })
            }
            Err(error) if error.key() == NOT_FOUND => Ok(Standing::Gone),
            Err(error) => Err(error),
        }
    }

    async fn look(&self, asking: &dyn Asking, places: &[Place]) -> Result<HashMap<String, Look>> {
        if !serves(asking.components()) || !reads(asking, SITE_LIST, SITE_READ) {
            return Ok(HashMap::new());
        }
        let knows_certificates = reads(asking, CERTIFICATE_LIST, CERTIFICATE_READ);
        let mut looks = HashMap::new();
        for some in places.chunks(PLACES_AT_ONCE) {
            let domains: Vec<&str> = some.iter().map(|place| place.domain.as_str()).collect();
            let query = json!({
                "pageSize": PAGE,
                "filters": [{ "key": "domain", "value": domains }],
            });
            let sites: Rows<Site> = read(asking.invoke(SITE_LIST, query.clone()).await?)?;
            let certificates: Rows<Issued> = if knows_certificates {
                read(asking.invoke(CERTIFICATE_LIST, query).await?)?
            } else {
                Rows { data: Vec::new() }
            };
            for site in sites.data {
                if some.iter().any(|place| place.site == site.id) {
                    let look = seen(asking, &site, &certificates.data);
                    looks.insert(site.id, look);
                }
            }
        }
        Ok(looks)
    }
}

fn read<T: DeserializeOwned>(answer: Value) -> Result<T> {
    serde_json::from_value(answer).map_err(|error| KeelError::internal(ANSWER).source(error))
}

fn serves(components: &dyn Components) -> bool {
    components.shown(COMPONENT)
}

fn reads(asking: &dyn Asking, func: &str, permission: &str) -> bool {
    asking.principal().scope.admits(func) && asking.holds(permission)
}

fn writes(asking: &dyn Asking, func: &str, permission: &str) -> bool {
    admit_write(asking, func).is_ok() && asking.holds(permission)
}

fn admit(asking: &dyn Asking, func: &str) -> Result<()> {
    if asking.principal().scope.admits(func) {
        Ok(())
    } else {
        Err(KeelError::forbidden(TOKEN_SCOPE).param("function", func))
    }
}

fn admit_write(asking: &dyn Asking, func: &str) -> Result<()> {
    admit(asking, func)?;
    if asking.principal().scope.admits_write() {
        Ok(())
    } else {
        Err(KeelError::forbidden(TOKEN_READ_ONLY).param("function", func))
    }
}

fn ready(asking: &dyn Asking, func: &str) -> Result<()> {
    turned_on(asking, COMPONENT, COMPONENT_TITLE)?;
    admit_write(asking, func)
}

fn turned_on(asking: &dyn Asking, component: &str, title: &str) -> Result<()> {
    if asking.components().shown(component) {
        return Ok(());
    }
    let name = asking
        .texts()
        .text(&asking.principal().lang, title, &json!({}))
        .unwrap_or_else(|| component.to_owned());
    Err(KeelError::forbidden(COMPONENT_OFF)
        .param("component", component)
        .param("name", name))
}

fn seen(asking: &dyn Asking, site: &Site, certificates: &[Issued]) -> Look {
    let condition = match site.state.as_str() {
        "error" => Condition::Failed,
        _ if site.suspended => Condition::Suspended,
        SERVING => Condition::Serving,
        _ => Condition::Pending,
    };
    let own: Vec<&Issued> = certificates
        .iter()
        .filter(|one| one.site_id.as_deref() == Some(site.id.as_str()))
        .collect();
    let (certificate, found) = standing(&own, asking.now());
    let scheme = if certificate == Certificate::Issued {
        "https"
    } else {
        "http"
    };
    Look {
        condition,
        url: format!("{scheme}://{}", site.domain),
        certificate,
        certificate_until: found.and_then(|one| one.not_after),
        certificate_reason: found
            .filter(|_| certificate == Certificate::Failed)
            .and_then(|one| one.error.as_deref())
            .and_then(|key| {
                asking
                    .texts()
                    .text(&asking.principal().lang, key, &json!({}))
            })
            .filter(|text| !text.contains('{')),
    }
}

fn standing<'c>(own: &[&'c Issued], now: DateTime<Utc>) -> (Certificate, Option<&'c Issued>) {
    let valid = own
        .iter()
        .copied()
        .filter(|one| one.state == "active" && one.not_after.is_some_and(|until| until > now))
        .max_by_key(|one| one.not_after);
    if let Some(one) = valid {
        return (Certificate::Issued, Some(one));
    }
    if let Some(one) = own.iter().copied().find(|one| one.state == "pending") {
        return (Certificate::Pending, Some(one));
    }
    match own.first().copied() {
        Some(one) => (Certificate::Failed, Some(one)),
        None => (Certificate::None, None),
    }
}

fn onto_the_form(error: KeelError) -> KeelError {
    let answer = error.to_call_error();
    if answer
        .fields
        .iter()
        .all(|field| form_field(&field.path) == field.path)
    {
        return error;
    }
    let fields = answer.fields.into_iter().map(|field| FieldError {
        path: form_field(&field.path).to_owned(),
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

fn form_field(path: &str) -> &str {
    match path {
        "target" => "port",
        "account" => "user",
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn certificate(state: &str, not_after: Option<&str>) -> Issued {
        Issued {
            site_id: Some("s".to_owned()),
            state: state.to_owned(),
            error: None,
            not_after: not_after.map(|at| at.parse().expect("a time")),
        }
    }

    #[test]
    fn the_target_of_a_site_is_the_port_of_the_form_and_the_other_fields_keep_their_places() {
        let refused = KeelError::validation("hosting.site.error.target").field("target");
        let moved = onto_the_form(refused).to_call_error();
        assert_eq!(moved.fields[0].path, "port");
        assert_eq!(
            moved.fields[0].key.as_deref(),
            Some("hosting.site.error.target")
        );
        for path in ["domain", "aliases[0]", "user"] {
            let taken = KeelError::conflict("hosting.site.error.exists")
                .field(path)
                .param("domain", "shop.example");
            let kept = onto_the_form(taken).to_call_error();
            assert_eq!(kept.fields[0].path, path);
            assert_eq!(kept.fields[0].params["domain"], json!("shop.example"));
        }
    }

    #[test]
    fn a_certificate_in_time_wins_and_one_out_of_time_is_a_failure() {
        let now: DateTime<Utc> = "2026-12-27T00:00:00Z".parse().expect("a time");
        let valid = certificate("active", Some("2027-03-01T00:00:00Z"));
        let ended = certificate("active", Some("2026-12-01T00:00:00Z"));
        let refused = certificate("error", None);
        let ordered = certificate("pending", None);
        assert_eq!(standing(&[], now).0, Certificate::None);
        assert_eq!(standing(&[&refused, &valid], now).0, Certificate::Issued);
        assert_eq!(standing(&[&ended], now).0, Certificate::Failed);
        assert_eq!(standing(&[&refused], now).0, Certificate::Failed);
        assert_eq!(standing(&[&ended, &ordered], now).0, Certificate::Pending);
    }
}
