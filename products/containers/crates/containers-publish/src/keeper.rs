use std::collections::BTreeSet;
use std::sync::OnceLock;

use keel::prelude::*;
use keel::sdk::chrono::{DateTime, TimeDelta, Utc};
use keel::sdk::sea_orm::sea_query::{Condition, Expr, IntoCondition};
use keel::sdk::sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder, QuerySelect, Select};
use keel::sdk::serde_json;
use keel::sdk::system::{Caller, ContextExt, PermissionCatalogue};
use keel_containers_core::api::{HostPort, Moved, Publications};
use keel_containers_servers::api::{Server, Servers, Unfit};

use crate::api::{Asking, Forgetting, Standing, Websites};
use crate::change::{NOT_FOUND, PORT_LEAVING, key_of};
use crate::entity::{LEAVING, held_port, publication};
use crate::list::may_list;
use crate::port::Spot;
use crate::{held, port};

const NOT_STARTED: &str = "containers.publication.error.not_started";
pub(crate) const PUBLISHED: &str = "containers.publication.error.unpublish_first";
const PUBLISHED_OFF: &str = "containers.publication.error.unpublish_first_off";
const STILL_LEAVING: &str = "containers.publication.error.still_leaving";
const STILL_LEAVING_OFF: &str = "containers.publication.error.still_leaving_off";
const SERVER_PORT_TAKEN: &str = "containers.publication.error.server_port_taken";
const SERVER_PORT_RESTS: &str = "containers.publication.error.server_port_rests";
const SERVER_PORT_RESTS_OFF: &str = "containers.publication.error.server_port_rests_off";
const PORT_PUBLISHED: &str = "containers.publication.error.port_published";
const FOLLOW_OFF: &str = "containers.publication.error.follow_off";
const FOLLOW_CLOSED: &str = "containers.publication.error.follow_closed";
const REST: TimeDelta = TimeDelta::seconds(60);

pub(crate) struct Occupied {
    key: &'static str,
    domain: String,
}

struct Attached {
    websites: Arc<dyn Websites>,
    servers: Arc<dyn Servers>,
    caller: Arc<dyn Caller>,
    components: Arc<dyn Components>,
    permissions: Arc<dyn PermissionCatalogue>,
    clock: Arc<dyn Clock>,
    db: Db,
}

#[derive(Default)]
pub(crate) struct Keeper(OnceLock<Attached>);

impl Keeper {
    pub(crate) fn attach(&self, ctx: &Context) -> Result<()> {
        self.0
            .set(Attached {
                websites: ctx.require::<dyn Websites>()?,
                servers: ctx.require::<dyn Servers>()?,
                caller: ctx.require::<dyn Caller>()?,
                components: ctx.require::<dyn Components>()?,
                permissions: ctx.require::<dyn PermissionCatalogue>()?,
                clock: ctx.require::<dyn Clock>()?,
                db: ctx.db(),
            })
            .map_err(|_| KeelError::internal(NOT_STARTED))
    }

    fn attached(&self) -> Result<&Attached> {
        self.0
            .get()
            .ok_or_else(|| KeelError::unavailable(NOT_STARTED))
    }

    pub(crate) async fn sweep_ports(&self) -> Result<()> {
        let attached = self.attached()?;
        let mut first = None;
        let mut unknown = Vec::new();
        for row in held::all(&attached.db).await? {
            let is_released = match attached.is_released(&row).await {
                Ok(is_released) => is_released,
                Err(error) => {
                    first.get_or_insert(error);
                    unknown.push(row.site_id.clone());
                    false
                }
            };
            if !is_released {
                held::prolong(&attached.db, &row, attached.clock.now()).await?;
            }
        }
        held::forget(&attached.db, attached.clock.now()).await?;
        match first {
            Some(error) => Err(error.param("websites", unknown)),
            None => Ok(()),
        }
    }

    pub(crate) async fn sweep_rows(&self) -> Result<()> {
        let attached = self.attached()?;
        let mut first = None;
        let mut unknown = Vec::new();
        if attached.websites.is_here() {
            let rows = publication::Entity::find()
                .filter(publication::Column::State.eq(LEAVING))
                .filter(publication::Column::GoneAt.is_null())
                .order_by_asc(publication::Column::Id)
                .all(&attached.db)
                .await?;
            for row in &rows {
                if let Err(error) = attached.confirm(&[row]).await {
                    first.get_or_insert(error);
                    unknown.push(row.site_id.clone());
                }
            }
        }
        forget_rested(&attached.db, Condition::all(), attached.clock.now()).await?;
        match first {
            Some(error) => Err(error.param("websites", unknown)),
            None => Ok(()),
        }
    }

