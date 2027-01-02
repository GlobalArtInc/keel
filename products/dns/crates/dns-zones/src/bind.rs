use std::collections::{BTreeMap, HashSet};
use std::io;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::OnceLock;

use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::sea_orm::sea_query::Expr;
use keel::sdk::sea_orm::{
    ColumnTrait, Condition, ConnectionTrait, DbBackend, EntityTrait, QueryFilter, QueryOrder,
    QuerySelect, Statement,
};
use keel::sdk::system::{PeerLinks, SecretCipher};
use keel::sdk::tokio;
use keel::sdk::tokio::sync::Mutex;
use keel_host::api::{Dest, Host, HostExecutor, Origin};

use crate::api::{RecordLine, ZoneRecords};
use crate::component::ID;
use crate::config::DnsConfig;
use crate::primary::{self, Source};
use crate::provider::DnsProvider;
use crate::questions::Questions;
use crate::secondary::{self, Server};
use crate::settings::NsSettings;
use crate::soa::{self, Question, Reply};
use crate::sync::cap;
use crate::transfer::Transfers;
use crate::tsig::{ALGORITHM, TsigSecret};
use crate::{PRODUCT, history, replica, zone};

pub(crate) const ZONE_TEMPLATE: &str = "bind/zone.j2";
pub(crate) const INCLUDE_TEMPLATE: &str = "bind/zone.conf.j2";
pub(crate) const INDEX_TEMPLATE: &str = "bind/zones.conf.j2";
pub(crate) const KEY_TEMPLATE: &str = "bind/key.conf.j2";
pub(crate) const PRIMARY_TEMPLATE: &str = "bind/replicas.conf.j2";
pub(crate) const ZONE_TEXT: &str = include_str!("../templates/bind/zone.j2");
pub(crate) const INCLUDE_TEXT: &str = include_str!("../templates/bind/zone.conf.j2");
pub(crate) const INDEX_TEXT: &str = include_str!("../templates/bind/zones.conf.j2");
pub(crate) const KEY_TEXT: &str = include_str!("../templates/bind/key.conf.j2");
pub(crate) const PRIMARY_TEXT: &str = include_str!("../templates/bind/replicas.conf.j2");
pub(crate) const CHECK: &str = "named.check";
const SECONDARIES: &str = "keel-secondaries";

pub(crate) const SERVICE: &str = "named";
const ZONES_ROOT: &str = "zones";
const NAMED_ROOT: &str = "named";
const INDEX: &str = "keel-dns-zones.conf";
const MODE: &str = "0644";
const KEY_MODE: &str = "0640";
const KEY_OWNER: &str = "root";
const KEY_GROUP: &str = "bind";
const NOT_STARTED: &str = "dns.zone.error.not_started";
const BACKUP_FAILED: &str = "dns.zone.error.backup";
const HOLD: &str = "UPDATE dns_zone SET updated_at = $3 \
     WHERE id = $1 AND serial = $2 AND state = 'pending'";
const LOADED: &str = "/IN: loaded serial ";
const VIEW: &str = "_default/";
const CLASS: &str = "/IN: ";
const CNAME: &str = "CNAME";
const APEX: &str = "@";
const CROWDED: &str = ": CNAME and other data";
const SERVED: &str = "UPDATE dns_replica SET state = 'active', error = NULL, updated_at = $2 \
     WHERE id = ANY($1) AND state IN ('pending', 'error')";
const REFUSED: &str = "UPDATE dns_replica r SET state = 'error', error = f.error, updated_at = $3 \
     FROM unnest($1::text[], $2::text[]) AS f(id, error) \
     WHERE r.id = f.id AND r.state IN ('pending', 'error')";
const DISOWNED: &str = "UPDATE dns_replica r SET state = 'error', error = f.error, updated_at = $3 \
     FROM unnest($1::text[], $2::text[]) AS f(id, error) \
     WHERE r.id = f.id AND r.state <> 'held'";
const BLAMED: &str = "UPDATE dns_primary SET error = $2, error_params = NULL WHERE id = $1";
const CLEARED: &str = "UPDATE dns_primary SET error = NULL, error_params = NULL \
     WHERE error IS NOT NULL AND failed_at IS NULL AND NOT (id = ANY($1))";
const TAKEN_OUT: &str = "UPDATE dns_zone SET served = false, error = $2, \
     state = CASE WHEN state = 'active' THEN 'pending' ELSE state END \
     WHERE id = $1 AND served";
const KEPT: usize = 4096;

struct Attached {
    host: Arc<dyn HostExecutor>,
    config: Arc<DnsConfig>,
    records: Option<Arc<dyn ZoneRecords>>,
    cipher: Arc<dyn SecretCipher>,
    links: Option<Arc<dyn PeerLinks>>,
    clock: Arc<dyn Clock>,
    settings: Arc<dyn SettingsSource>,
    components: Arc<dyn Components>,
}

