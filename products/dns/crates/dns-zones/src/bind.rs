use std::io;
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
use crate::config::DnsConfig;
use crate::provider::DnsProvider;
use crate::secondary::{self, Server};
use crate::transfer::Transfers;
use crate::tsig::{ALGORITHM, TsigSecret};
use crate::{PRODUCT, history, zone};

pub(crate) const ZONE_TEMPLATE: &str = "bind/zone.j2";
pub(crate) const INCLUDE_TEMPLATE: &str = "bind/zone.conf.j2";
pub(crate) const INDEX_TEMPLATE: &str = "bind/zones.conf.j2";
pub(crate) const KEY_TEMPLATE: &str = "bind/key.conf.j2";
pub(crate) const ZONE_TEXT: &str = include_str!("../templates/bind/zone.j2");
pub(crate) const INCLUDE_TEXT: &str = include_str!("../templates/bind/zone.conf.j2");
pub(crate) const INDEX_TEXT: &str = include_str!("../templates/bind/zones.conf.j2");
pub(crate) const KEY_TEXT: &str = include_str!("../templates/bind/key.conf.j2");
pub(crate) const CHECK: &str = "named.check";
const SECONDARIES: &str = "keel-secondaries";

const SERVICE: &str = "named";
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

struct Attached {
    host: Arc<dyn HostExecutor>,
    config: Arc<DnsConfig>,
    records: Option<Arc<dyn ZoneRecords>>,
    cipher: Arc<dyn SecretCipher>,
    links: Option<Arc<dyn PeerLinks>>,
}

pub(crate) struct Seams {
    pub(crate) host: Arc<dyn HostExecutor>,
    pub(crate) config: Arc<DnsConfig>,
    pub(crate) records: Option<Arc<dyn ZoneRecords>>,
    pub(crate) cipher: Arc<dyn SecretCipher>,
    pub(crate) links: Option<Arc<dyn PeerLinks>>,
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
}

impl BindProvider {
    pub(crate) fn attach(&self, seams: Seams) {
        let _ = self.attached.set(Attached {
            host: seams.host,
            config: seams.config,
            records: seams.records,
            cipher: seams.cipher,
            links: seams.links,
        });
    }

    fn attached(&self) -> Result<&Attached> {
        self.attached
            .get()
            .ok_or_else(|| KeelError::unavailable(NOT_STARTED))
    }

    pub(crate) fn links(&self) -> Result<Option<&dyn PeerLinks>> {
        Ok(self.attached()?.links.as_deref())
    }

    pub(crate) async fn transfers(&self, db: &Db) -> Result<Transfers> {
        let servers = secondary::servers(db).await?;
        Ok(Transfers::of(&self.attached()?.config, &servers))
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
        let _turn = self.turn.lock().await;
        let attached = self.attached()?;
        let host = attached.host.on(origin);
        settled(attached, &host, db).await
    }