    pub(crate) async fn confirm_on(
        &self,
        db: &Db,
        server: &str,
        container: &str,
        spot: Spot,
    ) -> Result<()> {
        let rows = of_others(server, container, spot.number())
            .filter(publication::Column::State.eq(LEAVING))
            .all(db)
            .await?;
        let rows = on_spot(rows, spot)?;
        self.attached()?.confirm(&unconfirmed(&rows)).await
    }

    pub(crate) async fn occupied(
        &self,
        db: &Db,
        server: &str,
        container: &str,
        spot: Spot,
    ) -> Result<Option<Occupied>> {
        let attached = self.attached()?;
        let now = attached.clock.now();
        let rows = of_others(server, container, spot.number())
            .order_by_asc(publication::Column::Domain)
            .all(db)
            .await?;
        let rows = on_spot(rows, spot)?;
        let by = |key: &'static str, domain: &str| {
            Ok(Some(Occupied {
                key,
                domain: domain.to_owned(),
            }))
        };
        if let Some(row) = rows.iter().find(|row| !row.is_leaving()) {
            return by(SERVER_PORT_TAKEN, &row.domain);
        }
        let unknown = if attached.websites.is_here() {
            SERVER_PORT_RESTS
        } else {
            SERVER_PORT_RESTS_OFF
        };
        if let Some(row) = rows.iter().find(|row| row.gone_at.is_none()) {
            return by(unknown, &row.domain);
        }
        if let Some(row) = rows.iter().find(|row| is_resting(row, now)) {
            return by(SERVER_PORT_RESTS, &row.domain);
        }
        let Spot::Number(port) = spot else {
            return Ok(None);
        };
        for row in held::of_others(db, server, container, port).await? {
            if row.until > now || !attached.is_released(&row).await? {
                return by(unknown, &row.domain);
            }
        }
        Ok(None)
    }
}

impl Attached {
    async fn confirm(&self, unconfirmed: &[&publication::Model]) -> Result<()> {
        if unconfirmed.is_empty() {
            return Ok(());
        }
        let sites: Vec<String> = unconfirmed.iter().map(|row| row.site_id.clone()).collect();
        let missing = self.websites.missing(self.caller.as_ref(), &sites).await?;
        if missing.is_empty() {
            return Ok(());
        }
        let of_missing = Condition::all()
            .add(publication::Column::SiteId.is_in(missing))
            .add(publication::Column::State.eq(LEAVING));
        gone(&self.db, of_missing, self.clock.now()).await
    }

    async fn is_released(&self, row: &held_port::Model) -> Result<bool> {
        let standing = self
            .websites
            .standing(self.caller.as_ref(), &row.site_id)
            .await?;
        let held = port::number(row.port);
        Ok(match standing {
            Standing::Serving(Some(target)) => port::on_server(&target)? != held,
            Standing::Serving(None) | Standing::Gone => true,
            Standing::Unsettled => false,
        })
    }

    fn kept(&self, row: &publication::Model, container: &str, ports: &[HostPort]) -> Result<()> {
        if port::holds(ports, &row.target) || !is_resting(row, self.clock.now()) {
            return Ok(());
        }
        let is_unknown = row.gone_at.is_none() && !self.websites.is_here();
        let key = if is_unknown {
            STILL_LEAVING_OFF
        } else {
            PORT_LEAVING
        };
        Err(on_port(key, container, row))
    }

    async fn moved(
        &self,
        row: &publication::Model,
        container: &str,
        ports: &[HostPort],
        server: &Server,
    ) -> Result<Option<Moved>> {
        let inside = port::number(row.port);
        if port::leads(ports, inside, &row.target) {
            return Ok(None);
        }
        let best = match port::tcp(ports, server).remove(&inside) {
            Some(Ok(best)) => best,
            None | Some(Err(Unfit::Elsewhere(_))) => {
                return Err(on_port(PORT_PUBLISHED, container, row));
            }
            Some(Err(unfit)) => return Err(on_port(key_of(unfit), container, row)),
        };
        if !self.websites.is_here() || !self.websites.is_on(self.components.as_ref()) {
            return Err(on_port(FOLLOW_OFF, container, row));
        }
        let targets = port::targets(ports, inside, server);
        let (websites, caller) = (self.websites.as_ref(), self.caller.as_ref());
        let Some(target) = port::first_admitted(websites, caller, targets).await? else {
            let to = port::on_server(&best)?;
            return Err(on_port(FOLLOW_CLOSED, container, row).param("to", to.to_string()));
        };
        let from = port::socket(&row.target)?;
        let now = port::socket(&target)?;
        let is_readdressed = from.ip() != now.ip();
        Ok(Some(Moved {
            container: container.to_owned(),
            domain: row.domain.clone(),
            from: from.port(),
            to: now.port(),
            from_address: is_readdressed.then(|| from.to_string()),
            to_address: is_readdressed.then(|| now.to_string()),
        }))
    }
}

