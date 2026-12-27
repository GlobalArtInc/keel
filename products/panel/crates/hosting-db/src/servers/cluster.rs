use std::net::IpAddr;
use std::path::Path;

use keel::prelude::*;
use keel::sdk::sea_orm::sea_query::Expr;
use keel::sdk::sea_orm::{
    ActiveModelTrait, ColumnTrait, EntityTrait, QueryFilter, QuerySelect, Set,
};
use keel::sdk::tokio;
use keel::sdk::tokio::sync::Mutex;
use keel_dbclient::api::Password;
use keel_host::api::{Host, Origin, PostgresCluster};

use super::{
    ERROR_IN_USE, Encryption, Engine, Failure, Found, Held, Place, Probed, examine, missing,
    probed, refuse_own_login, refuse_twin, serialise, settle, undelivered,
};
use crate::component::turned_off;
use crate::host::{begin, commit};
use crate::postgresql::POSTGRESQL;
use crate::road::Ways;
use crate::server::{self, STATE_CONNECTED, STATE_ERROR, VIA_NETWORK};

const NAME: &str = "PostgreSQL on this server";
const ERROR_AUTH: &str = "dbclient.error.auth";
pub(crate) const ERROR_ABSENT: &str = "hosting.database.postgresql.error.absent";
const ERROR_ADDRESS: &str = "hosting.database.postgresql.error.address";
const ERROR_SOCKET: &str = "hosting.database.postgresql.error.socket";
const ERROR_REPLACED: &str = "hosting.database.postgresql.error.replaced";
const ERROR_BROKEN: &str = "hosting.database.postgresql.error.broken";
const ERROR_NOT_OURS: &str = "hosting.database.postgresql.error.not_ours";
const ERROR_OFF: &str = "hosting.database.postgresql.error.remove_off";

#[derive(Default)]
pub(crate) struct Gate(Mutex<()>);

#[derive(Clone)]
pub(crate) struct Keeper {
    gate: Arc<Gate>,
    ways: Arc<Ways>,
    clock: Arc<dyn Clock>,
    parts: Arc<dyn Components>,
}

struct Fresh {
    place: Place,
    password: Password,
    sealed: String,
}

impl Keeper {
    pub(crate) fn of<P>(call: &Call<P>) -> Result<Self> {
        Ok(Self {
            gate: call.require::<Gate>()?,
            ways: Arc::new(Ways::of(call)?),
            clock: call.require::<dyn Clock>()?,
            parts: call.require::<dyn Components>()?,
        })
    }

    pub(crate) fn at_start(ctx: &Context, ways: Arc<Ways>) -> Result<Self> {
        Ok(Self {
            gate: ctx.require::<Gate>()?,
            ways,
            clock: ctx.require::<dyn Clock>()?,
            parts: ctx.require::<dyn Components>()?,
        })
    }

    pub(crate) async fn register(&self, db: &Db, origin: Origin) -> Result<server::Model> {
        let keeper = self.clone();
        let db = db.clone();
        to_the_end(async move { keeper.registered(&db, origin).await })
            .await
            .map_err(without_field)
    }

    pub(crate) async fn probe(
        &self,
        db: &Db,
        origin: Origin,
        row: server::Model,
    ) -> Result<(server::Model, Probed)> {
        let first = self.ask(&row).await?;
        if row.cluster.is_none()
            || server::leaving(&row)
            || !sign_in_refused(&first)
            || turned_off(self.parts.as_ref(), db, POSTGRESQL).await?
        {
            return Ok((row, first));
        }
        let keeper = self.clone();
        let (db, seen) = (db.clone(), row.clone());
        let renewed = to_the_end(async move { keeper.renewed(&db, origin, &seen).await }).await;
        match renewed {
            Ok(fresh) => {
                let second = self.ask(&fresh).await?;
                Ok((fresh, second))
            }
            Err(refused) => {
                tracing::warn!(
                    server = row.id.as_str(),
                    error = refused.key(),
                    "the PostgreSQL of this host refused the login of the panel and no new password could be set"
                );
                Ok((row, first))
            }
        }
    }

