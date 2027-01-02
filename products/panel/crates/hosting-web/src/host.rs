use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::mem;
use std::slice;
use std::sync::{OnceLock, PoisonError};
use std::time::Duration;

use keel::prelude::*;
use keel::sdk::sea_orm::sea_query::Expr;
use keel::sdk::sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder, QuerySelect};
use keel::sdk::system::{Caller, CallerOptions, ContextExt};
use keel::sdk::tokio;
use keel::sdk::tokio::sync::{Mutex, MutexGuard, Notify};
use keel::types::ErrorCode;
use keel::types::way::{Refused, Way};
use keel_host::api::{Dest, Host, HostExecutor, Origin};
use keel_hosting_users::api::{HostingHomes, HostingUsers, NOT_A_DIRECTORY};
use keel_system::cron::api::owner;

use crate::api::{
    DocumentRoot, HousedSite, ServedBlock, SiteCertificates, SiteTls, Sites, StandingSite, TlsPair,
    ZoneFailure,
};
use crate::links::Looks;
use crate::problems::{Outdated, Watch, Watched};
use crate::target::Target;
use crate::{PRODUCT, functions, names, overrides, page, site};

pub(crate) const SERVER_TEMPLATE: &str = "panel/nginx-site.conf.j2";
pub(crate) const POOL_TEMPLATE: &str = "panel/php-fpm-pool.conf.j2";
pub(crate) const NGINX_CHECK: &str = "nginx.test";

pub(crate) const NGINX: &str = "nginx";
const VHOSTS: &str = "vhosts";
const CERTS: &str = "certs";
const SERVES_FILES: &str = "    location ~ /\\.(?!well-known/) {\n";
const NO_SOURCES: &str =
    "    location ~* \\.(php[0-9]*|phtml|pht|phps|phar)$ {\n        return 404;\n    }\n";
const DROP_IN_PREFIX: &str = "keel-panel-";
const SOCKETS: &str = "/run/php";
const MODE: &str = "0644";
const BODY_SIZE: &str = "client_max_body_size";
const USER_GONE: &str = "hosting.site.error.user_gone";
pub(crate) const DETACHED: &str = "hosting.site.error.detached";
const OP_WAY: &str = "host.home.way";
const POLICY: &str = "host.error.policy";
const REFUSALS: [&str; 5] = [
    POLICY,
    "host.error.args",
    "host.error.not_found",
    "host.error.unknown_op",
    "host.error.outdated",
];
const SITE_ID: &str = "hosting.site.error.site_id";
const HTTPS_KEPT: &str = "it serves https and the panel holds no certificate of the site; upload the certificate it uses";
const REFRESH_AGAIN: Duration = Duration::from_secs(30);
const REFRESH_AGAIN_MAX: Duration = Duration::from_secs(3600);

pub(crate) type Turn = Arc<Blocks>;

#[derive(Default)]
pub(crate) struct Blocks {
    turn: Mutex<()>,
    outdated: Outdated,
    links: Watched,
    looks: Looks,
    left: std::sync::Mutex<BTreeSet<String>>,
    woken: Notify,
}