pub(crate) struct Seams {
    pub(crate) host: Arc<dyn HostExecutor>,
    pub(crate) config: Arc<DnsConfig>,
    pub(crate) records: Option<Arc<dyn ZoneRecords>>,
    pub(crate) cipher: Arc<dyn SecretCipher>,
    pub(crate) links: Option<Arc<dyn PeerLinks>>,
    pub(crate) clock: Arc<dyn Clock>,
    pub(crate) settings: Arc<dyn SettingsSource>,
    pub(crate) components: Arc<dyn Components>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Taken {
    Pending,
    Bumped(i64),
}

pub(crate) enum Reapplied {
    Done,
    Failed(KeelError),
    Held(KeelError),
}

enum Healed {
    Retry,
    Failed(KeelError),
}

#[derive(Default)]
struct Healing {
    excluded: HashSet<String>,
    rewritten: HashSet<String>,
}

#[derive(Clone, Copy)]
enum Cause {
    Change,
    Reapply {
        bumped: Option<i64>,
        at: DateTime<Utc>,
    },
}

#[derive(Default)]
pub(crate) struct BindProvider {
    attached: OnceLock<Attached>,
    turn: Mutex<()>,
    questions: Questions,
}

impl BindProvider {
    pub(crate) fn attach(&self, seams: Seams) {
        let _ = self.attached.set(Attached {
            host: seams.host,
            config: seams.config,
            records: seams.records,
            cipher: seams.cipher,
            links: seams.links,
            clock: seams.clock,
            settings: seams.settings,
            components: seams.components,
        });
    }

    fn attached(&self) -> Result<&Attached> {
        self.attached
            .get()
            .ok_or_else(|| KeelError::unavailable(NOT_STARTED))
    }

    pub(crate) fn questions(&self) -> &Questions {
        &self.questions
    }

    pub(crate) fn paused(&self) -> Result<bool> {
        Ok(self.attached()?.components.paused(ID))
    }

    pub(crate) fn links(&self) -> Result<Option<&dyn PeerLinks>> {
        Ok(self.attached()?.links.as_deref())
    }

    pub(crate) fn now(&self) -> Result<DateTime<Utc>> {
        Ok(self.attached()?.clock.now())
    }

    pub(crate) fn query_address(&self) -> Result<SocketAddr> {
        query_address(&self.attached()?.config)
    }

    pub(crate) async fn settle_replicas(
        &self,
        db: &Db,
        request_id: &str,
        at: DateTime<Utc>,
        removed: &[String],
    ) -> Result<()> {
        self.replicas_as(db, Origin::installation(PRODUCT, request_id), at, removed)
            .await
    }

    pub(crate) async fn settle_replicas_after(
        &self,
        ctx: &AfterContext,
        at: DateTime<Utc>,
        removed: &[String],
    ) -> Result<()> {
        self.replicas_as(ctx.db()?, origin(ctx), at, removed).await
    }

    pub(crate) async fn settle_replicas_for(
        &self,
        db: &Db,
        principal: &Principal,
        request_id: &str,
        at: DateTime<Utc>,
        removed: &[String],
    ) -> Result<()> {
        let origin = Origin::new(PRODUCT, principal, request_id);
        self.replicas_as(db, origin, at, removed).await
    }

    async fn replicas_as(
        &self,
        db: &Db,
        origin: Origin,
        at: DateTime<Utc>,
        removed: &[String],
    ) -> Result<()> {
        let _turn = self.turn.lock().await;
        let attached = self.attached()?;
        let host = attached.host.on(origin);
        let mut healing = Healing::default();
        loop {
            let sources = primary::sources(db, attached.cipher.as_ref()).await?;
            let Err(error) = replicas(attached, &host, db, &sources, at, removed).await else {
                return Ok(());
            };
            match exclude(attached, &host, db, at, error, &mut healing).await? {
                Healed::Retry => {}
                Healed::Failed(error) => return Err(error),
            }
        }
    }

    pub(crate) async fn transfers(&self, db: &Db) -> Result<Transfers> {
        Ok(self.settled_transfers(db).await?.1)
    }

    pub(crate) async fn settled_transfers(&self, db: &Db) -> Result<(NsSettings, Transfers)> {
        let attached = self.attached()?;
        let servers = secondary::servers(db).await?;
        let settings = NsSettings::resolve(attached.settings.as_ref(), db).await?;
        let transfers = Transfers::of(&attached.config, &servers, &settings);
        Ok((settings, transfers))
    }

    pub(crate) async fn zone_lines(&self, db: &Db, zone: &zone::Model) -> Result<Vec<RecordLine>> {
        lines(self.attached()?, db, zone).await
    }

    pub(crate) async fn reapply(
        &self,
        db: &Db,
        request_id: &str,
        zone: &str,
        taken: Taken,
        at: DateTime<Utc>,
    ) -> Result<Reapplied> {
        let origin = Origin::installation(PRODUCT, request_id);
        let bumped = match taken {
            Taken::Pending => None,
            Taken::Bumped(serial) => Some(serial),
        };
        self.publish_zone(db, origin, zone, Cause::Reapply { bumped, at })
            .await
    }

    pub(crate) async fn settle(&self, db: &Db, request_id: &str) -> Result<()> {
        self.settle_as(db, Origin::installation(PRODUCT, request_id))
            .await
    }

