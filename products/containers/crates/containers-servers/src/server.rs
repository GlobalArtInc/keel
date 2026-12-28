use std::collections::BTreeMap;
use std::net::IpAddr;

use keel::prelude::*;
use keel::sdk::sea_orm::entity::prelude::*;
use keel::sdk::sea_orm::sea_query::OnConflict;
use keel::sdk::sea_orm::{
    DbErr, FromJsonQueryResult, IntoActiveModel, QueryOrder, QuerySelect, Set,
};
use keel::sdk::serde_json;
use keel::sdk::{NodeHeld, NodeHold, sea_orm};

use crate::api::{
    Cause, Changes, Failed, Fault, Presence, Reader, STATE_CONNECTED, Seen, Server, Servers,
    Settled,
};
use crate::cluster::{Cluster, Standing};
use crate::words;

const LOCAL_NAME: &str = "local";
pub(crate) const STATE_NEW: &str = "new";
pub(crate) const STATE_PENDING: &str = "pending";
pub(crate) const STATE_SILENT: &str = "silent";
pub(crate) const STATE_NO_POLICY: &str = "no_policy";
pub(crate) const STATE_NO_ENGINE: &str = "no_engine";
pub(crate) const STATE_ERROR: &str = "error";
pub(crate) const STATE_COPIED: &str = "copied";
pub(crate) const STATE_RESTORED: &str = "restored";
pub(crate) const STATE_REVOKED: &str = "revoked";
pub(crate) const STATES: [&str; 10] = [
    STATE_NEW,
    STATE_PENDING,
    STATE_CONNECTED,
    STATE_SILENT,
    STATE_NO_ENGINE,
    STATE_NO_POLICY,
    STATE_ERROR,
    STATE_COPIED,
    STATE_RESTORED,
    STATE_REVOKED,
];
const CLOSED: [&str; 4] = [STATE_PENDING, STATE_COPIED, STATE_RESTORED, STATE_REVOKED];
const HOLD: &str = "containers.servers";
const HELD: &str = "containers.server.held.server";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, FromJsonQueryResult)]
#[serde(crate = "keel::sdk::serde", transparent)]
pub(crate) struct Causes(pub(crate) Vec<Cause>);

impl Cause {
    pub(crate) fn of(row: &Model) -> Result<Option<Self>> {
        Ok(row.error.as_deref().map(serde_json::from_str).transpose()?)
    }
}

#[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
#[sea_orm(table_name = "containers_server")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: String,
    pub name: String,
    pub node: Option<String>,
    pub address: String,
    pub engine: Option<String>,
    pub engine_version: Option<String>,
    pub shared_ids: Option<bool>,
    pub state: String,
    pub error: Option<String>,
    pub cores: Option<i32>,
    pub cpu: Option<f32>,
    pub memory_total: Option<i64>,
    pub memory_used: Option<i64>,
    pub disk_total: Option<i64>,
    pub disk_used: Option<i64>,
    pub images_size: Option<i64>,
    pub containers_total: i32,
    pub containers_running: i32,
    pub seen_at: Option<DateTimeUtc>,
    pub created_at: DateTimeUtc,
    pub updated_at: DateTimeUtc,
    #[sea_orm(column_type = "JsonBinary")]
    pub problems: Causes,
    pub site_told: Option<String>,
    pub site_address: Option<String>,
    pub panel_known: Option<bool>,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}

pub(crate) async fn ensure_local(db: &Db, now: DateTimeUtc) -> Result<()> {
    Entity::insert(ActiveModel {
        id: Set(Id::generate().to_string()),
        name: Set(LOCAL_NAME.to_owned()),
        address: Set(String::new()),
        state: Set(STATE_NEW.to_owned()),
        containers_total: Set(0),
        containers_running: Set(0),
        created_at: Set(now),
        updated_at: Set(now),
        ..Default::default()
    })
    .on_conflict(OnConflict::new().do_nothing().to_owned())
    .exec_without_returning(db)
    .await?;
    Ok(())
}

