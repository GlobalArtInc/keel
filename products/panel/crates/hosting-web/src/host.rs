use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::sync::OnceLock;
use std::time::Duration;

use keel::prelude::*;
use keel::sdk::sea_orm::sea_query::Expr;
use keel::sdk::sea_orm::{ColumnTrait, DbErr, EntityTrait, QueryFilter, QueryOrder, QuerySelect};
use keel::sdk::system::ContextExt;
use keel::sdk::tokio;
use keel::sdk::tokio::sync::{Mutex, MutexGuard};
use keel::types::ErrorCode;
use keel_host::api::{Dest, Host, HostExecutor, Origin};
use keel_hosting_users::api::HostingUsers;

use crate::api::{DocumentRoot, SiteCertificates, SiteTls, Sites, ZoneFailure};
use crate::links::{self, Refused, Way};
use crate::problems::{self, Marks};
use crate::{PRODUCT, functions, names, overrides, site};

pub(crate) const SERVER_TEMPLATE: &str = "panel/nginx-site.conf.j2";
pub(crate) const POOL_TEMPLATE: &str = "panel/php-fpm-pool.conf.j2";
pub(crate) const NGINX_CHECK: &str = "nginx.test";

const NGINX: &str = "nginx";
const VHOSTS: &str = "vhosts";
const DROP_IN_PREFIX: &str = "keel-panel-";
const SOCKETS: &str = "/run/php";
const MODE: &str = "0644";
const USER_GONE: &str = "hosting.site.error.user_gone";
pub(crate) const DETACHED: &str = "hosting.site.error.detached";
const SITE_ID: &str = "hosting.site.error.site_id";
const NO_SOURCES: &str = "location ~* \\.(php[0-9]*|phtml|pht|phps|phar)$ {";
const REFUSES_ALL: &str = "    location / {\n        return 403;\n    }\n";
const TEMPLATE_BEHIND: &str = "the template panel/nginx-site.conf.j2 in /etc/keel/templates has no rule for the sources of PHP";
const NO_LINK_CHECK: &str = "the template panel/nginx-site.conf.j2 in /etc/keel/templates does not check the links of a site from the home down";
const NEITHER_RULE: &str = "the template panel/nginx-site.conf.j2 in /etc/keel/templates neither checks the links of a site from the home down nor has a rule for the sources of PHP";
const HTTPS_KEPT: &str = "it serves https and the panel holds no certificate of the site; upload the certificate it uses";
const AGAIN: Duration = Duration::from_secs(30);
const AGAIN_MAX: Duration = Duration::from_secs(3600);

pub(crate) type Turn = Arc<Blocks>;

#[derive(Default)]
pub(crate) struct Blocks {
    turn: Mutex<()>,
    outdated: Marks,
    linked: Marks,
}

impl Blocks {
    async fn lock(&self) -> MutexGuard<'_, ()> {
        self.turn.lock().await
    }

    pub(crate) fn outdated(&self) -> &Marks {
        &self.outdated
    }
}

enum Renewal {
    Written,
    HttpsKept,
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

pub(crate) struct Gone {
    domain: String,
    php: Option<String>,
    php_applied: Option<String>,
}

impl From<site::Model> for Gone {
    fn from(row: site::Model) -> Self {
        Self {
            domain: row.domain,
            php: row.php,
            php_applied: row.php_applied,
        }
    }
}

pub(crate) struct Effects {
    host: Arc<dyn HostExecutor>,
    users: Arc<dyn HostingUsers>,
    clock: Arc<dyn Clock>,
    certificates: Option<Arc<dyn SiteCertificates>>,
    turn: Turn,
}

impl Effects {
    pub(crate) fn of<P>(call: &Call<P>, turn: &Turn) -> Result<Self> {
        Ok(Self {
            host: call.require::<dyn HostExecutor>()?,
            users: call.require::<dyn HostingUsers>()?,
            clock: call.require::<dyn Clock>()?,
            certificates: call.require::<dyn SiteCertificates>().ok(),
            turn: Arc::clone(turn),
        })
    }