    pub(crate) async fn settle_after(&self, ctx: &AfterContext) -> Result<()> {
        self.settle_as(ctx.db()?, origin(ctx)).await
    }

    async fn settle_as(&self, db: &Db, origin: Origin) -> Result<()> {
        let settled = self.settle_in_turn(db, origin).await;
        self.questions.changed();
        settled
    }

    async fn settle_in_turn(&self, db: &Db, origin: Origin) -> Result<()> {
        let _turn = self.turn.lock().await;
        let attached = self.attached()?;
        let host = attached.host.on(origin);
        healed(attached, &host, db).await
    }

    async fn publish_zone(
        &self,
        db: &Db,
        origin: Origin,
        zone: &str,
        cause: Cause,
    ) -> Result<Reapplied> {
        let published = self.publish_in_turn(db, origin, zone, cause).await;
        self.questions.changed();
        published
    }

    async fn publish_in_turn(
        &self,
        db: &Db,
        origin: Origin,
        zone: &str,
        cause: Cause,
    ) -> Result<Reapplied> {
        let _turn = self.turn.lock().await;
        let attached = self.attached()?;
        let Some(current) = zone::Entity::find_by_id(zone).one(db).await? else {
            return Ok(Reapplied::Done);
        };
        if current.suspended || current.state != zone::STATE_PENDING {
            return Ok(Reapplied::Done);
        }
        let host = attached.host.on(origin);
        let rendered = match healed(attached, &host, db).await {
            Ok(()) => rendered(attached, &host, db, &current).await,
            Err(error) => Err(error),
        };
        match rendered {
            Ok(digest) => {
                mark(db, &current, zone::STATE_ACTIVE, None, Some(digest)).await?;
                let recorded = match cause {
                    Cause::Change => true,
                    Cause::Reapply { bumped, .. } => bumped != Some(current.serial),
                };
                if recorded {
                    history::applied(db, &current).await?;
                }
                Ok(Reapplied::Done)
            }
            Err(error) => {
                let Some(mut detail) = named(&error, &current) else {
                    let at = match cause {
                        Cause::Change => attached.clock.now(),
                        Cause::Reapply { at, .. } => at,
                    };
                    hold(db, &current, at).await?;
                    return Ok(Reapplied::Held(error));
                };
                if unloaded(&error).contains(&current.name.as_str()) {
                    let records = lines(attached, db, &current).await?;
                    detail = with_crowded(&detail, &current.name, &records);
                }
                history::failed(db, &current, &detail).await?;
                mark(db, &current, zone::STATE_ERROR, Some(detail), None).await?;
                Ok(Reapplied::Failed(error))
            }
        }
    }
}

pub(crate) async fn copy_zone_files(dir: &BackupDir) -> Result<()> {
    let config = dir.config::<DnsConfig>()?;
    for name in served_names(dir.db(), None, true).await? {
        let file = zone::file_of(&name);
        let source = Path::new(&config.zones_dir).join(&file);
        let copied = match tokio::fs::symlink_metadata(&source).await {
            Ok(meta) if meta.is_file() => tokio::fs::copy(&source, dir.path().join(&file))
                .await
                .map(drop),
            Ok(_) => Err(io::Error::other("not a regular file")),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error),
        };
        copied.map_err(|error| {
            KeelError::internal(BACKUP_FAILED)
                .param("file", source.display().to_string())
                .source(error)
        })?;
    }
    Ok(())
}

#[async_trait]
impl DnsProvider for BindProvider {
    async fn apply(&self, ctx: &AfterContext, zone: &str) -> Result<()> {
        match self
            .publish_zone(ctx.db()?, origin(ctx), zone, Cause::Change)
            .await?
        {
            Reapplied::Done => Ok(()),
            Reapplied::Failed(error) | Reapplied::Held(error) => Err(error),
        }
    }

    async fn remove(&self, ctx: &AfterContext, zones: &[zone::Model]) -> Result<()> {
        self.questions.changed();
        let _turn = self.turn.lock().await;
        let attached = self.attached()?;
        let host = attached.host.on(origin(ctx));
        healed(attached, &host, ctx.db()?).await?;
        for zone in zones {
            host.fs()
                .remove(&Dest::new(NAMED_ROOT, &zone.include()), false)
                .await?;
            host.fs()
                .remove(&Dest::new(ZONES_ROOT, &zone.file()), false)
                .await?;
        }
        Ok(())
    }

    async fn reindex(&self, ctx: &AfterContext) -> Result<()> {
        self.questions.changed();
        let _turn = self.turn.lock().await;
        let attached = self.attached()?;
        let host = attached.host.on(origin(ctx));
        healed(attached, &host, ctx.db()?).await
    }
}

fn origin(ctx: &AfterContext) -> Origin {
    Origin::new(PRODUCT, ctx.principal(), ctx.request_id())
}

fn query_address(config: &DnsConfig) -> Result<SocketAddr> {
    let address = &config.query_address;
    address
        .parse()
        .map_err(|_| soa::failed(&format!("dns.query_address {address} is not an address")))
}

