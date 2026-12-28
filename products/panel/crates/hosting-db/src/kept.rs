use std::io;
use std::path::Path;
use std::sync::OnceLock;

use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::sea_orm::sea_query::Expr;
use keel::sdk::sea_orm::{
    ColumnTrait, Condition, EntityTrait, QueryFilter, QueryOrder, UpdateMany,
};
use keel::sdk::system::SecretCipher;
use keel::sdk::{serde_json, tokio};
use keel_host::api::Origin;

use crate::host::{BACKUP_FAILED, NOT_STARTED, begin, commit};
use crate::road::Ways;
use crate::server::LOCAL;
use crate::sizes::SIZES_WAIT;
use crate::survey::{self, AgentSecret, AgentSecrets, bounded};
use crate::{PRODUCT, grant, login};

pub(crate) const SOURCE: &str = "hosting_database.logins";
const FILE: &str = "logins.json";
const METHODS: [&str; 2] = ["mysql_native_password", "ed25519"];
pub(crate) const ABSENT: &str = "hosting.database.error.login_absent";
const ABSENT_KEPT: &str = "hosting.database.error.login_absent_kept";
pub(crate) const THERE: &str = "hosting.database.error.login_there";

pub(crate) struct Former {
    pub(crate) method: String,
    pub(crate) secret: Secret,
}

#[derive(Deserialize, Serialize)]
#[serde(crate = "keel::sdk::serde")]
struct Carried {
    logins: Vec<Sealed>,
}

#[derive(Deserialize, Serialize)]
#[serde(crate = "keel::sdk::serde")]
struct Sealed {
    id: String,
    name: String,
    method: String,
    secret: String,
}

impl Sealed {
    fn told(
        cipher: &dyn SecretCipher,
        row: &login::Model,
        told: &AgentSecret,
    ) -> Result<Option<Self>> {
        let (Some(method), Some(secret)) = (&told.method, &told.secret) else {
            return Ok(None);
        };
        Ok(Some(Self {
            id: row.id.clone(),
            name: row.name.clone(),
            method: method.clone(),
            secret: cipher.seal(secret.expose().as_bytes())?,
        }))
    }

    fn unspent(row: &login::Model) -> Option<Self> {
        Some(Self {
            id: row.id.clone(),
            name: row.name.clone(),
            method: row.kept_method.clone()?,
            secret: row.kept_secret_enc.clone()?,
        })
    }
}

#[derive(Default)]
pub(crate) struct Logins {
    started: OnceLock<Ways>,
}

impl Logins {
    pub(crate) fn start(&self, ctx: &Context) -> Result<()> {
        let _ = self.started.set(Ways::at_start(ctx)?);
        Ok(())
    }

    pub(crate) async fn write(&self, dir: &BackupDir) -> Result<()> {
        let rows = login::Entity::find()
            .filter(ours())
            .filter(standing().add(login::Column::KeptSecretEnc.is_not_null()))
            .order_by_asc(login::Column::Name)
            .all(dir.db())
            .await?;
        if rows.is_empty() {
            return Ok(());
        }
        let answer = self.ask().await;
        let mut logins = Vec::with_capacity(rows.len());
        for row in &rows {
            let on_server = match &answer {
                Ok((cipher, secrets)) => secrets.of(&row.name).map(|told| (*cipher, told)),
                Err(_) => None,
            };
            logins.extend(match on_server {
                Some((cipher, told)) => Sealed::told(cipher, row, told)?,
                None => Sealed::unspent(row),
            });
        }
        let left = rows.len() - logins.len();
        if left > 0 {
            tracing::warn!(
                logins = left,
                reason = ?answer.as_ref().err().map(KeelError::key),
                "the backup of the panel does not carry the passwords of these database users of this server; on a server without them each needs a new one"
            );
        }
        let file = dir.path().join(FILE);
        let list = serde_json::to_vec_pretty(&Carried { logins })?;
        tokio::fs::write(&file, list).await.map_err(|error| {
            KeelError::internal(BACKUP_FAILED)
                .param("file", file.display().to_string())
                .source(error)
        })
    }