    fn started(ctx: &Context, turn: &Turn) -> Result<Self> {
        Ok(Self {
            host: ctx.require::<dyn HostExecutor>()?,
            users: ctx.require::<dyn HostingUsers>()?,
            clock: ctx.require::<dyn Clock>()?,
            certificates: ctx.require::<dyn SiteCertificates>().ok(),
            turn: Arc::clone(turn),
        })
    }

    pub(crate) async fn apply(&self, ctx: &AfterContext, ids: &[String]) -> Result<()> {
        self.apply_on(ctx.db()?, origin(ctx), ids).await
    }

    async fn apply_on(&self, db: &Db, origin: Origin, ids: &[String]) -> Result<()> {
        let turn = self.turn.lock().await;
        let host = self.host.on(origin);
        let mut first = None;
        let mut linked = Vec::new();
        for id in ids {
            let Some(row) = site::Entity::find_by_id(id.as_str()).one(db).await? else {
                continue;
            };
            match self.settle(&host, db, &row).await? {
                Some(error) => {
                    first.get_or_insert(error);
                }
                None => {
                    if self.look_again(&host, db, &row).await {
                        linked.push(row);
                    }
                }
            }
        }
        drop(turn);
        for row in &linked {
            self.name_refused_link(db, row).await;
        }
        first.map_or(Ok(()), Err)
    }

    pub(crate) async fn trial(
        &self,
        db: &Db,
        origin: Origin,
        stored: &site::Model,
        candidate: &site::Model,
    ) -> Result<()> {
        let turn = self.turn.lock().await;
        let host = self.host.on(origin);
        let tried = self.render(&host, db, candidate, Blame::Field).await;
        let written = if tried.is_ok() {
            Some(candidate)
        } else {
            let refused = self.settle(&host, db, stored).await?;
            refused.is_none().then_some(stored)
        };
        if let Some(row) = written
            && self.look_again(&host, db, row).await
        {
            drop(turn);
            self.name_refused_link(db, row).await;
        }
        tried
    }

    async fn refresh(&self, db: &Db, ids: &[String]) -> Vec<String> {
        let request = Id::generate().to_string();
        let host = self.host.on(Origin::installation(PRODUCT, &request));
        let mut waiting = Vec::new();
        for (at, id) in ids.iter().enumerate() {
            let turn = self.turn.lock().await;
            let row = match site::Entity::find_by_id(id.as_str()).one(db).await {
                Ok(Some(row)) => row,
                Ok(None) => continue,
                Err(error) => {
                    tracing::error!(
                        site = id,
                        error = %error,
                        "a site could not be read, so its server block waits to be brought up to date"
                    );
                    waiting.push(id.clone());
                    continue;
                }
            };
            let block = match block_of(&host, &row).await {
                Ok(block) => block,
                Err(error) if error.code() == ErrorCode::Unavailable => {
                    tracing::error!(
                        sites = ids.len() - at,
                        error = error.key(),
                        detail = detail(&error),
                        "the host agent does not answer, so the server blocks of the sites wait to be brought up to date"
                    );
                    waiting.extend_from_slice(&ids[at..]);
                    return waiting;
                }
                Err(error) => {
                    self.left_behind(&row, true, &detail(&error));
                    waiting.push(id.clone());
                    continue;
                }
            };
            let block = block.as_deref();
            match self.renew(&host, db, &row, block).await {
                Ok(Renewal::Written) => match self.look(&host, db, &row).await {
                    Some(owners_compared) => {
                        drop(turn);
                        if owners_compared {
                            self.name_refused_link(db, &row).await;
                        }
                    }
                    None => waiting.push(id.clone()),
                },
                Ok(Renewal::HttpsKept) => {
                    let unguarded = self.unguarded(db, &row, block).await;
                    self.left_behind(&row, unguarded, HTTPS_KEPT);
                }
                Err(error) => {
                    let unguarded = self.unguarded(db, &row, block).await;
                    self.left_behind(&row, unguarded, &detail(&error));
                    waiting.push(id.clone());
                }
            }
        }
        self.turn.outdated.tried();
        self.turn.linked.tried();
        waiting
    }