async fn rendered(
    attached: &Attached,
    host: &Host<'_>,
    db: &Db,
    zone: &zone::Model,
) -> Result<String> {
    let mut healing = Healing::default();
    loop {
        let error = match render(attached, host, db, zone).await {
            Ok(digest) => return Ok(digest),
            Err(error) if named(&error, zone).is_some() => return Err(error),
            Err(error) => error,
        };
        let at = attached.clock.now();
        match exclude(attached, host, db, at, error, &mut healing).await? {
            Healed::Retry => {}
            Healed::Failed(error) => return Err(error),
        }
    }
}

async fn render(
    attached: &Attached,
    host: &Host<'_>,
    db: &Db,
    zone: &zone::Model,
) -> Result<String> {
    let servers = secondary::servers(db).await?;
    let active: Vec<&Server> = servers.iter().filter(|server| server.active).collect();
    let digest = files(attached, host, db, zone, &servers).await?;
    index(host, &attached.config, db, Some(&zone.id), &active, &[]).await?;
    Ok(digest)
}

async fn settled(attached: &Attached, host: &Host<'_>, db: &Db) -> Result<()> {
    let servers = secondary::servers(db).await?;
    settle(attached, host, db, &servers).await
}

async fn healed(attached: &Attached, host: &Host<'_>, db: &Db) -> Result<()> {
    let mut healing = Healing::default();
    loop {
        let Err(error) = settled(attached, host, db).await else {
            return Ok(());
        };
        let at = attached.clock.now();
        match exclude(attached, host, db, at, error, &mut healing).await? {
            Healed::Retry => {}
            Healed::Failed(error) => return Err(error),
        }
    }
}

async fn exclude(
    attached: &Attached,
    host: &Host<'_>,
    db: &Db,
    at: DateTime<Utc>,
    error: KeelError,
    healing: &mut Healing,
) -> Result<Healed> {
    let mut error = error;
    loop {
        let sources = primary::sources(db, attached.cipher.as_ref()).await?;
        let error_of = masked(&sources, error);
        let mut found = false;
        let mut rewrote = false;
        for source in sources.iter().filter(|source| source.served) {
            if healing.excluded.contains(&source.id) {
                continue;
            }
            let Some(detail) = blame(&error_of, source) else {
                continue;
            };
            let mut again = None;
            if healing.rewritten.insert(source.id.clone()) {
                match primary_file(attached, host, source).await {
                    Ok(()) => {
                        rewrote = true;
                        continue;
                    }
                    Err(failed) => {
                        let failed = masked(&sources, failed);
                        if blame(&failed, source).is_none() && !checked(&failed) {
                            return Ok(Healed::Failed(failed));
                        }
                        again = Some(failed);
                    }
                }
            }
            let own = again
                .as_ref()
                .and_then(|failed| blame(failed, source).map(|own| (failed, own)));
            match own {
                Some((failed, own)) => refused(db, source, failed, &own, at, DISOWNED).await?,
                None => refused(db, source, &error_of, &detail, at, DISOWNED).await?,
            }
            healing.excluded.insert(source.id.clone());
            found = true;
        }
        if !found {
            return if rewrote {
                Ok(Healed::Retry)
            } else {
                exclude_zones(attached, host, db, error_of, healing).await
            };
        }
        let servers = secondary::servers(db).await?;
        let active: Vec<&Server> = servers.iter().filter(|server| server.active).collect();
        match index(host, &attached.config, db, None, &active, &[]).await {
            Ok(()) => return Ok(Healed::Retry),
            Err(next) => error = next,
        }
    }
}

async fn exclude_zones(
    attached: &Attached,
    host: &Host<'_>,
    db: &Db,
    error: KeelError,
    healing: &mut Healing,
) -> Result<Healed> {
    let suspects = zone::Entity::find()
        .filter(zone::Column::Name.is_in(unloaded(&error)))
        .filter(zone::Column::Served.eq(true))
        .filter(zone::Column::Suspended.eq(false))
        .order_by_asc(zone::Column::Name)
        .all(db)
        .await?;
    let mut changed = false;
    for zone in &suspects {
        let detail = if healing.rewritten.contains(&zone.id) {
            named(&error, zone)
        } else {
            let servers = secondary::servers(db).await?;
            match files(attached, host, db, zone, &servers).await {
                Ok(_) => {
                    healing.rewritten.insert(zone.id.clone());
                    changed = true;
                    continue;
                }
                Err(failed) if unloaded(&failed).is_empty() => return Ok(Healed::Failed(failed)),
                Err(failed) if unloaded(&failed).contains(&zone.name.as_str()) => {
                    named(&failed, zone)
                }
                Err(_) => continue,
            }
        };
        let Some(detail) = detail else {
            continue;
        };
        if answered(&attached.config, zone).await? {
            continue;
        }
        db.execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            TAKEN_OUT,
            [zone.id.as_str().into(), detail.as_str().into()],
        ))
        .await?;
        history::failed(db, zone, &detail).await?;
        changed = true;
    }
    Ok(if changed {
        Healed::Retry
    } else {
        Healed::Failed(error)
    })
}