    pub(crate) async fn check(&self, db: &Db, origin: Origin, row: server::Model) -> Result<()> {
        let (row, probed) = self.probe(db, origin, row).await?;
        let tx = begin(db).await?;
        settle(&tx, self.clock.now(), &row.id, &probed).await?;
        commit(tx).await
    }

    async fn ask(&self, row: &server::Model) -> Result<Probed> {
        probed(self.ways.client.as_ref(), self.ways.cipher.as_ref(), row).await
    }

    async fn registered(&self, db: &Db, origin: Origin) -> Result<server::Model> {
        let _turn = self.gate.0.lock().await;
        let host = self.ways.host.on(origin);
        let cluster = host
            .postgres()
            .cluster()
            .await?
            .ok_or_else(|| KeelError::conflict(ERROR_ABSENT))?;
        let Fresh {
            place,
            password,
            sealed,
        } = self.fresh(&host).await?;
        if let Some(row) = local(db).await? {
            self.keep(db, &row.id, &place, &sealed).await?;
        }
        let found = examine(self.ways.client.as_ref(), &place, password).await?;
        let tx = begin(db).await?;
        serialise(&tx).await?;
        refuse_own_login(&tx, place.kind, &found, &place.login).await?;
        let current = server::Entity::find()
            .filter(server::Column::Cluster.is_not_null())
            .lock_exclusive()
            .one(&tx)
            .await?;
        let except = current.as_ref().map(|row| row.id.as_str());
        refuse_twin(&tx, place.kind, found.identity.as_deref(), except).await?;
        let row = match current {
            Some(row) => self.refresh(&tx, row, &cluster, &found).await?,
            None => self.insert(&tx, &cluster, &place, sealed, &found).await?,
        };
        commit(tx).await?;
        Ok(row)
    }

    async fn renewed(
        &self,
        db: &Db,
        origin: Origin,
        seen: &server::Model,
    ) -> Result<server::Model> {
        let _turn = self.gate.0.lock().await;
        let row = by_id(db, &seen.id).await?;
        if row.cluster.is_none() || server::leaving(&row) || row.password_enc != seen.password_enc {
            return Ok(row);
        }
        let host = self.ways.host.on(origin);
        let fresh = self.fresh(&host).await?;
        self.keep(db, &row.id, &fresh.place, &fresh.sealed).await?;
        by_id(db, &row.id).await
    }

    async fn fresh(&self, host: &Host<'_>) -> Result<Fresh> {
        let login = host.postgres().login().await?;
        if !Path::new(&login.socket).is_absolute() {
            return Err(KeelError::internal(ERROR_SOCKET).param("socket", login.socket));
        }
        if !this_machine(&login.host) || login.port == 0 {
            return Err(KeelError::internal(ERROR_ADDRESS)
                .param("host", login.host)
                .param("port", login.port));
        }
        let place = Place {
            socket: Some(login.socket),
            ..Place::given(
                Engine::Postgresql,
                &login.host,
                Some(login.port),
                &login.user,
                None,
                Encryption::Off,
                None,
            )?
        };
        let sealed = self.ways.cipher.seal(login.password.as_bytes())?;
        Ok(Fresh {
            place,
            password: Password::new(login.password),
            sealed,
        })
    }

    async fn keep(&self, db: &Db, id: &str, place: &Place, sealed: &str) -> Result<()> {
        server::Entity::update_many()
            .col_expr(server::Column::Host, Expr::value(place.host.as_str()))
            .col_expr(server::Column::Port, Expr::value(i32::from(place.port)))
            .col_expr(server::Column::Socket, Expr::value(place.socket.clone()))
            .col_expr(server::Column::Login, Expr::value(place.login.as_str()))
            .col_expr(server::Column::PasswordEnc, Expr::value(sealed))
            .col_expr(server::Column::UpdatedAt, Expr::value(self.clock.now()))
            .filter(server::Column::Id.eq(id))
            .filter(server::Column::Cluster.is_not_null())
            .exec(db)
            .await?;
        Ok(())
    }