    async fn renew(
        &self,
        host: &Host<'_>,
        db: &Db,
        row: &site::Model,
        block: Option<&str>,
    ) -> Result<Renewal> {
        let pair = self.tls(db, &row.id).await?.and_then(|tls| tls.pair);
        if pair.is_none() && block.is_some_and(serves_https) {
            return Ok(Renewal::HttpsKept);
        }
        if row.state == site::STATE_ACTIVE {
            self.render(host, db, row, Blame::Row).await?;
        } else if let Some(error) = self.settle(host, db, row).await? {
            return Err(error);
        }
        Ok(Renewal::Written)
    }

    fn left_behind(&self, row: &site::Model, unguarded: bool, reason: &str) {
        tracing::error!(
            site = row.id,
            domain = row.domain,
            reason,
            "the server block of a site could not be brought up to date and stays as it is"
        );
        if unguarded {
            self.turn.outdated.mark(&row.id, reason);
        } else {
            self.turn.outdated.clear(&row.id);
        }
    }

    async fn unguarded(&self, db: &Db, row: &site::Model, block: Option<&str>) -> bool {
        let Some(block) = block else {
            return false;
        };
        serves_sources(block)
            || self
                .owner(db, row)
                .await
                .is_ok_and(|(_, home)| !checks_links(block, &home))
    }

    async fn look_again(&self, host: &Host<'_>, db: &Db, row: &site::Model) -> bool {
        self.turn.outdated.marked(&row.id) && self.look(host, db, row).await == Some(true)
    }

    async fn look(&self, host: &Host<'_>, db: &Db, row: &site::Model) -> Option<bool> {
        match self.block_and_home(host, db, row).await {
            Ok((None, _)) => {
                self.turn.outdated.clear(&row.id);
                Some(false)
            }
            Ok((Some(block), home)) => {
                match missing(&block, &home) {
                    _ if row.suspended => {}
                    Some(reason) => {
                        tracing::error!(
                            site = row.id,
                            domain = row.domain,
                            reason,
                            "the server block of a site is written without a rule of this version"
                        );
                        self.turn.outdated.mark(&row.id, reason);
                    }
                    None => self.turn.outdated.clear(&row.id),
                }
                Some(compares_owners(&block, &home))
            }
            Err(error) => {
                tracing::warn!(
                    site = row.id,
                    domain = row.domain,
                    error = error.key(),
                    detail = detail(&error),
                    "the server block of a site was written but could not be read back"
                );
                None
            }
        }
    }

    async fn block_and_home(
        &self,
        host: &Host<'_>,
        db: &Db,
        row: &site::Model,
    ) -> Result<(Option<String>, String)> {
        let block = block_of(host, row).await?;
        let (_, home) = self.owner(db, row).await?;
        Ok((block, home))
    }

    async fn name_refused_link(&self, db: &Db, row: &site::Model) {
        match self.refused_link(db, row).await {
            Ok(Some((user, refused))) => {
                tracing::error!(
                    site = row.id,
                    domain = row.domain,
                    path = refused.path,
                    user,
                    leads_to = ?refused.target,
                    "nginx does not follow a link on the way to a site unless the owner of the link owns its target"
                );
                self.turn.linked.mark(&row.id, &refused.path);
            }
            Ok(None) => {}
            Err(error) => {
                unlooked(row, &error);
                self.turn.linked.mark(&row.id, &row.root);
            }
        }
    }

