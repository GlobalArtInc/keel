use std::collections::BTreeSet;
use std::time::Duration;

use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::sea_orm::sea_query::Expr;
use keel::sdk::sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder};
use keel::sdk::system::ContextExt;
use keel::sdk::tokio;
use keel::types::ErrorCode;
use keel_host::api::{Dest, Origin};
use keel_hosting_web::api::TlsPair;

use crate::PRODUCT;
use crate::certificate::{self, KIND_ACME, STATE_ACTIVE, STATE_ERROR, STATE_PENDING};
use crate::config::CertificateConfig;
use crate::install::{CERTS, CHAIN_SUFFIX, Installer, KEY_SUFFIX, Store, parse_id};
use crate::pem;

const SOURCE: &str = "hosting_certificate.confirmed";
pub(crate) const AWAITED: &str = "hosting.certificate.error.awaited";
const LOST: &str = "hosting.certificate.error.lost";
const PAUSE: Duration = Duration::from_secs(2);
const UNANSWERED_MAX: Duration = Duration::from_secs(300);
const UNCLEAR_MAX: Duration = Duration::from_secs(3600);

enum Standing {
    Here,
    InForce {
        stem: String,
        not_after: DateTime<Utc>,
    },
    Gone,
}

pub(crate) fn source() -> BackupSource {
    BackupSource::new(SOURCE, |_| async { Ok(()) })
        .restore(|_| async { Ok(()) })
        .forget("hosting_certificate", "confirmed")
}

pub(crate) fn start(ctx: &Context, store: &Arc<Store>) -> Result<()> {
    ctx.spawn(follow(Installer::started(ctx, store)?, ctx.db()));
    Ok(())
}

async fn follow(installer: Installer, db: Db) {
    let mut pause = PAUSE;
    let mut told = None;
    loop {
        let left = confirm(&installer, &db).await;
        if left.as_ref().is_ok_and(Vec::is_empty) {
            return;
        }
        let seen = left
            .as_ref()
            .cloned()
            .map_err(|error| error.key().to_owned());
        if told.as_ref() != Some(&seen) {
            match &left {
                Ok(domains) => tracing::warn!(
                    certificates = domains.len(),
                    first = domains.first().map(String::as_str),
                    "it is not clear yet which files these restored certificates have on this host; they stay as they are and are looked up again"
                ),
                Err(error) => tracing::warn!(
                    error = %error,
                    "the restored certificates could not be compared with this host; they stay as they are and are looked up again"
                ),
            }
            told = Some(seen);
        }
        let longest = if left.is_ok() {
            UNCLEAR_MAX
        } else {
            UNANSWERED_MAX
        };
        tokio::time::sleep(pause.min(longest)).await;
        pause = (pause * 2).min(longest);
    }
}

async fn confirm(installer: &Installer, db: &Db) -> Result<Vec<String>> {
    let _turn = installer.store().turn().await;
    let waiting = certificate::Entity::find()
        .filter(certificate::Column::Confirmed.eq(false))
        .filter(certificate::Column::Installed.is_not_null())
        .order_by_asc(certificate::Column::Domain)
        .all(db)
        .await?;
    if waiting.is_empty() {
        return Ok(Vec::new());
    }
    let request = Id::generate().to_string();
    let origin = Origin::installation(PRODUCT, &request);
    let listed: BTreeSet<String> = installer
        .host()
        .on(origin.clone())
        .fs()
        .list(CERTS)
        .await?
        .into_iter()
        .map(|entry| entry.name)
        .collect();
    let mut left = Vec::new();
    for row in &waiting {
        let Some(installed) = row.installed.as_deref() else {
            continue;
        };
        match standing(installer, db, &origin, &listed, row, installed).await {
            Ok(standing) => settle(installer, db, row, installed, standing).await?,
            Err(error) if error.code() == ErrorCode::Unavailable => return Err(error),
            Err(error) => {
                tracing::debug!(
                    domain = row.domain,
                    error = %error,
                    "the host agent did not say which pair the server block of a restored certificate serves"
                );
                left.push(row.domain.clone());
            }
        }
    }
    Ok(left)
}

async fn standing(
    installer: &Installer,
    db: &Db,
    origin: &Origin,
    listed: &BTreeSet<String>,
    row: &certificate::Model,
    installed: &str,
) -> Result<Standing> {
    if whole(listed, installed) {
        return Ok(Standing::Here);
    }
    let served = installer
        .sites()
        .served(db, origin.clone(), &parse_id(&row.site_id)?)
        .await?
        .and_then(|block| block.pair);
    let config = installer.store().config()?;
    let Some(stem) = served
        .and_then(|pair| stem_of(config, &pair))
        .filter(|stem| whole(listed, stem))
    else {
        return Ok(Standing::Gone);
    };
    let chain = installer
        .host()
        .on(origin.clone())
        .fs()
        .read(&Dest::new(CERTS, &format!("{stem}{CHAIN_SUFFIX}")))
        .await?;
    Ok(Standing::InForce {
        not_after: pem::expiry(&chain.content)?,
        stem,
    })
}