async fn answered(config: &DnsConfig, zone: &zone::Model) -> Result<bool> {
    let question = Question::of(&zone.name)
        .ok_or_else(|| soa::failed(&format!("{} is not a name to ask for", zone.name)))?;
    let replies = soa::loaded(query_address(config)?, &[question], soa::PACE).await?;
    Ok(replies != [Reply::Answered(None)])
}

async fn settle(attached: &Attached, host: &Host<'_>, db: &Db, servers: &[Server]) -> Result<()> {
    let (active, removing): (Vec<&Server>, Vec<&Server>) =
        servers.iter().partition(|server| server.active);
    for server in &active {
        key_file(attached, host, server).await?;
    }
    index(host, &attached.config, db, None, &active, &[]).await?;
    for server in removing {
        host.fs()
            .remove(&Dest::new(NAMED_ROOT, &server.key.file()), false)
            .await?;
        secondary::forget(db, &server.id).await?;
    }
    Ok(())
}

async fn key_file(attached: &Attached, host: &Host<'_>, server: &Server) -> Result<()> {
    let secret = TsigSecret::open(attached.cipher.as_ref(), &server.sealed, &server.id)?;
    host.template(KEY_TEMPLATE)
        .vars(&json!({
            "name": server.key.as_str(),
            "algorithm": ALGORITHM,
            "secret": secret.text(),
        }))
        .dest(NAMED_ROOT, &server.key.file())
        .mode(KEY_MODE)
        .owner(KEY_OWNER)
        .group(KEY_GROUP)
        .validate(CHECK)
        .reload(SERVICE)
        .apply()
        .await
        .map(drop)
        .map_err(|error| secret.redact(error))
}

async fn lines(attached: &Attached, db: &Db, zone: &zone::Model) -> Result<Vec<RecordLine>> {
    let Some(records) = &attached.records else {
        return Ok(Vec::new());
    };
    let id: Id = zone
        .id
        .parse()
        .map_err(|_| KeelError::internal("dns.zone.error.id").param("id", zone.id.as_str()))?;
    records.lines(db, &id).await
}

async fn files(
    attached: &Attached,
    host: &Host<'_>,
    db: &Db,
    zone: &zone::Model,
    servers: &[Server],
) -> Result<String> {
    let settings = NsSettings::resolve(attached.settings.as_ref(), db).await?;
    let transfers = Transfers::of(&attached.config, servers, &settings);
    let open = servers.iter().any(|server| server.active);
    let records = lines(attached, db, zone).await?;
    let first = include(host, &attached.config, zone, open).await;
    zone_file(host, zone, &records, &transfers).await?;
    if first.is_err() {
        include(host, &attached.config, zone, open).await?;
    }
    Ok(transfers.digest())
}

async fn include(
    host: &Host<'_>,
    config: &DnsConfig,
    zone: &zone::Model,
    open: bool,
) -> Result<()> {
    host.template(INCLUDE_TEMPLATE)
        .vars(&json!({
            "name": zone.name,
            "file": config.zone_path(&zone.file()),
            "list": open.then_some(SECONDARIES),
        }))
        .dest(NAMED_ROOT, &zone.include())
        .mode(MODE)
        .validate(CHECK)
        .reload(SERVICE)
        .apply()
        .await
        .map(drop)
}

async fn zone_file(
    host: &Host<'_>,
    zone: &zone::Model,
    records: &[RecordLine],
    transfers: &Transfers,
) -> Result<()> {
    host.template(ZONE_TEMPLATE)
        .vars(&zone_vars(zone, records, transfers))
        .dest(ZONES_ROOT, &zone.file())
        .mode(MODE)
        .validate(CHECK)
        .reload(SERVICE)
        .apply()
        .await
        .map(drop)
}

pub(crate) fn zone_vars(
    zone: &zone::Model,
    records: &[RecordLine],
    transfers: &Transfers,
) -> Value {
    json!({
        "name": zone.name,
        "serial": zone.serial,
        "refresh": zone.refresh,
        "retry": zone.retry,
        "expire": zone.expire,
        "minimum": zone.minimum,
        "nameserver": transfers.mname(),
        "nameservers": transfers.nameservers(),
        "hostmaster": transfers.hostmaster(),
        "records": records,
    })
}

async fn index(
    host: &Host<'_>,
    config: &DnsConfig,
    db: &Db,
    current: Option<&str>,
    active: &[&Server],
    also: &[&str],
) -> Result<()> {
    let primaries: Vec<String> = primary::included(db, also)
        .await?
        .iter()
        .map(|id| config.include_path(&primary::file_of(id)))
        .collect();
    let includes: Vec<String> = served_names(db, current, false)
        .await?
        .iter()
        .map(|name| config.include_path(&zone::include_of(name)))
        .collect();
    let keys: Vec<Value> = active
        .iter()
        .map(|server| {
            json!({
                "file": config.include_path(&server.key.file()),
                "name": server.key.as_str(),
            })
        })
        .collect();
    let notify: Vec<Value> = active
        .iter()
        .flat_map(|server| {
            server.addresses.iter().map(
                |address| json!({ "address": address.to_string(), "key": server.key.as_str() }),
            )
        })
        .collect();
    host.template(INDEX_TEMPLATE)
        .vars(&json!({
            "list": SECONDARIES,
            "keys": keys,
            "notify": notify,
            "primaries": primaries,
            "includes": includes,
        }))
        .dest(NAMED_ROOT, INDEX)
        .mode(MODE)
        .validate(CHECK)
        .reload(SERVICE)
        .apply()
        .await?;
    Ok(())
}