impl Blocks {
    async fn lock(&self) -> MutexGuard<'_, ()> {
        self.turn.lock().await
    }

    pub(crate) fn outdated(&self) -> &Outdated {
        &self.outdated
    }

    fn leave(&self, site: &str) {
        self.left
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(site.to_owned());
        self.woken.notify_one();
    }

    fn left(&self) -> BTreeSet<String> {
        mem::take(&mut *self.left.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

enum Settled {
    Served,
    HttpsKept,
    Refused(KeelError),
    Emptied,
    Stuck(KeelError),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Files {
    Keep,
    Prepare,
}

#[derive(Clone, Copy)]
enum Blame {
    Row,
    Field,
}

impl Blame {
    fn on(self, field: &str, error: KeelError) -> KeelError {
        match self {
            Self::Field if error.code() == ErrorCode::Validation => error.field(field),
            Self::Row | Self::Field => error,
        }
    }
}

pub(crate) struct Installed {
    pub(crate) server: Option<String>,
    pub(crate) pool: Option<String>,
}

pub(crate) struct Effects {
    host: Arc<dyn HostExecutor>,
    users: Arc<dyn HostingUsers>,
    homes: Arc<dyn HostingHomes>,
    clock: Arc<dyn Clock>,
    certificates: Option<Arc<dyn SiteCertificates>>,
    caller: Arc<dyn Caller>,
    turn: Turn,
}

impl Effects {
    pub(crate) fn of<P>(call: &Call<P>, turn: &Turn) -> Result<Self> {
        Ok(Self {
            host: call.require::<dyn HostExecutor>()?,
            users: call.require::<dyn HostingUsers>()?,
            homes: call.require::<dyn HostingHomes>()?,
            clock: call.require::<dyn Clock>()?,
            certificates: call.require::<dyn SiteCertificates>().ok(),
            caller: call.require::<dyn Caller>()?,
            turn: Arc::clone(turn),
        })
    }

    fn started(ctx: &Context, turn: &Turn) -> Result<Self> {
        Ok(Self {
            host: ctx.require::<dyn HostExecutor>()?,
            users: ctx.require::<dyn HostingUsers>()?,
            homes: ctx.require::<dyn HostingHomes>()?,
            clock: ctx.require::<dyn Clock>()?,
            certificates: ctx.require::<dyn SiteCertificates>().ok(),
            caller: ctx.require::<dyn Caller>()?,
            turn: Arc::clone(turn),
        })
    }

    pub(crate) async fn apply(
        &self,
        ctx: &AfterContext,
        ids: &[String],
        files: Files,
    ) -> Result<()> {
        self.apply_on(ctx.db()?, origin(ctx), ids, files).await
    }

    async fn apply_on(&self, db: &Db, origin: Origin, ids: &[String], files: Files) -> Result<()> {
        let (emptied, mut first) = self.settle_all(db, &origin, ids, files).await;
        for id in emptied {
            if let Err(error) = self.finish(db, &id).await {
                self.turn.leave(&id);
                first.get_or_insert(error);
            }
        }
        first.map_or(Ok(()), Err)
    }

    async fn settle_all(
        &self,
        db: &Db,
        origin: &Origin,
        ids: &[String],
        files: Files,
    ) -> (Vec<String>, Option<KeelError>) {
        let _turn = self.turn.lock().await;
        let mut emptied = Vec::new();
        let mut first = None;
        for id in ids {
            match self.settle(db, origin, id, files).await {
                Ok(Settled::Served | Settled::HttpsKept) => {}
                Ok(Settled::Refused(error)) => {
                    if files == Files::Keep && error.code() == ErrorCode::Unavailable {
                        self.turn.leave(id);
                    }
                    first.get_or_insert(error);
                }
                Ok(Settled::Emptied) => emptied.push(id.clone()),
                Ok(Settled::Stuck(error)) | Err(error) => {
                    self.turn.leave(id);
                    first.get_or_insert(error);
                }
            }
        }
        if let Err(error) = self.take_down(db, origin, &emptied).await {
            for id in mem::take(&mut emptied) {
                self.turn.leave(&id);
            }
            first.get_or_insert(error);
        }
        (emptied, first)
    }

    async fn take_down(&self, db: &Db, origin: &Origin, ids: &[String]) -> Result<()> {
        let taken_down = self.clear(db, origin, ids).await;
        if let Err(error) = &taken_down {
            self.show_why(db, ids, error).await;
        }
        taken_down
    }

    async fn clear(&self, db: &Db, origin: &Origin, ids: &[String]) -> Result<()> {
        let rows = site::Entity::find()
            .filter(site::Column::Id.is_in(ids))
            .filter(site::Column::State.eq(site::STATE_REMOVING))
            .filter(site::Column::TakenDown.eq(false))
            .order_by_asc(site::Column::Domain)
            .all(db)
            .await?;
        if rows.is_empty() {
            return Ok(());
        }
        clear(&self.host.on(origin.clone()), &rows).await?;
        site::Entity::update_many()
            .col_expr(site::Column::TakenDown, Expr::value(true))
            .col_expr(site::Column::Error, Expr::value(None::<String>))
            .col_expr(site::Column::UpdatedAt, Expr::value(self.clock.now()))
            .filter(site::Column::Id.is_in(rows.into_iter().map(|row| row.id)))
            .filter(site::Column::State.eq(site::STATE_REMOVING))
            .exec(db)
            .await?;
        Ok(())
    }

    async fn show_why(&self, db: &Db, ids: &[String], error: &KeelError) {
        if let Err(unsaved) = self.note(db, ids, error).await {
            tracing::error!(
                error = unsaved.key(),
                detail = detail(&unsaved),
                "the sites being deleted do not show why they wait"
            );
        }
    }

    async fn finish(&self, db: &Db, id: &str) -> Result<()> {
        let deleted = self
            .caller
            .call(
                owner(),
                functions::DELETE,
                json!({ "ids": [id] }),
                CallerOptions::default(),
            )
            .await;
        let Err(error) = deleted else {
            return Ok(());
        };
        if self.note(db, &[id.to_owned()], &error).await? == 0 {
            Ok(())
        } else {
            Err(error)
        }
    }

    async fn note(&self, db: &Db, ids: &[String], error: &KeelError) -> Result<u64> {
        Ok(site::Entity::update_many()
            .col_expr(site::Column::Error, Expr::value(detail(error)))
            .col_expr(site::Column::UpdatedAt, Expr::value(self.clock.now()))
            .filter(site::Column::Id.is_in(ids))
            .filter(site::Column::State.eq(site::STATE_REMOVING))
            .exec(db)
            .await?
            .rows_affected)
    }

    async fn refresh(&self, db: &Db, ids: Vec<String>) -> Vec<String> {
        let request = Id::generate().to_string();
        let origin = Origin::installation(PRODUCT, &request);
        let host = self.host.on(origin.clone());
        if let Err(error) = host.policy().await {
            tracing::error!(
                sites = ids.len(),
                error = error.key(),
                "the host agent did not answer, so the server blocks of the sites wait to be brought up to date"
            );
            self.show_why(db, &ids, &error).await;
            return ids;
        }
        let mut waiting = Vec::new();
        let mut unloaded = Vec::new();
        for id in ids {
            let turn = self.turn.lock().await;
            let row = match site::Entity::find_by_id(&id).one(db).await {
                Ok(Some(row)) => row,
                Ok(None) => {
                    self.turn.outdated.clear(&id);
                    self.turn.links.forget(&id);
                    continue;
                }
                Err(error) => {
                    tracing::error!(
                        site = id,
                        error = %error,
                        "a site could not be read, so its server block stays as it is"
                    );
                    waiting.push(id);
                    continue;
                }
            };
            match self
                .refresh_one(&host, db, &origin, &row, &mut unloaded)
                .await
            {
                Ok(Settled::Served) => {}
                Ok(Settled::HttpsKept) => {
                    let kept = KeelError::new(ErrorCode::Conflict).param("detail", HTTPS_KEPT);
                    self.left_behind(&host, db, &row, &kept).await;
                }
                Ok(Settled::Emptied) => {
                    let taken_down = self.take_down(db, &origin, slice::from_ref(&id)).await;
                    drop(turn);
                    let gone = match taken_down {
                        Ok(()) => self.finish(db, &id).await,
                        Err(error) => Err(error),
                    };
                    if let Err(error) = gone {
                        tracing::error!(
                            site = id,
                            domain = row.domain,
                            error = error.key(),
                            detail = detail(&error),
                            "a site could not be deleted yet; the panel tries again"
                        );
                        waiting.push(id);
                    }
                    continue;
                }
                Ok(Settled::Refused(error) | Settled::Stuck(error)) | Err(error) => {
                    self.left_behind(&host, db, &row, &error).await;
                    waiting.push(id);
                }
            }
            drop(turn);
            self.name_refused_link(db, &row).await;
        }
        if !unloaded.is_empty() {
            let _turn = self.turn.lock().await;
            if let Err(error) = load(&host).await {
                tracing::error!(
                    sites = unloaded.len(),
                    error = error.key(),
                    detail = detail(&error),
                    "nginx was not reloaded, so it may still forward some sites to an earlier address"
                );
                waiting.extend(unloaded);
            }
        }
        self.turn.outdated.tried();
        waiting
    }

    async fn refresh_one(
        &self,
        host: &Host<'_>,
        db: &Db,
        origin: &Origin,
        row: &site::Model,
        unloaded: &mut Vec<String>,
    ) -> Result<Settled> {
        let files = match row.state.as_str() {
            site::STATE_ACTIVE => {
                if self.keeps_https(host, db, row).await? {
                    return Ok(Settled::HttpsKept);
                }
                if !self.write(host, db, row, Blame::Row).await? && forwards(row) {
                    unloaded.push(row.id.clone());
                }
                return Ok(Settled::Served);
            }
            site::STATE_PENDING => Files::Prepare,
            _ => Files::Keep,
        };
        self.settle(db, origin, &row.id, files).await
    }

    async fn keeps_https(&self, host: &Host<'_>, db: &Db, row: &site::Model) -> Result<bool> {
        if row.suspended || forwards(row) {
            return Ok(false);
        }
        let tls = self.tls(db, &row.id).await?;
        if tls.is_some_and(|tls| tls.pair.is_some()) {
            return Ok(false);
        }
        let Some(block) = block_of(host, row).await?.filter(|text| serves_https(text)) else {
            return Ok(false);
        };
        let Some(files) = own_pair(&block) else {
            return Ok(true);
        };
        let listed = host.fs().list(CERTS).await?;
        Ok(files
            .iter()
            .all(|file| listed.iter().any(|entry| entry.name == *file)))
    }

    async fn name_refused_link(&self, db: &Db, row: &site::Model) {
        self.turn.links.set(&row.id, Watch::Due);
        match self.look(db, row).await {
            Ok(Some((user, refused))) => tracing::error!(
                site = row.id,
                domain = row.domain,
                path = refused.path,
                user,
                leads_to = ?refused.target,
                "nginx does not follow a link on the way to a site unless the owner of the link owns its target"
            ),
            Ok(None) => self.turn.links.set(&row.id, Watch::Off),
            Err(error) => unlooked(row, &error),
        }
    }

    pub(crate) async fn look(
        &self,
        db: &Db,
        row: &site::Model,
    ) -> Result<Option<(String, Refused)>> {
        if forwards(row) {
            return Ok(None);
        }
        let (user, home) = match self.owner(db, row).await {
            Err(error) if error.key() == USER_GONE => {
                self.turn.links.set(&row.id, Watch::Off);
                return Ok(None);
            }
            owner => owner?,
        };
        let root = names::root(&row.root)?;
        let path = document_path(&home, &root)?;
        let refused = match self.way(row, &user, &home, &root).await {
            Ok(Way::Open) => return Ok(None),
            Ok(Way::Refused(refused)) => refused,
            Ok(Way::Hidden) => {
                tracing::warn!(
                    site = row.id,
                    domain = row.domain,
                    path,
                    "the panel may not look at the way to a site, so a link nginx does not follow stays unnamed"
                );
                self.turn.links.set(&row.id, Watch::Off);
                return Ok(None);
            }
            Err(error) => {
                return Err(KeelError::new(ErrorCode::Internal)
                    .param("detail", format!("{path}: {error}"))
                    .source(error));
            }
        };
        if self.turn.links.of(&row.id) != Some(Watch::On) {
            let request = Id::generate().to_string();
            let host = self.host.on(Origin::installation(PRODUCT, &request));
            let block = block_of(&host, row).await?;
            if !block.is_some_and(|text| compares_owners(&text, &home)) {
                self.turn.links.set(&row.id, Watch::Off);
                return Ok(None);
            }
            self.turn.links.set(&row.id, Watch::On);
        }
        let path = format!("{home}/{}", refused.path);
        Ok(Some((user, Refused { path, ..refused })))
    }

    async fn way(&self, row: &site::Model, user: &str, home: &str, root: &str) -> io::Result<Way> {
        let looks = &self.turn.looks;
        let seen = looks.way(&row.id, home.to_owned(), root.to_owned()).await?;
        if seen != Way::Hidden {
            return Ok(seen);
        }
        let host = Arc::clone(&self.host);
        let asked = json!({ "user": user, "root": root });
        let told = looks
            .ask(&row.id, async move {
                let request = Id::generate().to_string();
                let host = host.on(Origin::installation(PRODUCT, &request));
                host.op::<Value, Way>(OP_WAY, &asked).await
            })
            .await?;
        told.or_else(|error| {
            if !refuses(&error) {
                let failed = format!("{}: {}", error.key(), detail(&error));
                return Err(io::Error::other(failed));
            }
            tracing::warn!(
                site = row.id,
                domain = row.domain,
                error = error.key(),
                detail = detail(&error),
                "the host agent does not look at the way to a site"
            );
            Ok(Way::Hidden)
        })
    }

    pub(crate) fn links(&self) -> &Watched {
        &self.turn.links
    }

    async fn left_behind(&self, host: &Host<'_>, db: &Db, row: &site::Model, error: &KeelError) {
        if awaits_user(error) {
            tracing::debug!(
                site = row.id,
                domain = row.domain,
                "the server block of a site waits until its hosting user is compared with the host"
            );
            return;
        }
        let unread = match self.lacks_a_guard(host, db, row).await {
            Ok(false) => {
                self.turn.outdated.clear(&row.id);
                tracing::warn!(
                    site = row.id,
                    domain = row.domain,
                    error = error.key(),
                    detail = detail(error),
                    "the server block of a site could not be brought up to date; the block in force has every guard or is not there"
                );
                return;
            }
            Ok(true) => None,
            Err(unread) => Some(detail(&unread)),
        };
        tracing::error!(
            site = row.id,
            domain = row.domain,
            error = error.key(),
            detail = detail(error),
            unread,
            "the server block of a site could not be brought up to date; the older block stays in force, without the guards of this version"
        );
        self.turn.outdated.mark(&row.id, detail(error));
    }

    async fn lacks_a_guard(&self, host: &Host<'_>, db: &Db, row: &site::Model) -> Result<bool> {
        let Some(installed) = block_of(host, row).await? else {
            return Ok(false);
        };
        let (_, home) = self.owner(db, row).await?;
        Ok(unguarded(&installed, &home))
    }

    pub(crate) async fn trial(
        &self,
        db: &Db,
        origin: Origin,
        id: &Id,
        server_config: Option<String>,
        pool_config: Option<String>,
    ) -> Result<()> {
        let _turn = self.turn.lock().await;
        let mut candidate = functions::staying(functions::load(db, id).await?)?;
        if let Some(server_config) = server_config {
            candidate.server_config = server_config;
        }
        if let Some(pool_config) = pool_config {
            candidate.pool_config = pool_config;
        }
        let host = self.host.on(origin.clone());
        let tried = self.render(&host, db, &candidate, Blame::Field).await;
        if tried.is_err() {
            self.settle(db, &origin, &candidate.id, Files::Keep).await?;
        }
        tried
    }

    pub(crate) async fn installed(&self, origin: Origin, row: &site::Model) -> Result<Installed> {
        let _turn = self.turn.lock().await;
        let host = self.host.on(origin);
        let file = file_of(&names::host_name(&row.domain, "domain")?);
        let server = installed_file(&host, &Dest::new(VHOSTS, &file)).await?;
        let pool = match names::php(row.php_applied.as_deref())? {
            Some(version) => installed_file(&host, &Dest::new(&pool_root(&version), &file)).await?,
            None => None,
        };
        Ok(Installed { server, pool })
    }

    async fn settle(&self, db: &Db, origin: &Origin, id: &str, files: Files) -> Result<Settled> {
        let host = self.host.on(origin.clone());
        loop {
            let Some(row) = site::Entity::find_by_id(id).one(db).await? else {
                return Ok(Settled::Served);
            };
            if row.is_removing() && row.target.is_none() {
                return Ok(Settled::Emptied);
            }
            if let Err(error) = self.owner(db, &row).await
                && awaits_user(&error)
            {
                return Ok(Settled::Stuck(error));
            }
            let removing = row.is_removing();
            let unprepared = if !removing && (files == Files::Prepare || lacks_root(&row)) {
                self.unprepared(origin, db, &row).await
            } else {
                None
            };
            let rendered = self.render(&host, db, &row, Blame::Row).await;
            if !self.record(db, &row, unprepared, &rendered).await? {
                continue;
            }
            return Ok(match (rendered, removing) {
                (Ok(()), false) => Settled::Served,
                (Ok(()), true) => Settled::Emptied,
                (Err(error), false) => Settled::Refused(error),
                (Err(error), true) => Settled::Stuck(error),
            });
        }
    }

    async fn record(
        &self,
        db: &Db,
        row: &site::Model,
        unprepared: Option<&'static str>,
        rendered: &Result<()>,
    ) -> Result<bool> {
        let update = site::Entity::update_many()
            .col_expr(site::Column::UpdatedAt, Expr::value(self.clock.now()))
            .filter(site::Column::Id.eq(row.id.as_str()));
        let update = if row.is_removing() {
            update.filter(site::Column::State.eq(site::STATE_REMOVING))
        } else {
            update
                .filter(site::Column::State.ne(site::STATE_REMOVING))
                .filter(match row.target.as_deref() {
                    Some(target) => site::Column::Target.eq(target),
                    None => site::Column::Target.is_null(),
                })
        };
        let update = match rendered {
            Ok(()) if row.is_removing() => update
                .col_expr(site::Column::Target, Expr::value(None::<String>))
                .col_expr(site::Column::Error, Expr::value(None::<String>)),
            Ok(()) => {
                let state = if unprepared.is_some() {
                    site::STATE_ERROR
                } else {
                    site::STATE_ACTIVE
                };
                update
                    .col_expr(site::Column::State, Expr::value(state))
                    .col_expr(
                        site::Column::Error,
                        Expr::value(unprepared.map(str::to_owned)),
                    )
                    .col_expr(site::Column::PhpApplied, Expr::value(row.php.clone()))
            }
            Err(error) => {
                let update = update.col_expr(site::Column::Error, Expr::value(detail(error)));
                if row.is_removing() {
                    update
                } else {
                    update.col_expr(site::Column::State, Expr::value(site::STATE_ERROR))
                }
            }
        };
        Ok(update.exec(db).await?.rows_affected > 0)
    }

    async fn unprepared(
        &self,
        origin: &Origin,
        db: &Db,
        row: &site::Model,
    ) -> Option<&'static str> {
        let error = self.prepare(origin.clone(), db, row).await.err()?;
        tracing::warn!(
            site = row.id,
            root = row.root,
            error = error.key(),
            detail = detail(&error),
            "the document root of a site could not be prepared; its server block is written and the site stays in error"
        );
        Some(if error.key() == NOT_A_DIRECTORY {
            names::ROOT
        } else {
            names::UNPREPARED
        })
    }

    async fn prepare(&self, origin: Origin, db: &Db, row: &site::Model) -> Result<()> {
        let (user, _) = self.owner(db, row).await?;
        let domain = names::host_name(&row.domain, "domain")?;
        let root = names::root(&row.root)?;
        let page = page::starter(&domain, &root)?;
        self.homes
            .prepare(origin, &user, &root, &page)
            .await
            .map(drop)
    }

    async fn owner(&self, db: &Db, row: &site::Model) -> Result<(String, String)> {
        let user_id: Id = row
            .user_id
            .parse()
            .map_err(|_| KeelError::internal(USER_GONE).param("user", row.user_id.as_str()))?;
        let user =
            self.users.get(db, &user_id).await?.ok_or_else(|| {
                KeelError::internal(USER_GONE).param("user", row.user_id.as_str())
            })?;
        let home = user
            .home
            .as_deref()
            .ok_or_else(|| KeelError::internal(USER_GONE).param("user", user.name.as_str()))?;
        if !user.confirmed {
            return Err(
                KeelError::conflict(functions::USER_PENDING).param("user", user.name.as_str())
            );
        }
        let home = names::home(home)?.to_owned();
        Ok((user.name, home))
    }

    async fn render(
        &self,
        host: &Host<'_>,
        db: &Db,
        row: &site::Model,
        blame: Blame,
    ) -> Result<()> {
        if !self.write(host, db, row, blame).await? && forwards(row) {
            load(host).await?;
        }
        Ok(())
    }

    async fn write(
        &self,
        host: &Host<'_>,
        db: &Db,
        row: &site::Model,
        blame: Blame,
    ) -> Result<bool> {
        let removing = row.is_removing();
        let owner = match self.owner(db, row).await {
            Err(error) if removing && row.php.is_none() && error.key() == USER_GONE => None,
            owner => Some(owner?),
        };
        let (user, home) = owner.unzip();
        let domain = names::host_name(&row.domain, "domain")?;
        let aliases = names::aliases(&domain, &row.aliases.0)?;
        let root = home
            .as_deref()
            .map(|home| document_path(home, &row.root))
            .transpose()?;
        let php = names::php(row.php.as_deref())?;
        let applied = names::php(row.php_applied.as_deref())?;
        let file = file_of(&domain);
        let socket = php.as_deref().map(|version| socket_of(&row.id, version));
        let custom = if removing {
            Vec::new()
        } else {
            overrides::server(&row.server_config)?
        };
        let target = row
            .target
            .as_deref()
            .filter(|_| !row.suspended && !removing)
            .map(Target::parse)
            .transpose()?;
        let tls = self.tls(db, &row.id).await?;
        if let (Some(version), Some(socket), Some(user), Some(home)) =
            (php.as_deref(), socket.as_deref(), user, home.as_deref())
        {
            host.template(POOL_TEMPLATE)
                .vars(&json!({
                    "pool": pool_of(&domain),
                    "user": user,
                    "socket": socket,
                    "home": home,
                    "custom": overrides::pool(&row.pool_config)?,
                }))
                .dest(&pool_root(version), &file)
                .mode(MODE)
                .validate(&pool_check(version))
                .reload(&pool_service(version))
                .apply()
                .await
                .map_err(|error| blame.on(overrides::POOL, error))?;
        }
        let served = host
            .template(SERVER_TEMPLATE)
            .vars(&json!({
                "domain": domain,
                "aliases": aliases,
                "home": home,
                "root": root.filter(|_| row.target.is_none() && !removing),
                "socket": socket,
                "suspended": row.suspended,
                "removing": removing,
                "target": target.map(|target| target.vars(overrides::sets(&custom, BODY_SIZE))),
                "acme": tls.as_ref().map(|tls| tls.challenges.as_str()),
                "tls": tls.as_ref().and_then(|tls| tls.pair.as_ref()).map(|pair| json!({
                    "certificate": pair.certificate,
                    "key": pair.key,
                })),
                "custom": custom,
            }))
            .dest(VHOSTS, &file)
            .mode(MODE)
            .validate(NGINX_CHECK)
            .reload(NGINX)
            .apply()
            .await
            .map_err(|error| blame.on(overrides::SERVER, error));
        let (kept, dropped) = if served.is_ok() {
            if self.turn.outdated.clear(&row.id) {
                self.turn.links.set(&row.id, Watch::Due);
            }
            (php.as_deref(), applied.as_deref())
        } else {
            (applied.as_deref(), php.as_deref())
        };
        if let Some(version) = dropped.filter(|version| kept != Some(*version)) {
            remove_pool(host, &file, version).await?;
        }
        served
    }

    async fn tls(&self, db: &Db, site: &str) -> Result<Option<SiteTls>> {
        let Some(source) = &self.certificates else {
            return Ok(None);
        };
        let id: Id = site
            .parse()
            .map_err(|_| KeelError::internal(SITE_ID).param("site", site))?;
        let tls = source.tls(db, &id).await?;
        names::tls_path(&tls.challenges)?;
        if let Some(pair) = &tls.pair {
            names::tls_path(&pair.certificate)?;
            names::tls_path(&pair.key)?;
        }
        Ok(Some(tls))
    }
}

pub(crate) struct Renderer {
    turn: Turn,
    effects: OnceLock<Effects>,
    pool: OnceLock<Db>,
}

impl Renderer {
    pub(crate) fn new(turn: Turn) -> Self {
        Self {
            turn,
            effects: OnceLock::new(),
            pool: OnceLock::new(),
        }
    }

    pub(crate) fn attach(&self, ctx: &Context) -> Result<()> {
        let effects = Effects::started(ctx, &self.turn)?;
        let _ = self.effects.set(effects);
        let _ = self.pool.set(ctx.db());
        Ok(())
    }

    pub(crate) fn attached(&self) -> Result<&Effects> {
        self.effects
            .get()
            .ok_or_else(|| KeelError::internal(DETACHED))
    }

    pub(crate) async fn catch_up(self: Arc<Self>, ctx: Context) -> Result<()> {
        let db = ctx.db();
        let mut waiting: Vec<String> = site::Entity::find()
            .select_only()
            .column(site::Column::Id)
            .order_by_asc(site::Column::Domain)
            .into_tuple()
            .all(&db)
            .await?;
        if waiting.is_empty() {
            self.turn.outdated.tried();
        }
        ctx.spawn(async move {
            let Some(effects) = self.effects.get() else {
                tracing::error!(
                    error = DETACHED,
                    "the server blocks of the sites stay as they are"
                );
                return;
            };
            let mut again = REFRESH_AGAIN;
            loop {
                if !waiting.is_empty() {
                    waiting = effects.refresh(&db, waiting).await;
                }
                let woken = self.turn.woken.notified();
                if waiting.is_empty() {
                    woken.await;
                    again = REFRESH_AGAIN;
                } else if tokio::time::timeout(again, woken).await.is_ok() {
                    again = REFRESH_AGAIN;
                } else {
                    again = (again * 2).min(REFRESH_AGAIN_MAX);
                }
                let left = self.turn.left();
                waiting.retain(|id| !left.contains(id));
                waiting.extend(left);
            }
        });
        Ok(())
    }
}

#[async_trait]
impl Sites for Renderer {
    async fn render(&self, db: &Db, origin: Origin, site: &Id) -> Result<()> {
        let effects = self.attached()?;
        effects
            .apply_on(db, origin, &[site.to_string()], Files::Keep)
            .await
    }

    fn refresh(&self, site: &Id) {
        self.turn.leave(&site.to_string());
    }

    async fn served(&self, db: &Db, origin: Origin, site: &Id) -> Result<Option<ServedBlock>> {
        let effects = self.attached()?;
        let _turn = self.turn.lock().await;
        let Some(row) = site::Entity::find_by_id(site.to_string()).one(db).await? else {
            return Ok(None);
        };
        let host = effects.host.on(origin);
        let block = block_of(&host, &row).await?;
        Ok(block.map(|block| ServedBlock {
            pair: pair_of(&block),
        }))
    }

    async fn document_root(&self, db: &Db, site: &Id) -> Result<Option<DocumentRoot>> {
        let effects = self.attached()?;
        let Some(row) = site::Entity::find_by_id(site.to_string()).one(db).await? else {
            return Ok(None);
        };
        let (user, home) = effects.owner(db, &row).await?;
        Ok(Some(DocumentRoot {
            user,
            path: document_path(&home, &row.root)?,
            root: names::root(&row.root)?,
            home,
        }))
    }

    async fn standing(&self, db: &Db) -> Result<Vec<String>> {
        Ok(site::Entity::find()
            .select_only()
            .column(site::Column::Id)
            .filter(site::Column::State.ne(site::STATE_REMOVING))
            .order_by_asc(site::Column::Domain)
            .into_tuple()
            .all(db)
            .await?)
    }

    async fn standing_in(&self, db: &Db, scope: &AccountScope) -> Result<Vec<StandingSite>> {
        let sites: Vec<(String, String)> = scope
            .apply(site::Entity::find())
            .select_only()
            .column(site::Column::Id)
            .column(site::Column::Domain)
            .filter(site::Column::State.ne(site::STATE_REMOVING))
            .order_by_asc(site::Column::Domain)
            .into_tuple()
            .all(db)
            .await?;
        Ok(sites
            .into_iter()
            .map(|(id, domain)| StandingSite { id, domain })
            .collect())
    }

    async fn of_users(&self, db: &Db, users: &[Id]) -> Result<Vec<HousedSite>> {
        if users.is_empty() {
            return Ok(Vec::new());
        }
        let sites: Vec<(String, String, String, String)> = site::Entity::find()
            .select_only()
            .column(site::Column::Id)
            .column(site::Column::AccountId)
            .column(site::Column::UserId)
            .column(site::Column::Domain)
            .filter(site::Column::UserId.is_in(users.iter().map(ToString::to_string)))
            .filter(site::Column::State.ne(site::STATE_REMOVING))
            .order_by_asc(site::Column::Id)
            .into_tuple()
            .all(db)
            .await?;
        Ok(sites
            .into_iter()
            .map(|(id, account, user, domain)| HousedSite {
                id,
                account,
                user,
                domain,
            })
            .collect())
    }

    async fn taken(&self, db: &Db, names: &[String]) -> Result<Option<String>> {
        functions::held(db, None, names).await
    }

    async fn forwarding(&self, db: &Db, sites: &[String]) -> Result<BTreeSet<String>> {
        Ok(site::Entity::find()
            .select_only()
            .column(site::Column::Id)
            .filter(site::Column::Id.is_in(sites))
            .filter(site::Column::Target.is_not_null())
            .into_tuple::<String>()
            .all(db)
            .await?
            .into_iter()
            .collect())
    }

    async fn php_lacking(
        &self,
        db: &Db,
        origin: Origin,
        sites: &[String],
    ) -> Result<BTreeMap<String, String>> {
        let wanted: Vec<(String, String)> = site::Entity::find()
            .select_only()
            .column(site::Column::Id)
            .column(site::Column::Php)
            .filter(site::Column::Id.is_in(sites))
            .filter(site::Column::Php.is_not_null())
            .filter(site::Column::Target.is_null())
            .into_tuple()
            .all(db)
            .await?;
        if wanted.is_empty() {
            return Ok(BTreeMap::new());
        }
        let host = self.attached()?.host.on(origin);
        let installed: BTreeSet<String> = host
            .services()
            .status()
            .await?
            .into_iter()
            .filter(|service| service.installed)
            .map(|service| service.name)
            .collect();
        Ok(wanted
            .into_iter()
            .filter(|(_, version)| !installed.contains(&pool_service(version)))
            .collect())
    }

    async fn claim(&self, db: &Db, site: &Id) -> Result<()> {
        functions::claim(db, site).await.map(drop)
    }

    async fn taken_down(&self, db: &Db, sites: &[String]) -> Result<BTreeSet<String>> {
        Ok(site::Entity::find()
            .filter(site::Column::Id.is_in(sites))
            .order_by_asc(site::Column::Id)
            .lock_exclusive()
            .all(db)
            .await?
            .into_iter()
            .filter(|row| row.taken_down)
            .map(|row| row.id)
            .collect())
    }

    async fn take_down(&self, origin: Origin, account: &str) -> Result<()> {
        let effects = self.attached()?;
        let db = self
            .pool
            .get()
            .ok_or_else(|| KeelError::internal(DETACHED))?;
        let leaving =
            functions::leave(db, effects.clock.now(), site::Column::AccountId.eq(account)).await?;
        let (_, refused) = effects.settle_all(db, &origin, &leaving, Files::Keep).await;
        refused.map_or(Ok(()), Err)
    }

    async fn zone_failed(&self, db: &Db, site: &Id, error: Option<&str>) -> Result<()> {
        let effects = self.attached()?;
        site::Entity::update_many()
            .col_expr(
                site::Column::ZoneError,
                Expr::value(error.map(str::to_owned)),
            )
            .col_expr(site::Column::UpdatedAt, Expr::value(effects.clock.now()))
            .filter(site::Column::Id.eq(site.to_string()))
            .exec(db)
            .await?;
        Ok(())
    }

    async fn zone_failures(&self, db: &Db) -> Result<Vec<ZoneFailure>> {
        let rows = site::Entity::find()
            .filter(site::Column::ZoneError.is_not_null())
            .filter(site::Column::State.ne(site::STATE_REMOVING))
            .order_by_asc(site::Column::Domain)
            .all(db)
            .await?;
        rows.into_iter()
            .map(|row| {
                let parsed = |id: &str| {
                    id.parse::<Id>()
                        .map_err(|_| KeelError::internal(SITE_ID).param("site", row.id.as_str()))
                };
                Ok(ZoneFailure {
                    site: parsed(&row.id)?,
                    account: parsed(&row.account_id)?,
                    error: row.zone_error.clone().unwrap_or_default(),
                    domain: row.domain,
                })
            })
            .collect()
    }
}

fn awaits_user(error: &KeelError) -> bool {
    error.key() == functions::USER_PENDING
}

pub(crate) fn unlooked(row: &site::Model, error: &KeelError) {
    if awaits_user(error) {
        tracing::debug!(
            site = row.id,
            domain = row.domain,
            "the links on the way to a site wait until its hosting user is compared with the host"
        );
        return;
    }
    tracing::warn!(
        site = row.id,
        domain = row.domain,
        error = error.key(),
        detail = detail(error),
        "the links on the way to a site could not be looked at"
    );
}

pub(crate) fn lacks_root(row: &site::Model) -> bool {
    matches!(row.error.as_deref(), Some(names::ROOT | names::UNPREPARED))
}

async fn installed_file(host: &Host<'_>, dest: &Dest) -> Result<Option<String>> {
    match host.fs().read(dest).await {
        Ok(file) => Ok(Some(file.content)),
        Err(error) if error.code() == ErrorCode::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

async fn block_of(host: &Host<'_>, row: &site::Model) -> Result<Option<String>> {
    let file = file_of(&names::host_name(&row.domain, "domain")?);
    installed_file(host, &Dest::new(VHOSTS, &file)).await
}

fn pair_of(block: &str) -> Option<TlsPair> {
    let path = |directive: &str| {
        block.lines().find_map(|line| {
            line.trim()
                .strip_prefix(directive)?
                .strip_prefix(' ')?
                .strip_suffix(';')
                .map(str::to_owned)
        })
    };
    Some(TlsPair {
        certificate: path("ssl_certificate")?,
        key: path("ssl_certificate_key")?,
    })
}

fn own_pair(block: &str) -> Option<[String; 2]> {
    let pair = pair_of(block)?;
    let own = |path: &str| {
        path.rsplit('/')
            .next()
            .filter(|name| name.starts_with(DROP_IN_PREFIX))
            .map(str::to_owned)
    };
    Some([own(&pair.certificate)?, own(&pair.key)?])
}

fn serves_https(block: &str) -> bool {
    block.lines().map(str::trim).any(|line| {
        line.starts_with("ssl_certificate") || (line.starts_with("listen") && line.contains("443"))
    })
}

fn has_line(block: &str, rule: &str) -> bool {
    block.lines().any(|line| line.trim() == rule)
}

fn link_check(home: &str) -> String {
    format!("disable_symlinks if_not_owner from={home};")
}

fn compares_owners(block: &str, home: &str) -> bool {
    has_line(block, &link_check(home))
}

fn checks_links(block: &str, home: &str) -> bool {
    compares_owners(block, home)
        || has_line(block, "disable_symlinks on;")
        || has_line(block, &format!("disable_symlinks on from={home};"))
}

fn unguarded(block: &str, home: &str) -> bool {
    !checks_links(block, home) || (block.contains(SERVES_FILES) && !block.contains(NO_SOURCES))
}

fn forwards(row: &site::Model) -> bool {
    row.target.is_some() || row.is_removing()
}

async fn clear(host: &Host<'_>, rows: &[site::Model]) -> Result<()> {
    let mut pools: BTreeMap<&str, BTreeSet<String>> = BTreeMap::new();
    for row in rows {
        let file = file_of(&row.domain);
        remove_of(host, VHOSTS, &file, NGINX).await?;
        for version in [&row.php, &row.php_applied].into_iter().flatten() {
            pools.entry(version).or_default().insert(file.clone());
        }
    }
    forget(host, NGINX, NGINX_CHECK).await?;
    for (version, files) in pools {
        let service = pool_service(version);
        let mut reachable = false;
        for file in files {
            reachable |= remove_of(host, &pool_root(version), &file, &service).await?;
        }
        if reachable {
            forget(host, &service, &pool_check(version)).await?;
        }
    }
    Ok(())
}

async fn remove_of(host: &Host<'_>, root: &str, file: &str, service: &str) -> Result<bool> {
    match host.fs().remove(&Dest::new(root, file), false).await {
        Ok(_) => Ok(true),
        Err(error) if error.key() == POLICY && !is_installed(host, service).await? => Ok(false),
        Err(error) => Err(error),
    }
}

async fn forget(host: &Host<'_>, service: &str, check: &str) -> Result<()> {
    match host.services().refresh(service, Some(check)).await {
        Ok(_) => Ok(()),
        Err(error) if error.key() != POLICY && !is_installed(host, service).await? => {
            tracing::warn!(
                service,
                error = error.key(),
                detail = detail(&error),
                "the service of a deleted site is not installed, so nothing is reloaded"
            );
            Ok(())
        }
        Err(error) => Err(error),
    }
}

async fn is_installed(host: &Host<'_>, service: &str) -> Result<bool> {
    Ok(host
        .services()
        .status()
        .await?
        .iter()
        .any(|unit| unit.name == service && unit.installed))
}

async fn load(host: &Host<'_>) -> Result<()> {
    host.services()
        .refresh(NGINX, Some(NGINX_CHECK))
        .await
        .map(drop)
}

fn document_path(home: &str, root: &str) -> Result<String> {
    Ok(format!("{home}/{}", names::root(root)?))
}

async fn remove_pool(host: &Host<'_>, file: &str, version: &str) -> Result<()> {
    if host
        .fs()
        .remove(&Dest::new(&pool_root(version), file), false)
        .await?
    {
        host.services()
            .refresh(&pool_service(version), Some(&pool_check(version)))
            .await?;
    }
    Ok(())
}

fn file_of(domain: &str) -> String {
    format!("{DROP_IN_PREFIX}{domain}.conf")
}

fn pool_of(domain: &str) -> String {
    format!("{DROP_IN_PREFIX}{domain}")
}

fn socket_of(site: &str, version: &str) -> String {
    format!("{SOCKETS}/{DROP_IN_PREFIX}{site}-{version}.sock")
}

fn pool_root(version: &str) -> String {
    format!("pools-{version}")
}

fn pool_service(version: &str) -> String {
    format!("php{version}-fpm")
}

fn pool_check(version: &str) -> String {
    format!("php{version}-fpm.test")
}

fn origin(ctx: &AfterContext) -> Origin {
    Origin::new(PRODUCT, ctx.principal(), ctx.request_id())
}

fn refuses(error: &KeelError) -> bool {
    REFUSALS.contains(&error.key())
}

fn detail(error: &KeelError) -> String {
    error
        .params()
        .get("detail")
        .and_then(Value::as_str)
        .map_or_else(|| error.key().to_owned(), str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_agent_that_is_out_of_reach_busy_or_late_does_not_refuse_the_look() {
        for (key, refused) in [
            ("host.error.policy", true),
            ("host.error.unknown_op", true),
            ("host.error.unreachable", false),
            ("host.error.unavailable", false),
            ("host.error.busy", false),
            ("host.error.timeout", false),
        ] {
            assert_eq!(refuses(&KeelError::unavailable(key)), refused, "{key}");
        }
    }

    #[test]
    fn a_block_needs_the_link_check_and_where_it_serves_files_the_refusal_of_sources() {
        let home = "/home/alice";
        let check = format!("    {}\n", link_check(home));
        assert!(!unguarded(&check, home));
        assert!(!unguarded(
            &format!("{check}{SERVES_FILES}{NO_SOURCES}"),
            home
        ));
        assert!(unguarded(&format!("{check}{SERVES_FILES}"), home));
        assert!(unguarded(&format!("{SERVES_FILES}{NO_SOURCES}"), home));
    }

    #[test]
    fn a_stricter_check_of_the_links_in_a_template_is_enough() {
        let home = "/home/alice";
        for (rule, lacks) in [
            ("disable_symlinks on;", false),
            ("disable_symlinks on from=/home/alice;", false),
            ("disable_symlinks on from=/home/bob;", true),
            ("disable_symlinks off;", true),
            ("# disable_symlinks on;", true),
        ] {
            let block = format!("    {rule}\n");
            assert_eq!(unguarded(&block, home), lacks, "{rule}");
            assert!(!compares_owners(&block, home), "{rule}");
        }
    }

    #[test]
    fn a_block_serves_https_by_its_port_or_its_certificate() {
        assert!(serves_https("    listen [::]:443 ssl;\n"));
        assert!(serves_https("    ssl_certificate /etc/ssl/a.crt;\n"));
        assert!(!serves_https("    listen 80;\n    # listen 443 ssl;\n"));
    }

    #[test]
    fn only_a_pair_with_names_of_the_panel_is_its_own() {
        let block = |name: &str| {
            format!(
                "    ssl_certificate /etc/ssl/{name}.crt;\n    ssl_certificate_key /etc/ssl/{name}.key;\n"
            )
        };
        assert_eq!(
            own_pair(&block("keel/keel-panel-a")),
            Some(["keel-panel-a.crt".to_owned(), "keel-panel-a.key".to_owned()])
        );
        for name in ["example.com", "keel-panel-a/chain"] {
            assert_eq!(own_pair(&block(name)), None, "{name}");
        }
    }

    #[test]
    fn the_files_of_a_site_carry_the_drop_in_prefix_and_the_php_version() {
        assert_eq!(file_of("example.com"), "keel-panel-example.com.conf");
        assert_eq!(pool_of("example.com"), "keel-panel-example.com");
        assert_eq!(
            socket_of("01J9Q3ZK5V6W7X8Y9Z0A1B2C3D", "8.4"),
            "/run/php/keel-panel-01J9Q3ZK5V6W7X8Y9Z0A1B2C3D-8.4.sock"
        );
        assert_eq!(pool_root("8.4"), "pools-8.4");
        assert_eq!(pool_service("8.4"), "php8.4-fpm");
        assert_eq!(pool_check("8.4"), "php8.4-fpm.test");
    }

    #[test]
    fn the_pair_of_a_server_block_is_read_back_only_when_both_files_are_named() {
        let certificate = "    ssl_certificate /etc/ssl/keel/keel-panel-a.crt;\n";
        let key = "    ssl_certificate_key /etc/ssl/keel/keel-panel-a.key;\n";
        assert_eq!(
            pair_of(&format!(
                "server {{\n    listen 443 ssl;\n{certificate}{key}}}\n"
            )),
            Some(TlsPair {
                certificate: "/etc/ssl/keel/keel-panel-a.crt".to_owned(),
                key: "/etc/ssl/keel/keel-panel-a.key".to_owned(),
            })
        );
        for block in ["server {\n    listen 80;\n}\n", certificate, key] {
            assert_eq!(pair_of(block), None, "{block}");
        }
    }
}