    async fn refresh(
        &self,
        tx: &Db,
        row: server::Model,
        cluster: &PostgresCluster,
        found: &Found,
    ) -> Result<server::Model> {
        if let (Some(known), Some(answered)) = (row.identity.as_deref(), found.identity.as_deref())
            && known != answered
        {
            let held = Held::on(tx, &row.id).await?;
            if !held.is_empty() {
                return Err(held.refusal(ERROR_REPLACED, &row));
            }
        }
        let undelivered = undelivered(tx, &row).await?;
        let identity = found.identity.clone().or_else(|| row.identity.clone());
        let now = self.clock.now();
        let mut row: server::ActiveModel = row.into();
        row.cluster = Set(Some(called(cluster)));
        row.identity = Set(identity);
        row.version = Set(Some(found.version.clone()));
        row.superuser = Set(found.superuser);
        row.rights_missing = Set(found.rights_missing.clone());
        row.public_schema_open = Set(found.public_schema_open);
        if !undelivered {
            row.state = Set(STATE_CONNECTED.to_owned());
            row.error = Set(None);
            row.detail = Set(None);
        }
        row.checked_at = Set(Some(now));
        row.updated_at = Set(now);
        Ok(row.update(tx).await?)
    }

    async fn insert(
        &self,
        tx: &Db,
        cluster: &PostgresCluster,
        place: &Place,
        sealed: String,
        found: &Found,
    ) -> Result<server::Model> {
        let now = self.clock.now();
        Ok(server::ActiveModel {
            id: Set(Id::generate().to_string()),
            name: Set(free_name(tx, NAME).await?),
            kind: Set(place.kind.as_str().to_owned()),
            via: Set(VIA_NETWORK.to_owned()),
            host: Set(Some(place.host.clone())),
            port: Set(Some(i32::from(place.port))),
            login: Set(Some(place.login.clone())),
            password_enc: Set(Some(sealed)),
            maintenance_db: Set(place.maintenance_db.clone()),
            tls: Set(Some(place.stored_tls().to_owned())),
            ca_pem: Set(None),
            default_hosts: Set(Vec::new()),
            identity: Set(found.identity.clone()),
            version: Set(Some(found.version.clone())),
            superuser: Set(found.superuser),
            rights_missing: Set(found.rights_missing.clone()),
            public_schema_open: Set(found.public_schema_open),
            state: Set(STATE_CONNECTED.to_owned()),
            error: Set(None),
            detail: Set(None),
            checked_at: Set(Some(now)),
            unassigned_count: Set(None),
            cluster: Set(Some(called(cluster))),
            socket: Set(place.socket.clone()),
            created_at: Set(now),
            updated_at: Set(now),
        }
        .insert(tx)
        .await?)
    }

    pub(crate) async fn leave(&self, tx: &Db, id: &str) -> Result<bool> {
        serialise(tx).await?;
        let row = server::Entity::find_by_id(id)
            .lock_exclusive()
            .one(tx)
            .await?
            .ok_or_else(missing)?;
        if row.cluster.is_none() {
            return Err(KeelError::forbidden(ERROR_NOT_OURS).param("name", row.name));
        }
        let held = Held::on(tx, &row.id).await?;
        if !held.is_empty() {
            return Err(held.refusal(ERROR_IN_USE, &row));
        }
        if turned_off(self.parts.as_ref(), tx, POSTGRESQL).await? {
            return Err(KeelError::conflict(ERROR_OFF));
        }
        if server::leaving(&row) {
            return Ok(false);
        }
        let mut row: server::ActiveModel = row.into();
        row.state = Set(STATE_ERROR.to_owned());
        row.error = Set(Some(server::LEAVING.to_owned()));
        row.detail = Set(None);
        row.updated_at = Set(self.clock.now());
        row.update(tx).await?;
        Ok(true)
    }

    pub(crate) async fn stay(&self, db: &Db, origin: Origin, id: &str) -> Result<()> {
        self.release(db, id).await?;
        let row = by_id(db, id).await?;
        self.check(db, origin, row).await
    }