async fn served_names(db: &Db, current: Option<&str>, with_suspended: bool) -> Result<Vec<String>> {
    let mut served = Condition::any().add(zone::Column::Served.eq(true));
    if let Some(id) = current {
        served = served.add(zone::Column::Id.eq(id));
    }
    let mut names = zone::Entity::find()
        .select_only()
        .column(zone::Column::Name)
        .filter(served);
    if !with_suspended {
        names = names.filter(zone::Column::Suspended.eq(false));
    }
    Ok(names
        .order_by_asc(zone::Column::Name)
        .into_tuple()
        .all(db)
        .await?)
}

async fn mark(
    db: &Db,
    zone: &zone::Model,
    state: &str,
    error: Option<String>,
    digest: Option<String>,
) -> Result<()> {
    let mut update = zone::Entity::update_many()
        .col_expr(zone::Column::State, Expr::value(state))
        .col_expr(zone::Column::Error, Expr::value(error));
    if let Some(digest) = digest {
        update = update
            .col_expr(zone::Column::Served, Expr::value(true))
            .col_expr(zone::Column::TransferDigest, Expr::value(digest))
            .col_expr(zone::Column::TransferSerial, Expr::value(zone.serial));
    }
    update
        .filter(zone::Column::Id.eq(zone.id.as_str()))
        .filter(zone::Column::Serial.eq(zone.serial))
        .exec(db)
        .await?;
    Ok(())
}

async fn hold(db: &Db, zone: &zone::Model, at: DateTime<Utc>) -> Result<()> {
    db.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        HOLD,
        [zone.id.as_str().into(), zone.serial.into(), at.into()],
    ))
    .await?;
    Ok(())
}

fn unloaded(error: &KeelError) -> Vec<&str> {
    error
        .params()
        .get("detail")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .lines()
        .filter_map(|line| line.strip_prefix(VIEW)?.split_once(CLASS))
        .map(|(name, _)| name.trim_end_matches('.'))
        .collect()
}

fn named(error: &KeelError, zone: &zone::Model) -> Option<String> {
    let unloaded = unloaded(error);
    if !unloaded.is_empty() && !unloaded.contains(&zone.name.as_str()) {
        return None;
    }
    lines_about(
        error,
        &[zone.name.clone(), zone.file(), zone.include()],
        &[],
    )
}

fn with_crowded(detail: &str, zone: &str, records: &[RecordLine]) -> String {
    let mut at: BTreeMap<&str, (bool, usize)> = BTreeMap::new();
    for record in records {
        let (alias, count) = at.entry(record.name.as_str()).or_default();
        *alias |= record.kind == CNAME;
        *count += 1;
    }
    let mut told: Vec<String> = at
        .into_iter()
        .filter(|(name, (alias, count))| *alias && (*name == APEX || *count > 1))
        .map(|(name, _)| {
            if name == APEX {
                format!("{zone}{CROWDED}")
            } else {
                format!("{name}.{zone}{CROWDED}")
            }
        })
        .filter(|line| {
            !detail
                .lines()
                .any(|known| known.ends_with(&format!(" {line}")))
        })
        .collect();
    told.push(detail.to_owned());
    cap(&told.join("\n"), KEPT)
}

fn lines_about(error: &KeelError, own: &[String], related: &[String]) -> Option<String> {
    let text = error.params().get("detail").and_then(Value::as_str)?;
    let about = |line: &str, marks: &[String]| marks.iter().any(|mark| mentions(line, mark));
    let lines: Vec<&str> = text
        .lines()
        .filter(|line| !line.contains(LOADED))
        .filter(|line| about(line, own) || about(line, related))
        .collect();
    if lines.is_empty() {
        return None;
    }
    let joined = lines.join("\n");
    if joined.len() <= KEPT {
        return Some(joined);
    }
    let (first, rest): (Vec<&str>, Vec<&str>) =
        lines.into_iter().partition(|line| about(line, own));
    let ordered: Vec<&str> = first.into_iter().chain(rest).collect();
    Some(cap(&ordered.join("\n"), KEPT))
}