    async fn refused_link(&self, db: &Db, row: &site::Model) -> Result<Option<(String, Refused)>> {
        let (user, home) = self.owner(db, row).await?;
        let root = names::root(&row.root)?;
        let path = document_path(&home, &root)?;
        let looked = tokio::task::spawn_blocking(move || links::way(&home, &root))
            .await
            .unwrap_or_else(|error| Err(io::Error::other(error)));
        match looked {
            Ok(Way::Open) => Ok(None),
            Ok(Way::Refused(refused)) => Ok(Some((user, refused))),
            Err(error) => Err(KeelError::new(ErrorCode::Internal)
                .param("detail", format!("{path}: {error}"))
                .source(error)),
            Ok(Way::Hidden) => {
                tracing::warn!(
                    site = row.id,
                    domain = row.domain,
                    path,
                    "the panel may not look at the way to a site, so a link nginx does not follow stays unnamed"
                );
                self.turn.linked.clear(&row.id);
                Ok(None)
            }
        }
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

    async fn settle(
        &self,
        host: &Host<'_>,
        db: &Db,
        row: &site::Model,
    ) -> Result<Option<KeelError>> {
        let outcome = self.render(host, db, row, Blame::Row).await;
        let update = site::Entity::update_many()
            .col_expr(site::Column::UpdatedAt, Expr::value(self.clock.now()))
            .filter(site::Column::Id.eq(row.id.as_str()));
        match outcome {
            Ok(()) => {
                update
                    .col_expr(site::Column::State, Expr::value(site::STATE_ACTIVE))
                    .col_expr(site::Column::Error, Expr::value(Option::<String>::None))
                    .col_expr(site::Column::PhpApplied, Expr::value(row.php.clone()))
                    .exec(db)
                    .await?;
                Ok(None)
            }
            Err(error) => {
                update
                    .col_expr(site::Column::State, Expr::value(site::STATE_ERROR))
                    .col_expr(site::Column::Error, Expr::value(detail(&error)))
                    .exec(db)
                    .await?;
                Ok(Some(error))
            }
        }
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
        let (user, home) = self.owner(db, row).await?;
        let domain = names::host_name(&row.domain, "domain")?;
        let aliases = names::aliases(&domain, &row.aliases.0)?;
        let root = document_path(&home, &row.root)?;
        let php = names::php(row.php.as_deref())?;
        let applied = names::php(row.php_applied.as_deref())?;
        let file = file_of(&domain);
        let socket = php.as_deref().map(|version| socket_of(&row.id, version));
        let tls = self.tls(db, &row.id).await?;
        if let (Some(version), Some(socket)) = (php.as_deref(), socket.as_deref()) {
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
                "root": root,
                "socket": socket,
                "suspended": row.suspended,
                "acme": tls.as_ref().map(|tls| tls.challenges.as_str()),
                "tls": tls.as_ref().and_then(|tls| tls.pair.as_ref()).map(|pair| json!({
                    "certificate": pair.certificate,
                    "key": pair.key,
                })),
                "custom": overrides::server(&row.server_config)?,
            }))
            .dest(VHOSTS, &file)
            .mode(MODE)
            .validate(NGINX_CHECK)
            .reload(NGINX)
            .apply()
            .await
            .map_err(|error| blame.on(overrides::SERVER, error));
        let (kept, dropped) = if served.is_ok() {
            (php.as_deref(), applied.as_deref())
        } else {
            (applied.as_deref(), php.as_deref())
        };
        if let Some(version) = dropped.filter(|version| kept != Some(*version)) {
            remove_pool(host, &file, version).await?;
        }
        served?;
        Ok(())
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