fn of_others(server: &str, container: &str, port: u16) -> Select<publication::Entity> {
    let of_another = Condition::any()
        .add(publication::Column::Container.is_null())
        .add(publication::Column::Container.ne(container));
    publication::Entity::find()
        .filter(publication::Column::ServerId.eq(server))
        .filter(publication::Column::Target.ends_with(format!(":{port}")))
        .filter(of_another)
}

fn on_spot(rows: Vec<publication::Model>, spot: Spot) -> Result<Vec<publication::Model>> {
    let mut there = Vec::with_capacity(rows.len());
    for row in rows {
        if spot.has(&row.target)? {
            there.push(row);
        }
    }
    Ok(there)
}

fn of_container(server: &str, container: &str) -> Condition {
    Condition::all()
        .add(publication::Column::ServerId.eq(server))
        .add(publication::Column::Container.eq(container))
}

fn unconfirmed(rows: &[publication::Model]) -> Vec<&publication::Model> {
    let leaving = rows.iter().filter(|row| row.is_leaving());
    leaving.filter(|row| row.gone_at.is_none()).collect()
}

pub(crate) fn live(rows: &[publication::Model]) -> Vec<&publication::Model> {
    rows.iter().filter(|row| !row.is_leaving()).collect()
}

pub(crate) fn refused(key: &str, container: &str, holding: &[&publication::Model]) -> KeelError {
    let mut domains: Vec<&str> = holding.iter().map(|row| row.domain.as_str()).collect();
    domains.sort_unstable();
    KeelError::conflict(key)
        .param("name", container)
        .param("domain", domains.join(", "))
}

fn on_port(key: &str, container: &str, row: &publication::Model) -> KeelError {
    refused(key, container, &[row]).param("port", port::shown(port::number(row.port)))
}

pub(crate) fn free_while_off(container: &str, rows: &[publication::Model]) -> Result<()> {
    let live = live(rows);
    if !live.is_empty() {
        return Err(refused(PUBLISHED_OFF, container, &live));
    }
    let unconfirmed = unconfirmed(rows);
    if !unconfirmed.is_empty() {
        return Err(refused(STILL_LEAVING_OFF, container, &unconfirmed));
    }
    Ok(())
}

pub(crate) async fn locked(
    tx: &Db,
    server: &str,
    container: &str,
) -> Result<Vec<publication::Model>> {
    Ok(publication::Entity::find()
        .filter(of_container(server, container))
        .order_by_asc(publication::Column::Id)
        .lock_exclusive()
        .all(tx)
        .await?)
}

pub(crate) fn is_resting(row: &publication::Model, now: DateTime<Utc>) -> bool {
    row.gone_at.is_none_or(|gone| now - gone < REST)
}

#[async_trait]
impl Publications for Keeper {
    async fn free(&self, db: &Db, server: &str, container: &str) -> Result<()> {
        let rows = publication::Entity::find()
            .filter(of_container(server, container))
            .all(db)
            .await?;
        if rows.is_empty() {
            return Ok(());
        }
        let attached = self.attached()?;
        if !attached.websites.is_here() {
            free_while_off(container, &rows)?;
        }
        let live = live(&rows);
        if !live.is_empty() {
            return Err(refused(PUBLISHED, container, &live));
        }
        attached.confirm(&unconfirmed(&rows)).await?;
        let now = attached.clock.now();
        let resting: Vec<&publication::Model> =
            rows.iter().filter(|row| is_resting(row, now)).collect();
        if !resting.is_empty() {
            return Err(refused(STILL_LEAVING, container, &resting));
        }
        forget_rested(db, of_container(server, container), now).await
    }

    async fn domains(
        &self,
        db: &Db,
        principal: &Principal,
        server: &str,
        container: &str,
    ) -> Result<Vec<String>> {
        if !self.may_list(principal)? {
            return Ok(Vec::new());
        }
        let rows = publication::Entity::find()
            .filter(of_container(server, container))
            .filter(publication::Column::State.ne(LEAVING))
            .order_by_asc(publication::Column::Domain)
            .all(db)
            .await?;
        Ok(rows.into_iter().map(|row| row.domain).collect())
    }

