pub mod functions;

use keel_sdk::async_trait::async_trait;
use keel_sdk::chrono::{DateTime, Utc};
use keel_sdk::sea_orm::sea_query::{Expr, OnConflict, SimpleExpr};
use keel_sdk::sea_orm::{ColumnTrait, EntityTrait, QueryFilter, Set};
use keel_sdk::system::{Address, AddressSource};
use keel_sdk::{Db, Id, Result};

use super::entity::principal_address;

const KIND_EMAIL: &str = "email";

pub async fn row(db: &Db, principal: Id) -> Result<Option<principal_address::Model>> {
    Ok(
        principal_address::Entity::find_by_id((principal.to_string(), KIND_EMAIL.to_owned()))
            .one(db)
            .await?,
    )
}

pub async fn store(
    db: &Db,
    principal: Id,
    value: &str,
    verified_at: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
) -> Result<()> {
    let stored = |column| Expr::col((principal_address::Entity, column));
    let previous: SimpleExpr = match verified_at {
        Some(_) => Expr::value(None::<String>),
        None => Expr::case(
            stored(principal_address::Column::VerifiedAt).is_not_null(),
            stored(principal_address::Column::Value),
        )
        .finally(stored(principal_address::Column::Previous))
        .into(),
    };
    principal_address::Entity::insert(principal_address::ActiveModel {
        principal_id: Set(principal.to_string()),
        kind: Set(KIND_EMAIL.to_owned()),
        value: Set(value.to_owned()),
        verified_at: Set(verified_at),
        updated_at: Set(now),
        previous: Set(None),
    })
    .on_conflict(
        OnConflict::columns([
            principal_address::Column::PrincipalId,
            principal_address::Column::Kind,
        ])
        .update_columns([
            principal_address::Column::Value,
            principal_address::Column::VerifiedAt,
            principal_address::Column::UpdatedAt,
        ])
        .value(principal_address::Column::Previous, previous)
        .to_owned(),
    )
    .exec(db)
    .await?;
    Ok(())
}

pub async fn confirm(db: &Db, principal: Id, value: &str, now: DateTime<Utc>) -> Result<bool> {
    let updated = principal_address::Entity::update_many()
        .col_expr(principal_address::Column::VerifiedAt, Expr::value(now))
        .col_expr(
            principal_address::Column::Previous,
            Expr::value(None::<String>),
        )
        .filter(principal_address::Column::PrincipalId.eq(principal.to_string()))
        .filter(principal_address::Column::Kind.eq(KIND_EMAIL))
        .filter(principal_address::Column::Value.eq(value))
        .exec(db)
        .await?;
    Ok(updated.rows_affected > 0)
}

pub async fn last_confirmed(db: &Db, principal: Id) -> Result<Option<String>> {
    Ok(row(db, principal)
        .await?
        .and_then(|row| match row.verified_at {
            Some(_) => Some(row.value),
            None => row.previous,
        }))
}

pub struct Addresses;

#[async_trait]
impl AddressSource for Addresses {
    async fn email(&self, principal: Id, db: &Db) -> Result<Option<Address>> {
        Ok(row(db, principal).await?.map(|row| Address {
            value: row.value,
            verified: row.verified_at.is_some(),
        }))
    }

    async fn last_confirmed(&self, principal: Id, db: &Db) -> Result<Option<String>> {
        last_confirmed(db, principal).await
    }
}

#[cfg(test)]
mod tests {
    use keel_testkit::{Harness, Who, tokio};

    use super::*;

    #[tokio::test]
    async fn the_confirmed_address_is_kept_until_another_one_is_confirmed() {
        let harness = Harness::new().module(&crate::auth::MODULE).boot().await;
        let db = Db::from_connection(harness.db().clone());
        let now = harness.clock().now();
        let a1 = harness.principal(Who::A1).id;
        for (value, verified, confirmed, previous, last) in [
            ("first", false, false, None, None),
            ("second", false, false, None, None),
            ("second", false, true, None, Some("second")),
            ("third", false, false, Some("second"), Some("second")),
            ("fourth", false, false, Some("second"), Some("second")),
            ("fourth", false, true, None, Some("fourth")),
            ("fifth", false, false, Some("fourth"), Some("fourth")),
            ("sixth", true, false, None, Some("sixth")),
        ] {
            if confirmed {
                assert!(confirm(&db, a1, value, now).await.expect("confirms"));
            } else {
                store(&db, a1, value, verified.then_some(now), now)
                    .await
                    .expect("stores");
            }
            let stored = row(&db, a1).await.expect("reads").expect("a row");
            assert_eq!(stored.value, value);
            assert_eq!(stored.previous.as_deref(), previous, "{value}");
            let found = last_confirmed(&db, a1).await.expect("reads");
            assert_eq!(found.as_deref(), last, "{value}");
        }
        harness.finish().await;
    }
}