    pub(crate) async fn remove(&self, ctx: &AfterContext, sites: &[Gone]) -> Result<()> {
        let _turn = self.turn.lock().await;
        let host = self.host.on(origin(ctx));
        let mut pools: BTreeMap<&str, BTreeSet<String>> = BTreeMap::new();
        for site in sites {
            for version in [&site.php, &site.php_applied].into_iter().flatten() {
                pools
                    .entry(version.as_str())
                    .or_default()
                    .insert(file_of(&site.domain));
            }
        }
        let mut removed = false;
        for site in sites {
            let file = file_of(&site.domain);
            removed |= host.fs().remove(&Dest::new(VHOSTS, &file), false).await?;
        }
        let mut emptied = Vec::new();
        for (version, files) in pools {
            let mut gone = false;
            for file in files {
                gone |= host
                    .fs()
                    .remove(&Dest::new(&pool_root(version), &file), false)
                    .await?;
            }
            if gone {
                emptied.push(version);
            }
        }
        if removed {
            host.services().reload(NGINX, Some(NGINX_CHECK)).await?;
        }
        for version in emptied {
            host.services()
                .reload(&pool_service(version), Some(&pool_check(version)))
                .await?;
        }
        Ok(())
    }
}

pub(crate) struct Renderer {
    turn: Turn,
    effects: OnceLock<Effects>,
}

impl Renderer {
    pub(crate) fn new(turn: Turn) -> Self {
        Self {
            turn,
            effects: OnceLock::new(),
        }
    }

    pub(crate) fn attach(&self, ctx: &Context) -> Result<()> {
        let effects = Effects::started(ctx, &self.turn)?;
        let _ = self.effects.set(effects);
        Ok(())
    }

    pub(crate) async fn refused_links(
        &self,
        db: &Db,
    ) -> Result<Vec<(site::Model, String, Refused)>> {
        let effects = self
            .effects
            .get()
            .ok_or_else(|| KeelError::unavailable(DETACHED))?;
        let mut refused = Vec::new();
        for row in problems::rows(db, &self.turn.linked.reasons()?).await? {
            match effects.refused_link(db, &row).await {
                Ok(Some((user, link))) => refused.push((row, user, link)),
                Ok(None) => {}
                Err(error) => {
                    unlooked(&row, &error);
                    if error.key() != USER_GONE {
                        return Err(error);
                    }
                }
            }
        }
        Ok(refused)
    }

    pub(crate) fn catch_up(self: Arc<Self>, ctx: &Context) {
        let db = ctx.db();
        ctx.spawn(async move {
            let Some(effects) = self.effects.get() else {
                tracing::error!(
                    error = DETACHED,
                    "the server blocks of the sites stay as they are"
                );
                return;
            };
            let mut pause = AGAIN;
            let mut waiting = loop {
                match standing(&db).await {
                    Ok(ids) => break ids,
                    Err(error) => tracing::error!(
                        error = %error,
                        "the sites could not be listed, so their server blocks wait to be brought up to date"
                    ),
                }
                rest(&mut pause).await;
            };
            loop {
                waiting = effects.refresh(&db, &waiting).await;
                if waiting.is_empty() {
                    return;
                }
                rest(&mut pause).await;
            }
        });
    }
}

async fn standing(db: &Db) -> Result<Vec<String>, DbErr> {
    site::Entity::find()
        .select_only()
        .column(site::Column::Id)
        .order_by_asc(site::Column::Domain)
        .into_tuple()
        .all(db)
        .await
}

async fn rest(pause: &mut Duration) {
    tokio::time::sleep(*pause).await;
    *pause = (*pause * 2).min(AGAIN_MAX);
}

#[async_trait]
impl Sites for Renderer {
    async fn render(&self, db: &Db, origin: Origin, site: &Id) -> Result<()> {
        let effects = self
            .effects
            .get()
            .ok_or_else(|| KeelError::internal(DETACHED))?;
        effects.apply_on(db, origin, &[site.to_string()]).await
    }