    async fn may_take(
        &self,
        tx: &Db,
        server: &Server,
        container: &str,
        port: &HostPort,
        field: &str,
    ) -> Result<()> {
        if !port.is_tcp() {
            return Ok(());
        }
        let spot = Spot::of(port, server);
        self.confirm_on(tx, &server.id, container, spot).await?;
        match self.occupied(tx, &server.id, container, spot).await? {
            Some(by) => Err(KeelError::conflict(by.key)
                .field(field)
                .param("port", port.server_port.to_string())
                .param("domain", by.domain)),
            None => Ok(()),
        }
    }

    async fn may_change(
        &self,
        db: &Db,
        server: &str,
        container: &str,
        ports: &[HostPort],
    ) -> Result<Vec<Moved>> {
        let rows = publication::Entity::find()
            .filter(of_container(server, container))
            .order_by_asc(publication::Column::Port)
            .all(db)
            .await?;
        if rows.is_empty() {
            return Ok(Vec::new());
        }
        let attached = self.attached()?;
        if attached.websites.is_here() {
            attached.confirm(&unconfirmed(&rows)).await?;
        }
        let here = attached
            .servers
            .get(db, server)
            .await?
            .ok_or_else(|| KeelError::not_found(NOT_FOUND))?;
        let mut moved = Vec::new();
        for row in &rows {
            if row.is_leaving() {
                attached.kept(row, container, ports)?;
            } else {
                moved.extend(attached.moved(row, container, ports, &here).await?);
            }
        }
        Ok(moved)
    }

    fn may_list(&self, principal: &Principal) -> Result<bool> {
        Ok(may_list(principal, self.attached()?.permissions.as_ref()))
    }
}

pub(crate) struct Rows;

#[async_trait]
impl Forgetting for Rows {
    async fn leave(&self, tx: &Db, sites: &[String], now: DateTime<Utc>) -> Result<Vec<String>> {
        let rows = publication::Entity::update_many()
            .col_expr(publication::Column::State, Expr::value(LEAVING))
            .col_expr(publication::Column::Reason, Expr::value(None::<String>))
            .col_expr(publication::Column::UpdatedAt, Expr::value(now))
            .filter(publication::Column::SiteId.is_in(sites.iter().map(String::as_str)))
            .filter(publication::Column::GoneAt.is_null())
            .exec_with_returning(tx)
            .await?;
        Ok(rows.into_iter().map(|row| row.site_id).collect())
    }

    async fn gone(&self, tx: &Db, sites: &[String], now: DateTime<Utc>) -> Result<()> {
        let of_sites = publication::Column::SiteId.is_in(sites.iter().map(String::as_str));
        gone(tx, of_sites, now).await
    }
}

async fn gone(db: &Db, of: impl IntoCondition, now: DateTime<Utc>) -> Result<()> {
    publication::Entity::update_many()
        .col_expr(publication::Column::State, Expr::value(LEAVING))
        .col_expr(publication::Column::Reason, Expr::value(None::<String>))
        .col_expr(publication::Column::GoneAt, Expr::value(now))
        .col_expr(publication::Column::UpdatedAt, Expr::value(now))
        .filter(of.into_condition())
        .filter(publication::Column::GoneAt.is_null())
        .exec(db)
        .await?;
    Ok(())
}

async fn forget_rested(db: &Db, of: impl IntoCondition, now: DateTime<Utc>) -> Result<()> {
    publication::Entity::delete_many()
        .filter(of.into_condition())
        .filter(publication::Column::State.eq(LEAVING))
        .filter(publication::Column::GoneAt.lte(now - REST))
        .exec(db)
        .await?;
    Ok(())
}

pub(crate) async fn forget_account(call: Call<Value>) -> Result<()> {
    if call.task().is_none() {
        return Ok(());
    }
    let account: Id = serde_json::from_value(call.params()["id"].clone())?;
    let clock = call.require::<dyn Clock>()?;
    call.after_commit(move |ctx| async move {
        let of_account = publication::Column::AccountId.eq(account.to_string());
        gone(ctx.db()?, of_account, clock.now()).await
    });
    Ok(())
}

pub(crate) async fn confirmed_gone(
    websites: &dyn Websites,
    asking: &dyn Asking,
    rows: &[publication::Model],
) -> Result<BTreeSet<String>> {
    let (known, unknown): (Vec<_>, Vec<_>) = rows
        .iter()
        .filter(|row| row.is_leaving())
        .partition(|row| row.gone_at.is_some());
    let mut gone: BTreeSet<String> = known.into_iter().map(|row| row.site_id.clone()).collect();
    if !unknown.is_empty() {
        let sites: Vec<String> = unknown.into_iter().map(|row| row.site_id.clone()).collect();
        gone.extend(websites.gone(asking, &sites).await?);
    }
    Ok(gone)
}