async fn replicas(
    attached: &Attached,
    host: &Host<'_>,
    db: &Db,
    sources: &[Source],
    at: DateTime<Utc>,
    removed: &[String],
) -> Result<()> {
    let mut blamed = Vec::new();
    let mut trials = Vec::new();
    let mut emptied = Vec::new();
    for source in sources {
        if source.zones.is_empty() {
            emptied.push(source.id.clone());
            continue;
        }
        match primary_file(attached, host, source).await {
            Ok(()) if source.served => served(db, source, at).await?,
            Ok(()) => trials.push(source),
            Err(error) => blamed.push(refuse(db, source, masked(sources, error), at).await?),
        }
    }
    let servers = secondary::servers(db).await?;
    settle(attached, host, db, &servers).await?;
    let active: Vec<&Server> = servers.iter().filter(|server| server.active).collect();
    for id in removed.iter().chain(&emptied) {
        remove_primary(host, id).await?;
    }
    for source in trials {
        match index(host, &attached.config, db, None, &active, &[&source.id]).await {
            Ok(()) => served(db, source, at).await?,
            Err(error) => blamed.push(refuse(db, source, masked(sources, error), at).await?),
        }
    }
    index(host, &attached.config, db, None, &active, &[]).await?;
    db.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        CLEARED,
        [blamed.into()],
    ))
    .await?;
    Ok(())
}

pub(crate) fn primary_vars(config: &DnsConfig, source: &Source) -> Value {
    let key = source.key.as_ref().map(|key| {
        json!({
            "name": key.name,
            "algorithm": key.algorithm.as_str(),
            "secret": key.secret.text(),
        })
    });
    let addresses: Vec<String> = source.addresses.iter().map(ToString::to_string).collect();
    let zones: Vec<Value> = source
        .zones
        .iter()
        .map(|zone| {
            json!({
                "name": zone.name,
                "file": config.replica_path(&replica::file_of(&zone.id)),
            })
        })
        .collect();
    json!({ "key": key, "addresses": addresses, "zones": zones })
}

async fn primary_file(attached: &Attached, host: &Host<'_>, source: &Source) -> Result<()> {
    host.template(PRIMARY_TEMPLATE)
        .vars(&primary_vars(&attached.config, source))
        .dest(NAMED_ROOT, &source.file())
        .mode(KEY_MODE)
        .owner(KEY_OWNER)
        .group(KEY_GROUP)
        .validate(CHECK)
        .reload(SERVICE)
        .apply()
        .await
        .map(drop)
}

fn masked(sources: &[Source], error: KeelError) -> KeelError {
    sources
        .iter()
        .filter_map(|source| source.key.as_ref())
        .fold(error, |error, key| key.secret.redact(error))
}

fn checked(error: &KeelError) -> bool {
    error.params().get("detail").is_some_and(Value::is_string)
}

fn blame(error: &KeelError, source: &Source) -> Option<String> {
    let zones: Vec<String> = source.zones.iter().map(|zone| zone.name.clone()).collect();
    lines_about(error, &[source.file()], &zones)
}

async fn remove_primary(host: &Host<'_>, id: &str) -> Result<()> {
    host.fs()
        .remove(&Dest::new(NAMED_ROOT, &primary::file_of(id)), false)
        .await
        .map(drop)
}

async fn served(db: &Db, source: &Source, at: DateTime<Utc>) -> Result<()> {
    let ids: Vec<String> = source.zones.iter().map(|zone| zone.id.clone()).collect();
    db.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        SERVED,
        [ids.into(), at.into()],
    ))
    .await?;
    Ok(())
}

async fn refuse(db: &Db, source: &Source, error: KeelError, at: DateTime<Utc>) -> Result<String> {
    let Some(detail) = blame(&error, source) else {
        return Err(error);
    };
    refused(db, source, &error, &detail, at, REFUSED).await?;
    Ok(source.id.clone())
}

async fn refused(
    db: &Db,
    source: &Source,
    error: &KeelError,
    detail: &str,
    at: DateTime<Utc>,
    sql: &str,
) -> Result<()> {
    let (ids, errors): (Vec<String>, Vec<String>) = source
        .zones
        .iter()
        .map(|zone| {
            let text = lines_about(error, std::slice::from_ref(&zone.name), &[])
                .unwrap_or_else(|| replica::ERROR_REFUSED.to_owned());
            (zone.id.clone(), text)
        })
        .unzip();
    db.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        sql,
        [ids.into(), errors.into(), at.into()],
    ))
    .await?;
    db.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        BLAMED,
        [source.id.as_str().into(), detail.into()],
    ))
    .await?;
    Ok(())
}

fn mentions(line: &str, mark: &str) -> bool {
    let bounded =
        |c: Option<char>| c.is_none_or(|c| !(c.is_alphanumeric() || matches!(c, '-' | '_' | '.')));
    line.match_indices(mark).any(|(at, _)| {
        let mut after = line[at + mark.len()..].chars();
        bounded(line[..at].chars().next_back())
            && match after.next() {
                Some('.') => bounded(after.next()),
                next => bounded(next),
            }
    })
}

#[cfg(test)]
mod tests {
    use keel::sdk::chrono::Utc;

    use super::*;

    fn zone(name: &str) -> zone::Model {
        zone::Model {
            id: "01J9Q3W6B1R8N5X2K4T7M0V9Z3".to_owned(),
            account_id: "01J8A0000000000000000000A1".to_owned(),
            name: name.to_owned(),
            kind: zone::KIND_PRIMARY.to_owned(),
            serial: 2_026_092_400,
            refresh: 10_800,
            retry: 3_600,
            expire: 604_800,
            minimum: 3_600,
            template: None,
            state: zone::STATE_PENDING.to_owned(),
            error: None,
            served: false,
            suspended: false,
            created_at: Utc::now(),
            updated_at: Utc::now(),
            transfer_digest: None,
            transfer_serial: None,
        }
    }