async fn settle(
    installer: &Installer,
    db: &Db,
    row: &certificate::Model,
    installed: &str,
    standing: Standing,
) -> Result<()> {
    let update = certificate::Entity::update_many()
        .col_expr(certificate::Column::Confirmed, Expr::value(true))
        .filter(certificate::Column::Id.eq(row.id.as_str()))
        .filter(certificate::Column::Installed.eq(installed))
        .filter(certificate::Column::Confirmed.eq(false));
    let now = installer.store().now()?;
    let (stem, not_after, gone) = match standing {
        Standing::Here => {
            update.exec(db).await?;
            return Ok(());
        }
        Standing::InForce { stem, not_after } => (Some(stem), Some(not_after), false),
        Standing::Gone => (None, None, true),
    };
    let update = update
        .col_expr(certificate::Column::Installed, Expr::value(stem))
        .col_expr(certificate::Column::NotAfter, Expr::value(not_after))
        .col_expr(certificate::Column::UpdatedAt, Expr::value(now));
    let update = match (gone, row.kind.as_str()) {
        (false, _) => update
            .col_expr(certificate::Column::State, Expr::value(STATE_ACTIVE))
            .col_expr(certificate::Column::Error, Expr::value(None::<String>))
            .col_expr(
                certificate::Column::ReissueAt,
                Expr::value(None::<DateTime<Utc>>),
            )
            .col_expr(certificate::Column::ReissueTries, Expr::value(0)),
        (true, KIND_ACME) => update
            .col_expr(certificate::Column::State, Expr::value(STATE_PENDING))
            .col_expr(certificate::Column::Error, Expr::value(AWAITED))
            .col_expr(certificate::Column::ReissueAt, Expr::value(Some(now)))
            .col_expr(certificate::Column::ReissueTries, Expr::value(0)),
        (true, _) => update
            .col_expr(certificate::Column::State, Expr::value(STATE_ERROR))
            .col_expr(certificate::Column::Error, Expr::value(LOST)),
    };
    if update.exec(db).await?.rows_affected == 0 {
        return Ok(());
    }
    if gone {
        tracing::warn!(
            domain = row.domain,
            kind = row.kind,
            "the files of a restored certificate are not on this host; its site is served without TLS until it has a certificate again"
        );
    } else {
        tracing::info!(
            domain = row.domain,
            "a restored certificate takes the newer pair its server block already serves"
        );
    }
    installer.sites().refresh(&parse_id(&row.site_id)?);
    Ok(())
}

fn whole(listed: &BTreeSet<String>, stem: &str) -> bool {
    [CHAIN_SUFFIX, KEY_SUFFIX]
        .iter()
        .all(|suffix| listed.contains(&format!("{stem}{suffix}")))
}

fn stem_of(config: &CertificateConfig, pair: &TlsPair) -> Option<String> {
    let stem = pair
        .certificate
        .strip_prefix(&config.cert_path(""))?
        .strip_suffix(CHAIN_SUFFIX)?;
    (pair.key == config.cert_path(&format!("{stem}{KEY_SUFFIX}"))).then(|| stem.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_whole_pair_of_the_root_of_the_module_has_a_stem() {
        let config = CertificateConfig::default();
        let pair = |certificate: &str, key: &str| TlsPair {
            certificate: certificate.to_owned(),
            key: key.to_owned(),
        };
        assert_eq!(
            stem_of(
                &config,
                &pair(
                    "/etc/ssl/keel/keel-panel-a.crt",
                    "/etc/ssl/keel/keel-panel-a.key"
                )
            )
            .as_deref(),
            Some("keel-panel-a")
        );
        for (certificate, key) in [
            (
                "/etc/ssl/keel/keel-panel-a.crt",
                "/etc/ssl/keel/keel-panel-b.key",
            ),
            (
                "/etc/ssl/other/keel-panel-a.crt",
                "/etc/ssl/other/keel-panel-a.key",
            ),
        ] {
            assert_eq!(stem_of(&config, &pair(certificate, key)), None);
        }
        let listed = BTreeSet::from(["keel-panel-a.crt".to_owned()]);
        assert!(!whole(&listed, "keel-panel-a"));
    }
}