    async fn document_root(&self, db: &Db, site: &Id) -> Result<Option<DocumentRoot>> {
        let effects = self
            .effects
            .get()
            .ok_or_else(|| KeelError::internal(DETACHED))?;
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

    async fn taken(&self, db: &Db, names: &[String]) -> Result<Option<String>> {
        functions::held(db, None, names).await
    }

    async fn zone_failed(&self, db: &Db, site: &Id, error: Option<&str>) -> Result<()> {
        let effects = self
            .effects
            .get()
            .ok_or_else(|| KeelError::internal(DETACHED))?;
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

fn serves_sources(block: &str) -> bool {
    !block.contains(REFUSES_ALL) && !block.lines().any(|line| line.trim() == NO_SOURCES)
}

fn unlooked(row: &site::Model, error: &KeelError) {
    tracing::warn!(
        site = row.id,
        domain = row.domain,
        error = error.key(),
        detail = detail(error),
        "the links on the way to a site could not be looked at"
    );
}

fn compares_owners(block: &str, home: &str) -> bool {
    has_line(
        block,
        &format!("disable_symlinks if_not_owner from={home};"),
    )
}

fn checks_links(block: &str, home: &str) -> bool {
    compares_owners(block, home)
        || has_line(block, "disable_symlinks on;")
        || has_line(block, &format!("disable_symlinks on from={home};"))
}

fn has_line(block: &str, rule: &str) -> bool {
    block.lines().any(|line| line.trim() == rule)
}

fn missing(block: &str, home: &str) -> Option<&'static str> {
    match (checks_links(block, home), serves_sources(block)) {
        (true, false) => None,
        (true, true) => Some(TEMPLATE_BEHIND),
        (false, false) => Some(NO_LINK_CHECK),
        (false, true) => Some(NEITHER_RULE),
    }
}

fn serves_https(block: &str) -> bool {
    block.lines().map(str::trim).any(|line| {
        line.starts_with("ssl_certificate") || (line.starts_with("listen") && line.contains("443"))
    })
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
            .reload(&pool_service(version), Some(&pool_check(version)))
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

    const SHIPPED: &str = include_str!("../templates/panel/nginx-site.conf.j2");

    #[test]
    fn a_block_serves_sources_without_the_rule_unless_it_refuses_everything() {
        assert!(!serves_sources(SHIPPED));
        let older = SHIPPED.replace(REFUSES_ALL, "");
        assert_ne!(older, SHIPPED);
        assert!(!serves_sources(&older));
        let older = older.replace(NO_SOURCES, "location /none {");
        assert!(serves_sources(&older));
        assert!(serves_sources(&format!("{older}    # {NO_SOURCES}\n")));
        assert!(!serves_sources(&format!("{older}{REFUSES_ALL}")));
    }

    #[test]
    fn the_reason_names_what_a_template_of_the_operator_lacks() {
        let shipped = SHIPPED.replace("{{ home }}", "/var/www/a");
        let older = shipped.replace(REFUSES_ALL, "").replace(NO_SOURCES, "");
        assert_eq!(missing(&shipped, "/var/www/a"), None);
        assert_eq!(missing(&older, "/var/www/a"), Some(TEMPLATE_BEHIND));
        assert_eq!(missing(&shipped, "/var/www/b"), Some(NO_LINK_CHECK));
        assert_eq!(missing(&older, "/var/www/b"), Some(NEITHER_RULE));
    }

    #[test]
    fn a_stricter_check_of_the_links_in_a_template_is_enough() {
        let with = |rule| SHIPPED.replace("disable_symlinks if_not_owner from={{ home }};", rule);
        for rule in [
            "disable_symlinks on;",
            "disable_symlinks on from=/var/www/a;",
        ] {
            assert_eq!(missing(&with(rule), "/var/www/a"), None, "{rule}");
            assert!(!compares_owners(&with(rule), "/var/www/a"), "{rule}");
        }
        for rule in [
            "disable_symlinks off;",
            "disable_symlinks on from=/var/www/b;",
        ] {
            let lacks = missing(&with(rule), "/var/www/a");
            assert_eq!(lacks, Some(NO_LINK_CHECK), "{rule}");
        }
    }

    #[test]
    fn a_block_serves_https_by_its_port_or_its_certificate() {
        assert!(serves_https("    listen [::]:443 ssl;\n"));
        assert!(serves_https("    ssl_certificate /etc/ssl/a.crt;\n"));
        assert!(!serves_https("    listen 80;\n    # listen 443 ssl;\n"));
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
}
