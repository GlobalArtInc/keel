use std::fmt;

use keel::sdk::Result;
use keel::sdk::sea_orm;
use keel::sdk::sea_orm::QueryOrder;
use keel::sdk::sea_orm::entity::prelude::*;
use keel::sdk::sea_orm::sea_query::Expr;

pub(crate) const STATE_NEW: &str = "new";
pub(crate) const STATE_SIGNING: &str = "signing";
pub(crate) const STATE_RETIRED: &str = "retired";

#[derive(Clone, PartialEq, Eq, DeriveValueType)]
pub struct Sealed(pub String);

impl fmt::Debug for Sealed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Sealed(***)")
    }
}

#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "hosting_mail_key")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: String,
    pub account_id: String,
    pub domain_id: String,
    pub selector: String,
    pub public_key: String,
    pub sealed: Sealed,
    pub state: String,
    pub created_at: DateTimeUtc,
    pub published_at: Option<DateTimeUtc>,
    pub seen_at: Option<DateTimeUtc>,
    pub signing_at: Option<DateTimeUtc>,
    pub retired_at: Option<DateTimeUtc>,
    pub error: Option<String>,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}

pub(crate) async fn standing<C: ConnectionTrait>(db: &C, domain: &str) -> Result<Vec<Model>> {
    Ok(Entity::find()
        .filter(Column::DomainId.eq(domain))
        .filter(Column::State.ne(STATE_RETIRED))
        .order_by_desc(Column::State)
        .all(db)
        .await?)
}

pub(crate) async fn published<C: ConnectionTrait>(
    db: &C,
    id: &str,
    now: DateTimeUtc,
) -> Result<()> {
    Entity::update_many()
        .col_expr(Column::PublishedAt, Expr::value(now))
        .filter(Column::Id.eq(id))
        .filter(Column::PublishedAt.is_null())
        .exec(db)
        .await?;
    Ok(())
}