    async fn ask(&self) -> Result<(&dyn SecretCipher, AgentSecrets)> {
        let ways = self
            .started
            .get()
            .ok_or_else(|| KeelError::unavailable(NOT_STARTED))?;
        let origin = Origin::installation(PRODUCT, &Id::generate().to_string());
        let secrets = survey::agent_secrets(ways.host.as_ref(), origin);
        Ok((ways.cipher.as_ref(), bounded(SIZES_WAIT, secrets).await?))
    }
}

pub(crate) async fn restore(dir: &BackupDir) -> Result<()> {
    login::Entity::update_many()
        .col_expr(login::Column::Uncompared, Expr::value(true))
        .filter(ours())
        .filter(standing())
        .exec(dir.db())
        .await?;
    let logins = match carried(&dir.path().join(FILE)).await {
        Ok(logins) => logins,
        Err(reason) => {
            tracing::warn!(
                reason = reason.as_str(),
                "the list of the passwords of the database users could not be read from the backup; only the passwords the rows already hold are left"
            );
            return Ok(());
        }
    };
    unkept(login::Entity::update_many())
        .filter(ours())
        .exec(dir.db())
        .await?;
    let mut unused = 0;
    for login in logins {
        if !METHODS.contains(&login.method.as_str()) {
            unused += 1;
            continue;
        }
        let kept = login::Entity::update_many()
            .col_expr(login::Column::KeptMethod, Expr::value(login.method))
            .col_expr(login::Column::KeptSecretEnc, Expr::value(login.secret))
            .filter(ours())
            .filter(login::Column::Id.eq(login.id))
            .filter(login::Column::Name.eq(login.name))
            .exec(dir.db())
            .await?
            .rows_affected;
        if kept == 0 {
            unused += 1;
        }
    }
    if unused > 0 {
        tracing::warn!(
            logins = unused,
            "the backup carries passwords that fit no database user of the panel or a way to sign in this version does not know; they are left out"
        );
    }
    Ok(())
}

async fn carried(file: &Path) -> Result<Vec<Sealed>, String> {
    let text = match tokio::fs::read(file).await {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error.to_string()),
    };
    serde_json::from_slice::<Carried>(&text)
        .map(|carried| carried.logins)
        .map_err(|error| {
            format!(
                "not a list of logins at line {} column {}",
                error.line(),
                error.column()
            )
        })
}

pub(crate) async fn check(ways: &Ways, db: &Db, origin: Origin, now: DateTime<Utc>) -> Result<()> {
    let rows = login::Entity::find()
        .filter(ours())
        .filter(login::Column::Uncompared.eq(true))
        .filter(login::Column::State.ne(login::STATE_PENDING))
        .order_by_asc(login::Column::Name)
        .all(db)
        .await?;
    if rows.is_empty() {
        return Ok(());
    }
    let listed = bounded(SIZES_WAIT, survey::agent_logins(ways.host.as_ref(), origin)).await?;
    for row in &rows {
        if listed.holds(&row.name) {
            let mut found = spent(login::Entity::update_many());
            if unmade(row) && returning(row) {
                found = found
                    .col_expr(login::Column::OnHost, Expr::value(Some(true)))
                    .col_expr(login::Column::Error, Expr::value(THERE))
                    .col_expr(login::Column::Detail, Expr::value(Option::<String>::None))
                    .col_expr(login::Column::UpdatedAt, Expr::value(now));
            }
            as_seen(found, row).exec(db).await?;
        } else if row.on_host == Some(false) {
            let mut missed = compared(login::Entity::update_many());
            if row.kept_secret_enc.is_some() && former(ways.cipher.as_ref(), row).is_none() {
                missed = unkept(missed)
                    .col_expr(login::Column::Error, Expr::value(ABSENT))
                    .col_expr(login::Column::Detail, Expr::value(Option::<String>::None))
                    .col_expr(login::Column::UpdatedAt, Expr::value(now));
            }
            as_seen(missed, row).exec(db).await?;
        } else {
            lose(ways.cipher.as_ref(), db, row, now).await?;
        }
    }
    Ok(())
}

