use keel::prelude::*;
use keel::sdk::sea_orm::sea_query::{Expr, Query};
use keel::sdk::sea_orm::{ColumnTrait, Condition};
use keel::sdk::system::AccountSource;

use crate::{image, viewer};

pub(crate) const EVERYONE: &str = "everyone";
pub(crate) const ACCOUNTS: &str = "accounts";
pub(crate) const ADMINS: &str = "admins";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "lowercase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "lowercase")]
pub(crate) enum Audience {
    Everyone,
    Accounts,
    Admins,
}

impl Audience {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Audience::Everyone => EVERYONE,
            Audience::Accounts => ACCOUNTS,
            Audience::Admins => ADMINS,
        }
    }
}

pub(crate) async fn shown_to(
    accounts: &dyn AccountSource,
    account: &Id,
    db: &Db,
) -> Result<Condition> {
    let chain: Vec<String> = accounts
        .ancestry(*account, db)
        .await?
        .iter()
        .map(ToString::to_string)
        .collect();
    let account = account.to_string();
    let named = Query::select()
        .column(viewer::Column::ImageId)
        .from(viewer::Entity)
        .and_where(viewer::Column::AccountId.is_in(chain.iter().cloned()))
        .to_owned();
    Ok(Condition::all()
        .add(Expr::val(account.as_str()).is_in(chain))
        .add(
            Condition::any()
                .add(image::Column::Audience.eq(EVERYONE))
                .add(
                    Condition::all()
                        .add(image::Column::Audience.eq(ACCOUNTS))
                        .add(image::Column::Id.in_subquery(named)),
                )
                .add(
                    Condition::all()
                        .add(image::Column::Audience.eq(ADMINS))
                        .add(Expr::val(account.as_str()).eq(Id::ROOT_ACCOUNT.to_string())),
                ),
        ))
}