    async fn publish_zone(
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
        match render(attached, &host, db, &current).await {
            Ok(digest) => {
                mark(db, &current, zone::STATE_ACTIVE, None, true, Some(digest)).await?;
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
                let named = named(&error, &current);
                if let (Cause::Reapply { at, .. }, None) = (cause, &named) {
                    hold(db, &current, at).await?;
                    return Ok(Reapplied::Held(error));
                }
                let detail = named.unwrap_or_else(|| error.key().to_owned());
                history::failed(db, &current, &detail).await?;
                mark(
                    db,
                    &current,
                    zone::STATE_ERROR,
                    Some(detail),
                    current.served,
                    None,
                )
                .await?;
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
        let _turn = self.turn.lock().await;
        let attached = self.attached()?;
        let host = attached.host.on(origin(ctx));
        settled(attached, &host, ctx.db()?).await?;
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
        let _turn = self.turn.lock().await;
        let attached = self.attached()?;
        let host = attached.host.on(origin(ctx));
        settled(attached, &host, ctx.db()?).await
    }
}

fn origin(ctx: &AfterContext) -> Origin {
    Origin::new(PRODUCT, ctx.principal(), ctx.request_id())
}

async fn render(
    attached: &Attached,
    host: &Host<'_>,
    db: &Db,
    zone: &zone::Model,
) -> Result<String> {
    let servers = secondary::servers(db).await?;
    let transfers = Transfers::of(&attached.config, &servers);
    let active: Vec<&Server> = servers.iter().filter(|server| server.active).collect();
    if !active.is_empty() {
        settle(attached, host, db, &servers).await?;
    }
    let records = lines(attached, db, zone).await?;
    publish(
        host,
        &attached.config,
        db,
        zone,
        &records,
        &transfers,
        &active,
    )
    .await?;
    Ok(transfers.digest())
}

async fn settled(attached: &Attached, host: &Host<'_>, db: &Db) -> Result<()> {
    let servers = secondary::servers(db).await?;
    settle(attached, host, db, &servers).await
}

async fn settle(attached: &Attached, host: &Host<'_>, db: &Db, servers: &[Server]) -> Result<()> {
    let (active, removing): (Vec<&Server>, Vec<&Server>) =
        servers.iter().partition(|server| server.active);
    for server in &active {
        key_file(attached, host, server).await?;
    }
    index(host, &attached.config, db, None, &active).await?;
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

async fn publish(
    host: &Host<'_>,
    config: &DnsConfig,
    db: &Db,
    zone: &zone::Model,
    records: &[RecordLine],
    transfers: &Transfers,
    active: &[&Server],
) -> Result<()> {
    let file = zone.file();
    host.template(ZONE_TEMPLATE)
        .vars(&json!({
            "name": zone.name,
            "serial": zone.serial,
            "refresh": zone.refresh,
            "retry": zone.retry,
            "expire": zone.expire,
            "minimum": zone.minimum,
            "nameserver": config.nameserver,
            "nameservers": transfers.nameservers(),
            "hostmaster": config.hostmaster,
            "records": records,
        }))
        .dest(ZONES_ROOT, &file)
        .mode(MODE)
        .validate(CHECK)
        .reload(SERVICE)
        .apply()
        .await?;
    host.template(INCLUDE_TEMPLATE)
        .vars(&json!({
            "name": zone.name,
            "file": config.zone_path(&file),
            "list": (!active.is_empty()).then_some(SECONDARIES),
        }))
        .dest(NAMED_ROOT, &zone.include())
        .mode(MODE)
        .validate(CHECK)
        .reload(SERVICE)
        .apply()
        .await?;
    index(host, config, db, Some(&zone.id), active).await
}

async fn index(
    host: &Host<'_>,
    config: &DnsConfig,
    db: &Db,
    current: Option<&str>,
    active: &[&Server],
) -> Result<()> {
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
    served: bool,
    digest: Option<String>,
) -> Result<()> {
    let mut update = zone::Entity::update_many()
        .col_expr(zone::Column::State, Expr::value(state))
        .col_expr(zone::Column::Error, Expr::value(error))
        .col_expr(zone::Column::Served, Expr::value(served));
    if let Some(digest) = digest {
        update = update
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

fn named(error: &KeelError, zone: &zone::Model) -> Option<String> {
    let marks = [zone.name.clone(), zone.file(), zone.include()];
    let lines = error
        .params()
        .get("detail")
        .and_then(Value::as_str)
        .map(|text| {
            text.lines()
                .filter(|line| marks.iter().any(|mark| mentions(line, mark)))
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default();
    (!lines.is_empty()).then_some(lines)
}

#[cfg(test)]
fn detail(error: &KeelError, zone: &zone::Model) -> String {
    named(error, zone).unwrap_or_else(|| error.key().to_owned())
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
        ]
        .join("\n");
        let error = KeelError::internal("keel.host.error.check").param("detail", output);
        assert_eq!(
            detail(&error, &zone("a.org")),
            [
                "/var/lib/keel/zones/keel-dns-a.org.zone:5: unknown RR type 'FOO'",
                "zone a.org/IN: loading from master file keel-dns-a.org.zone failed",
                "_default/a.org./IN: bad zone",
            ]
            .join("\n")
        );
    }

    #[test]
    fn an_output_naming_only_other_zones_stores_the_error_key() {
        let error = KeelError::internal("keel.host.error.check")
            .param("detail", "zone b.org/IN: loaded serial 1");
        assert_eq!(detail(&error, &zone("a.org")), "keel.host.error.check");
        assert_eq!(named(&error, &zone("a.org")), None);
        let bare = KeelError::internal("keel.host.error.check");
        assert_eq!(detail(&bare, &zone("a.org")), "keel.host.error.check");
    }
}