    pub(crate) async fn release(&self, db: &Db, id: &str) -> Result<()> {
        server::Entity::update_many()
            .col_expr(server::Column::State, Expr::value(STATE_CONNECTED))
            .col_expr(server::Column::Error, Expr::value(None::<String>))
            .col_expr(server::Column::UpdatedAt, Expr::value(self.clock.now()))
            .filter(server::Column::Id.eq(id))
            .filter(server::Column::Error.eq(server::LEAVING))
            .exec(db)
            .await?;
        Ok(())
    }

    pub(crate) async fn drop_row(&self, db: &Db, id: &str) -> Result<()> {
        server::Entity::delete_many()
            .filter(server::Column::Id.eq(id))
            .filter(server::Column::Cluster.is_not_null())
            .filter(server::Column::Error.eq(server::LEAVING))
            .exec(db)
            .await?;
        Ok(())
    }
}

pub(crate) async fn local(db: &Db) -> Result<Option<server::Model>> {
    Ok(server::Entity::find()
        .filter(server::Column::Cluster.is_not_null())
        .one(db)
        .await?)
}

async fn by_id(db: &Db, id: &str) -> Result<server::Model> {
    server::Entity::find_by_id(id)
        .one(db)
        .await?
        .ok_or_else(missing)
}

async fn to_the_end<T: Send + 'static>(
    work: impl Future<Output = Result<T>> + Send + 'static,
) -> Result<T> {
    tokio::spawn(work)
        .await
        .map_err(|broken| KeelError::internal(ERROR_BROKEN).source(broken))?
}

pub(super) async fn free_name(tx: &Db, wanted: &str) -> Result<String> {
    let taken: Vec<String> = server::Entity::find()
        .filter(server::Column::Name.starts_with(wanted))
        .all(tx)
        .await?
        .into_iter()
        .map(|row| row.name)
        .collect();
    let mut name = wanted.to_owned();
    let mut next = 2;
    while taken.contains(&name) {
        name = format!("{wanted} {next}");
        next += 1;
    }
    Ok(name)
}

fn called(cluster: &PostgresCluster) -> String {
    let major = cluster
        .version
        .split('.')
        .next()
        .unwrap_or(cluster.version.as_str());
    format!("{major}/{}", cluster.name)
}

fn this_machine(host: &str) -> bool {
    host.parse::<IpAddr>()
        .is_ok_and(|address| address.is_loopback())
}

fn sign_in_refused(probed: &Probed) -> bool {
    matches!(&probed.failure, Some(Failure { key, .. }) if key == ERROR_AUTH)
}

fn without_field(error: KeelError) -> KeelError {
    if error.field_path().is_none() {
        return error;
    }
    error.params().iter().fold(
        KeelError::with_key(error.code(), error.key()),
        |plain, (name, value)| plain.param(name.as_str(), value.clone()),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_loopback_address_is_taken_for_the_postgresql_of_this_machine() {
        for host in ["127.0.0.1", "::1"] {
            assert!(this_machine(host), "{host}");
        }
        for host in ["10.0.0.5", "0.0.0.0", "db.example.net", "localhost", ""] {
            assert!(!this_machine(host), "{host}");
        }
    }

    #[test]
    fn the_cluster_is_named_by_its_major_version() {
        let cluster = |version: &str| PostgresCluster {
            version: version.to_owned(),
            name: "clients".to_owned(),
            port: 5433,
            running: true,
            enabled: true,
            service: "postgresql@17-clients".to_owned(),
            data_bytes: None,
        };
        assert_eq!(called(&cluster("17")), "17/clients");
        assert_eq!(called(&cluster("17.12")), "17/clients");
    }

    #[test]
    fn an_error_of_a_task_keeps_its_own_key_instead_of_naming_a_field() {
        let error = without_field(
            KeelError::unavailable("dbclient.error.connect")
                .field("host")
                .param("detail", "refused"),
        )
        .to_call_error();
        assert_eq!(error.key, "dbclient.error.connect");
        assert_eq!(error.params["detail"], "refused");
        assert!(error.fields.is_empty());
    }
}