pub(crate) async fn add(
    tx: &Db,
    name: &str,
    node: &Id,
    now: DateTimeUtc,
) -> std::result::Result<String, DbErr> {
    let id = Id::generate().to_string();
    Entity::insert(ActiveModel {
        id: Set(id.clone()),
        name: Set(name.to_owned()),
        node: Set(Some(node.to_string())),
        address: Set(String::new()),
        state: Set(STATE_NEW.to_owned()),
        containers_total: Set(0),
        containers_running: Set(0),
        created_at: Set(now),
        updated_at: Set(now),
        ..Default::default()
    })
    .exec_without_returning(tx)
    .await?;
    Ok(id)
}

pub(crate) fn hold() -> NodeHold {
    NodeHold::new(HOLD, |db, node| async move {
        let server = server_on(&db, &node).await?;
        let held = server.map(|_| NodeHeld {
            key: HELD.to_owned(),
            count: 1,
            blocks: false,
        });
        Ok(held.into_iter().collect())
    })
}

pub fn blocking_hold<F, Fut>(id: &str, key: &'static str, count: F) -> NodeHold
where
    F: Fn(Db, String) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Result<u64>> + Send + 'static,
{
    let count = Arc::new(count);
    NodeHold::new(id, move |db, node| {
        let count = Arc::clone(&count);
        async move {
            let Some(server) = server_on(&db, &node).await? else {
                return Ok(Vec::new());
            };
            let count = count(db, server).await?;
            let held = (count > 0).then(|| NodeHeld {
                key: key.to_owned(),
                count,
                blocks: true,
            });
            Ok(held.into_iter().collect())
        }
    })
}

pub(crate) async fn server_on(db: &Db, node: &Id) -> Result<Option<String>> {
    let row = Entity::find()
        .filter(Column::Node.eq(node.to_string()))
        .one(db)
        .await?;
    Ok(row.map(|row| row.id))
}

pub(crate) struct Lookup(pub(crate) Arc<Cluster>);

#[async_trait]
impl Servers for Lookup {
    async fn get(&self, db: &Db, id: &str) -> Result<Option<Server>> {
        Ok(Entity::find_by_id(id.to_owned()).one(db).await?.map(public))
    }

    async fn list(&self, db: &Db) -> Result<Vec<Server>> {
        Ok(Entity::find()
            .order_by_asc(Column::Id)
            .all(db)
            .await?
            .into_iter()
            .map(public)
            .collect())
    }

    async fn local(&self, db: &Db) -> Result<Option<Server>> {
        Ok(Entity::find()
            .filter(Column::Node.is_null())
            .one(db)
            .await?
            .map(public))
    }

    async fn lock(&self, tx: &Db, id: &str) -> Result<bool> {
        Ok(Entity::find_by_id(id.to_owned())
            .lock_exclusive()
            .one(tx)
            .await?
            .is_some())
    }

    async fn settle(&self, tx: &Db, id: &str, now: DateTimeUtc) -> Result<Settled> {
        let row = Entity::find_by_id(id.to_owned()).lock_exclusive();
        let Some(before) = row.one(tx).await? else {
            return Ok(Settled::default());
        };
        let standing = match before.node.as_deref() {
            Some(node) => self.0.standing(tx, node).await?,
            None => Standing::Open,
        };
        let state = match standing {
            Standing::Closed(state) => state,
            Standing::Open if CLOSED.contains(&before.state.as_str()) => STATE_NEW,
            Standing::Open => before.state.as_str(),
        };
        let open = standing == Standing::Open;
        if state == before.state {
            return Ok(Settled {
                open,
                changed: false,
            });
        }
        let after = Model {
            state: state.to_owned(),
            error: None,
            cpu: None,
            memory_used: None,
            disk_used: None,
            ..before.clone()
        };
        Ok(Settled {
            open,
            changed: store(tx, before, after, now).await?,
        })
    }

    async fn presence(&self, db: &Db) -> Result<BTreeMap<String, Presence>> {
        let nodes = self.0.presence(db).await?;
        let servers = self.list(db).await?.into_iter();
        Ok(servers
            .filter_map(|server| {
                let gone = Presence::Closed(STATE_REVOKED);
                let presence = nodes.get(&server.node?).copied().unwrap_or(gone);
                Some((server.id, presence))
            })
            .collect())
    }

    fn changes(&self) -> Result<Option<Changes>> {
        self.0.changes()
    }

    async fn answered(&self, tx: &Db, id: &str, seen: Seen, now: DateTimeUtc) -> Result<bool> {
        let Some(before) = Entity::find_by_id(id.to_owned()).one(tx).await? else {
            return Ok(false);
        };
        let after = Model {
            state: STATE_CONNECTED.to_owned(),
            error: None,
            engine: Some(seen.engine),
            engine_version: Some(seen.engine_version),
            shared_ids: Some(seen.shared_ids),
            cores: seen.cores.or(before.cores),
            cpu: seen.cpu,
            memory_total: seen.memory_total,
            memory_used: seen.memory_used,
            disk_total: seen.disk_total,
            disk_used: seen.disk_used,
            images_size: seen.images_size.or(before.images_size),
            containers_total: seen.containers_total,
            containers_running: seen.containers_running,
            seen_at: Some(now),
            problems: seen
                .problems
                .map_or_else(|| before.problems.clone(), Causes),
            site_told: match seen.site {
                Some(site) => site.address.map(|address| address.to_string()),
                None => before.site_told.clone(),
            },
            panel_known: match seen.site {
                Some(site) => Some(site.panel_known),
                None => before.panel_known,
            },
            ..before.clone()
        };
        store(tx, before, after, now).await
    }

    async fn failed(&self, tx: &Db, id: &str, fault: &Fault, now: DateTimeUtc) -> Result<Failed> {
        let Some(before) = Entity::find_by_id(id.to_owned()).one(tx).await? else {
            return Ok(Failed {
                changed: false,
                settled: false,
            });
        };
        let settled = fault.kind.is_certain() || before.error.is_some();
        let cause = serde_json::to_string(&Cause {
            key: fault.key.clone(),
            params: fault.params.clone(),
        })?;
        let mut after = Model {
            error: Some(cause),
            ..before.clone()
        };
        if settled {
            after.state = fault.kind.state().to_owned();
            after.cpu = None;
            after.memory_used = None;
            after.disk_used = None;
        }
        Ok(Failed {
            changed: store(tx, before, after, now).await?,
            settled,
        })
    }

    async fn notes(&self, db: &Db, reader: Reader<'_>) -> Result<Vec<String>> {
        let rows = Entity::find().order_by_asc(Column::Id).all(db).await?;
        rows.iter()
            .filter_map(|row| words::whole_note(row, reader).transpose())
            .collect()
    }
}

async fn store(tx: &Db, before: Model, after: Model, now: DateTimeUtc) -> Result<bool> {
    let changed = shown(&before) != shown(&after);
    let updated_at = if changed { now } else { before.updated_at };
    let after = Model {
        updated_at,
        ..after
    };
    if after != before {
        Entity::update(after.into_active_model().reset_all())
            .exec(tx)
            .await?;
    }
    Ok(changed)
}

fn shown(row: &Model) -> Model {
    let settled = row.state != STATE_NEW && row.state != STATE_CONNECTED;
    Model {
        error: row.error.clone().filter(|_| settled),
        cpu: None,
        memory_used: None,
        disk_used: None,
        images_size: None,
        seen_at: None,
        updated_at: row.created_at,
        ..row.clone()
    }
}

fn public(row: Model) -> Server {
    Server {
        site_told: address_in(&row.id, row.site_told.as_deref()),
        site_address: address_in(&row.id, row.site_address.as_deref()),
        panel_known: row.panel_known == Some(true),
        id: row.id,
        local: row.node.is_none(),
        node: row.node,
        name: row.name,
        engine: row.engine,
        state: row.state,
    }
}

fn address_in(server: &str, kept: Option<&str>) -> Option<IpAddr> {
    kept?
        .parse::<IpAddr>()
        .inspect_err(|error| {
            tracing::error!(server, %error, "an address of a server is not recorded as it should be");
        })
        .ok()
}