    #[test]
    fn the_stored_error_keeps_only_the_lines_about_the_zone_itself() {
        let output = [
            "zone ba.org/IN: loaded serial 1",
            "zone a.org.zone/IN: loaded serial 2",
            "/var/lib/keel/zones/keel-dns-a.org.zone.zone:3: unknown RR type 'X'",
            "zone x.a.org/IN: loaded serial 3",
            "/var/lib/keel/zones/keel-dns-a.org.zone:5: unknown RR type 'FOO'",
            "zone a.org/IN: loading from master file keel-dns-a.org.zone failed",
            "_default/a.org./IN: bad zone",
            "zone a.org/IN: loaded serial 2026092400",
        ]
        .join("\n");
        let error = KeelError::internal("keel.host.error.check").param("detail", output);
        assert_eq!(
            named(&error, &zone("a.org")),
            Some(
                [
                    "/var/lib/keel/zones/keel-dns-a.org.zone:5: unknown RR type 'FOO'",
                    "zone a.org/IN: loading from master file keel-dns-a.org.zone failed",
                    "_default/a.org./IN: bad zone",
                ]
                .join("\n")
            )
        );
    }

    #[test]
    fn a_warning_about_a_zone_that_loads_is_not_the_failure_of_another() {
        let output = [
            "_default/b.org/IN: CNAME and other data",
            "/etc/bind/zones/keel-dns-a.org.zone:5: my_host.a.org: bad owner name (check-names)",
            "zone a.org/IN: loaded serial 1",
            "dns_master_load: /etc/bind/zones/keel-dns-b.org.zone:6: w.b.org: CNAME and other data",
            "zone b.org/IN: not loaded due to errors.",
        ]
        .join("\n");
        let error = KeelError::internal("keel.host.error.check").param("detail", output);
        assert_eq!(unloaded(&error), ["b.org"]);
        assert_eq!(named(&error, &zone("a.org")), None);
        let blamed = named(&error, &zone("b.org")).expect("the lines about b.org");
        assert!(blamed.contains("w.b.org: CNAME and other data"), "{blamed}");
        assert!(!blamed.contains("a.org"), "{blamed}");
    }

    #[test]
    fn the_error_of_a_zone_names_each_cname_that_stands_beside_other_records() {
        let record = |name: &str, kind: &str| RecordLine {
            name: name.to_owned(),
            ttl: 3600,
            kind: kind.to_owned(),
            data: String::new(),
        };
        let records = [
            record("@", "CNAME"),
            record("docs", "CNAME"),
            record("mail", "A"),
            record("mail", "TXT"),
            record("old", "CNAME"),
            record("old", "TXT"),
            record("www", "A"),
            record("www", "CNAME"),
        ];
        let detail = "_default/a.org/IN: CNAME and other data\n\
             dns_master_load: keel-dns-a.org.zone:6: www.a.org: CNAME and other data";
        assert_eq!(
            with_crowded(detail, "a.org", &records),
            format!("a.org: CNAME and other data\nold.a.org: CNAME and other data\n{detail}")
        );
        assert_eq!(with_crowded(detail, "a.org", &records[1..4]), detail);
    }

    #[test]
    fn an_output_naming_only_other_zones_is_no_error_of_this_one() {
        let error = KeelError::internal("keel.host.error.check")
            .param("detail", "zone b.org/IN: loaded serial 1");
        assert_eq!(named(&error, &zone("a.org")), None);
        let bare = KeelError::internal("keel.host.error.check");
        assert_eq!(named(&bare, &zone("a.org")), None);
    }

    #[test]
    fn a_long_output_is_kept_up_to_four_kilobytes_with_the_lines_of_the_culprit_first() {
        let file = "keel-dns-primary-01j9q3w6b1r8n5x2k4t7m0v9z3.conf".to_owned();
        let zones: Vec<String> = (0..200).map(|at| format!("z{at}.org")).collect();
        let mut output: Vec<String> = zones
            .iter()
            .map(|zone| format!("zone {zone}/IN: refusé par le test"))
            .collect();
        output.push(format!("/etc/bind/keel/{file}:3: unknown option 'x'"));
        let error = KeelError::internal("keel.host.error.check").param("detail", output.join("\n"));
        let kept = lines_about(&error, std::slice::from_ref(&file), &zones).expect("the lines");
        assert!(kept.len() <= KEPT, "{}", kept.len());
        assert!(kept.starts_with(&output[200]), "{kept}");
        assert!(kept.contains(&output[0]), "{kept}");
        assert!(!kept.contains(&output[199]), "{kept}");
        let short =
            KeelError::internal("keel.host.error.check").param("detail", output[..2].join("\n"));
        assert_eq!(
            lines_about(&short, std::slice::from_ref(&file), &zones),
            Some(output[..2].join("\n"))
        );
    }
}
