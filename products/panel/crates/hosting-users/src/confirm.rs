use std::collections::BTreeMap;
use std::time::Duration;

use keel::prelude::*;
use keel::sdk::sea_orm::sea_query::Expr;
use keel::sdk::sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder};
use keel::sdk::tokio;
use keel::types::ErrorCode;
use keel_host::api::{AccountState, HostExecutor, Origin, User, Users};

use crate::host::failed;
use crate::{PRODUCT, user};

const SOURCE: &str = "hosting.confirmed";
pub(crate) const MISSING: &str = "hosting.user.error.missing";
pub(crate) const TAKEN: &str = "hosting.user.error.taken";
const PAUSE: Duration = Duration::from_secs(2);
const UNANSWERED_MAX: Duration = Duration::from_secs(300);
const UNCLEAR_MAX: Duration = Duration::from_secs(3600);

#[derive(Clone, Copy)]
enum Standing {
    Ours(u32),
    Missing,
    Taken,
    Unclear,
}

pub(crate) fn source() -> BackupSource {
    BackupSource::new(SOURCE, |_| async { Ok(()) })
        .restore(|_| async { Ok(()) })
        .forget("hosting_user", "confirmed")
        .forget("hosting_user_removal", "confirmed")
}

pub(crate) async fn follow(host: Arc<dyn HostExecutor>, clock: Arc<dyn Clock>, db: Db) {
    let mut pause = PAUSE;
    let mut told = None;
    loop {
        let left = confirm(host.as_ref(), clock.as_ref(), &db).await;
        if left.as_ref().is_ok_and(Vec::is_empty) {
            return;
        }
        let seen = left
            .as_ref()
            .cloned()
            .map_err(|error| error.key().to_owned());
        if told.as_ref() != Some(&seen) {
            match &left {
                Ok(names) => tracing::warn!(
                    users = names.len(),
                    first = names.first().map(String::as_str),
                    "it is not clear yet whether these restored hosting users are on this host; they stay as they are and are looked up again"
                ),
                Err(error) => tracing::warn!(
                    error = %error,
                    "the restored hosting users could not be compared with this host; they stay as they are and are looked up again"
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

async fn confirm(host: &dyn HostExecutor, clock: &dyn Clock, db: &Db) -> Result<Vec<String>> {
    let waiting = user::Entity::find()
        .filter(user::not_compared())
        .order_by_asc(user::Column::Name)
        .all(db)
        .await?;
    if waiting.is_empty() {
        return Ok(Vec::new());
    }
    let request = Id::generate().to_string();
    let host = host.on(Origin::installation(PRODUCT, &request));
    let users = host.users();
    let listed: BTreeMap<String, User> = users
        .list()
        .await?
        .into_iter()
        .map(|found| (found.name.clone(), found))
        .collect();
    let mut left = Vec::new();
    for row in &waiting {
        let standing = match listed.get(&row.name) {
            Some(found) if row.home.as_deref() == Some(found.home.as_str()) => {
                Standing::Ours(found.uid)
            }
            Some(_) => Standing::Taken,
            None => unlisted(&users, &row.name).await?,
        };
        if !settle(db, clock, row, standing).await? {
            left.push(row.name.clone());
        }
    }
    Ok(left)
}

async fn unlisted(users: &Users<'_>, name: &str) -> Result<Standing> {
    let check = match users.check(name).await {
        Ok(check) => check,
        Err(error) if error.code() == ErrorCode::Unavailable => return Err(error),
        Err(error) => {
            tracing::debug!(
                user = name,
                error = %error,
                "the host agent did not say whether a restored hosting user is there"
            );
            return Ok(Standing::Unclear);
        }
    };
    if !check.valid || check.reserved {
        tracing::debug!(
            user = name,
            valid = check.valid,
            reserved = check.reserved,
            "the host agent does not take the name of a restored hosting user and says nothing of its account"
        );
        return Ok(Standing::Unclear);
    }
    Ok(match check.account {
        Some(AccountState::Free) => Standing::Missing,
        Some(AccountState::Foreign) => Standing::Taken,
        Some(AccountState::Ours) | None => Standing::Unclear,
    })
}

async fn settle(db: &Db, clock: &dyn Clock, row: &user::Model, standing: Standing) -> Result<bool> {
    let update = user::Entity::update_many()
        .col_expr(user::Column::Confirmed, Expr::value(true))
        .filter(user::Column::Id.eq(row.id.as_str()))
        .filter(user::Column::State.eq(row.state.as_str()))
        .filter(user::Column::Confirmed.eq(false));
    let error = match standing {
        Standing::Unclear => return Ok(false),
        Standing::Ours(uid) => {
            let kept = update
                .col_expr(user::Column::Uid, Expr::value(i64::from(uid)))
                .col_expr(user::Column::Behind, Expr::value(true));
            return Ok(kept.exec(db).await?.rows_affected > 0);
        }
        Standing::Missing => MISSING,
        Standing::Taken => TAKEN,
    };
    let lost = failed(update, error, Some(false))
        .col_expr(user::Column::UpdatedAt, Expr::value(clock.now()))
        .exec(db)
        .await?
        .rows_affected
        > 0;
    if lost {
        tracing::warn!(
            user = row.name.as_str(),
            error,
            "a restored hosting user is not on this host as the panel made it; it waits for a person"
        );
    }
    Ok(lost)
}