async fn lose(
    cipher: &dyn SecretCipher,
    db: &Db,
    row: &login::Model,
    now: DateTime<Utc>,
) -> Result<()> {
    let update = compared(login::Entity::update_many())
        .col_expr(login::Column::State, Expr::value(login::STATE_ERROR))
        .col_expr(login::Column::Detail, Expr::value(Option::<String>::None))
        .col_expr(login::Column::OnHost, Expr::value(Some(false)))
        .col_expr(login::Column::UpdatedAt, Expr::value(now));
    let kept = former(cipher, row).is_some();
    let update = if kept {
        update.col_expr(login::Column::Error, Expr::value(ABSENT_KEPT))
    } else {
        unkept(update).col_expr(login::Column::Error, Expr::value(ABSENT))
    };
    let tx = begin(db).await?;
    let lost = as_seen(update, row).exec(&tx).await?.rows_affected;
    if lost > 0 {
        grant::Entity::update_many()
            .col_expr(grant::Column::State, Expr::value(grant::STATE_PENDING))
            .col_expr(grant::Column::Error, Expr::value(Option::<String>::None))
            .col_expr(grant::Column::Detail, Expr::value(Option::<String>::None))
            .filter(grant::Column::DatabaseUserId.eq(row.id.as_str()))
            .exec(&tx)
            .await?;
    }
    commit(tx).await?;
    if lost > 0 {
        tracing::warn!(
            login = row.name.as_str(),
            kept,
            "MariaDB of this server does not have a database user of the restored panel"
        );
    }
    Ok(())
}

pub(crate) fn former(cipher: &dyn SecretCipher, row: &login::Model) -> Option<Former> {
    let method = row.kept_method.clone()?;
    let sealed = row.kept_secret_enc.as_deref()?;
    let opened = cipher
        .open(sealed)
        .map_err(|error| error.key().to_owned())
        .and_then(|secret| String::from_utf8(secret).map_err(|_| "not text".to_owned()));
    match opened {
        Ok(secret) => Some(Former {
            method,
            secret: Secret::new(secret),
        }),
        Err(reason) => {
            tracing::warn!(
                login = row.name.as_str(),
                reason = reason.as_str(),
                "the former password of a database user does not open with the key of this installation; the user needs a new one"
            );
            None
        }
    }
}

pub(crate) fn waits(row: &login::Model) -> bool {
    row.on_host == Some(false) && row.kept_secret_enc.is_some()
}

pub(crate) fn returning(row: &login::Model) -> bool {
    row.server_id == LOCAL && (row.kept_secret_enc.is_some() || absent(row))
}

pub(crate) fn trace(row: &login::Model) -> Option<String> {
    absent(row).then(|| ABSENT.to_owned())
}

fn absent(row: &login::Model) -> bool {
    let told = |key: &Option<String>| matches!(key.as_deref(), Some(ABSENT | ABSENT_KEPT));
    unmade(row) && (told(&row.error) || told(&row.detail))
}

fn unmade(row: &login::Model) -> bool {
    row.state == login::STATE_ERROR && row.on_host == Some(false)
}

pub(crate) fn spent(update: UpdateMany<login::Entity>) -> UpdateMany<login::Entity> {
    compared(unkept(update))
}

fn unkept(update: UpdateMany<login::Entity>) -> UpdateMany<login::Entity> {
    update
        .col_expr(
            login::Column::KeptMethod,
            Expr::value(Option::<String>::None),
        )
        .col_expr(
            login::Column::KeptSecretEnc,
            Expr::value(Option::<String>::None),
        )
}

fn compared(update: UpdateMany<login::Entity>) -> UpdateMany<login::Entity> {
    update.col_expr(login::Column::Uncompared, Expr::value(false))
}

fn as_seen(update: UpdateMany<login::Entity>, row: &login::Model) -> UpdateMany<login::Entity> {
    update
        .filter(login::Column::Id.eq(row.id.as_str()))
        .filter(login::Column::State.eq(row.state.as_str()))
        .filter(login::Column::Uncompared.eq(true))
}

fn ours() -> Condition {
    Condition::all()
        .add(login::Column::ServerId.eq(LOCAL))
        .add(login::Column::Origin.eq(login::ORIGIN_CREATED))
}

fn standing() -> Condition {
    Condition::any()
        .add(login::Column::State.eq(login::STATE_ACTIVE))
        .add(login::Column::State.eq(login::STATE_SUSPENDED))
}
